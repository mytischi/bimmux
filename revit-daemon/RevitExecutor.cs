using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;
using Autodesk.Revit.DB;
using Autodesk.Revit.UI;
using Autodesk.Revit.UI.Events;

namespace Bimpipe.RevitDaemon
{
    internal sealed class ExecutionOutcome
    {
        public bool Ok { get; set; }
        public Dictionary<string, object> Result { get; set; }
        public string ErrorCode { get; set; }
        public string ErrorMessage { get; set; }
        public string ErrorHint { get; set; }
        public bool Retryable { get; set; }
        public Dictionary<string, object> ErrorContext { get; set; }
        public List<Dictionary<string, object>> Warnings { get; set; } = new List<Dictionary<string, object>>();
    }

    /// <summary>
    /// Marshals RPC work items onto Revit's single-threaded UI loop via ExternalEvent,
    /// with scoped dialog suppression and IFailuresPreprocessor-backed TransactionGroup execution.
    /// </summary>
    internal sealed class RevitExecutor : IExternalEventHandler
    {
        private sealed class WorkItem
        {
            public Func<UIApplication, List<Dictionary<string, object>>, Dictionary<string, object>> Action;
            public TaskCompletionSource<ExecutionOutcome> Completion;
            public bool SuppressDialogs;
            public volatile bool Cancelled;
        }

        private readonly InstanceRegistry _registry;
        private readonly ConcurrentQueue<WorkItem> _queue = new ConcurrentQueue<WorkItem>();
        private ExternalEvent _externalEvent;

        private readonly object _dialogLock = new object();
        private bool _suppressDialogsActive;
        private List<Dictionary<string, object>> _activeWarnings;

        public RevitExecutor(InstanceRegistry registry)
        {
            _registry = registry;
        }

        public void AttachExternalEvent(ExternalEvent externalEvent)
        {
            _externalEvent = externalEvent;
        }

        public async Task<ExecutionOutcome> ExecuteAsync(
            Func<UIApplication, List<Dictionary<string, object>>, Dictionary<string, object>> action,
            int timeoutMs = 10000,
            bool suppressDialogs = true)
        {
            if (_externalEvent == null)
            {
                return new ExecutionOutcome
                {
                    Ok = false,
                    ErrorCode = "DAEMON_NOT_READY",
                    ErrorMessage = "ExternalEvent has not been initialized yet.",
                    ErrorHint = "Wait 2-3 seconds for Revit startup to complete and retry, or check 'bimpipe targets'.",
                    Retryable = true
                };
            }

            var item = new WorkItem
            {
                Action = action,
                Completion = new TaskCompletionSource<ExecutionOutcome>(TaskCreationOptions.RunContinuationsAsynchronously),
                SuppressDialogs = suppressDialogs
            };

            _queue.Enqueue(item);
            var raiseStatus = _externalEvent.Raise();

            if (raiseStatus != ExternalEventRequest.Accepted && raiseStatus != ExternalEventRequest.Pending)
            {
                item.Cancelled = true;
                return new ExecutionOutcome
                {
                    Ok = false,
                    ErrorCode = "REVIT_EVENT_REJECTED",
                    ErrorMessage = "ExternalEvent.Raise() returned " + raiseStatus,
                    ErrorHint = "Revit is currently busy or in an active command/modal dialog; retry shortly.",
                    Retryable = true
                };
            }

            var completed = await Task.WhenAny(item.Completion.Task, Task.Delay(timeoutMs)).ConfigureAwait(false);
            if (completed != item.Completion.Task)
            {
                item.Cancelled = true;
                return new ExecutionOutcome
                {
                    Ok = false,
                    ErrorCode = "REVIT_UI_TIMEOUT",
                    ErrorMessage = $"Revit UI thread did not execute ExternalEvent within {timeoutMs} ms.",
                    ErrorHint = "Check if Revit is sitting on Home Screen (no open document), has a modal dialog open, or is inside Sketch/Edit mode, then retry.",
                    Retryable = true
                };
            }

            return await item.Completion.Task.ConfigureAwait(false);
        }

        public void Execute(UIApplication app)
        {
            while (_queue.TryDequeue(out var item))
            {
                if (item.Cancelled)
                    continue;

                var warnings = new List<Dictionary<string, object>>();
                try
                {
                    if (item.SuppressDialogs)
                    {
                        lock (_dialogLock)
                        {
                            _suppressDialogsActive = true;
                            _activeWarnings = warnings;
                        }
                    }

                    var result = item.Action(app, warnings);
                    item.Completion.TrySetResult(new ExecutionOutcome
                    {
                        Ok = true,
                        Result = result ?? new Dictionary<string, object>(StringComparer.Ordinal),
                        Warnings = warnings
                    });
                }
                catch (GuardViolationException gex)
                {
                    _registry.Log($"GUARD [{gex.ErrorCode}]: {gex.Message}");
                    item.Completion.TrySetResult(new ExecutionOutcome
                    {
                        Ok = false,
                        ErrorCode = gex.ErrorCode,
                        ErrorMessage = gex.Message,
                        ErrorHint = gex.Hint,
                        Retryable = gex.Retryable,
                        ErrorContext = gex.Context,
                        Warnings = warnings
                    });
                }
                catch (Exception ex)
                {
                    var classified = BimpipeException.Classify(ex);
                    _registry.Log($"ERROR [{classified.ErrorCode}] UI execution failed: {ex}");
                    item.Completion.TrySetResult(new ExecutionOutcome
                    {
                        Ok = false,
                        ErrorCode = classified.ErrorCode,
                        ErrorMessage = classified.Message,
                        ErrorHint = classified.Hint,
                        Retryable = classified.Retryable,
                        ErrorContext = classified.Context,
                        Warnings = warnings
                    });
                }
                finally
                {
                    if (item.SuppressDialogs)
                    {
                        lock (_dialogLock)
                        {
                            _suppressDialogsActive = false;
                            _activeWarnings = null;
                        }
                    }
                }
            }
        }

        public void OnDialogBoxShowing(object sender, DialogBoxShowingEventArgs e)
        {
            lock (_dialogLock)
            {
                if (!_suppressDialogsActive)
                    return;

                var record = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "revit_dialog_showing",
                    ["dialog_id"] = e.DialogId ?? string.Empty
                };

                if (e is TaskDialogShowingEventArgs td)
                {
                    record["message"] = td.Message ?? string.Empty;
                    if (e.Cancellable)
                    {
                        // Dismiss informational/warning dialogs safely during RPC batches.
                        e.OverrideResult((int)TaskDialogResult.Ok);
                        record["action"] = "override_ok";
                    }
                }
                else if (e is MessageBoxShowingEventArgs mb)
                {
                    record["message"] = mb.Message ?? string.Empty;
                    if (e.Cancellable)
                    {
                        e.OverrideResult(1); // IDOK
                        record["action"] = "override_ok";
                    }
                }

                _activeWarnings?.Add(record);
            }
        }

        /// <summary>
        /// Helper for M1 apply/mutation batches: executes inside a TransactionGroup with
        /// automatic IFailuresPreprocessor warning suppression.
        /// </summary>
        public static void RunBatchTransaction(
            Document doc,
            string groupName,
            Action<Document, List<Dictionary<string, object>>> body,
            List<Dictionary<string, object>> warnings,
            bool autoResolveErrors = false)
        {
            using (var group = new TransactionGroup(doc, groupName))
            {
                group.Start();
                using (var tx = new Transaction(doc, groupName))
                {
                    var preprocessor = new BimpipeFailuresPreprocessor(autoResolveErrors);
                    var opts = tx.GetFailureHandlingOptions();
                    opts.SetFailuresPreprocessor(preprocessor);
                    opts.SetClearAfterRollback(true);
                    tx.SetFailureHandlingOptions(opts);

                    tx.Start();
                    body(doc, warnings);
                    var status = tx.Commit();

                    if (preprocessor.CapturedWarnings.Count > 0)
                        warnings.AddRange(preprocessor.CapturedWarnings);

                    if (status != TransactionStatus.Committed)
                    {
                        group.RollBack();
                        throw new InvalidOperationException("Revit transaction finished with status: " + status);
                    }
                }
                group.Assimilate();
            }
        }

        public string GetName()
        {
            return "Bimpipe Revit Daemon Executor";
        }
    }
}
