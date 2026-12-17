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

        private static readonly HashSet<string> SafeTaskDialogIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "TaskDialog_Unresolved_References",
            "TaskDialog_Missing_Third_Party_Updater",
            "TaskDialog_Audit_Warning",
            "TaskDialog_Room_Not_In_Properly_Enclosed_Region",
            "TaskDialog_Highlighted_Walls_Overlap",
            "TaskDialog_Identical_Instances",
            "TaskDialog_Slightly_Off_Axis",
            "TaskDialog_Cannot_Keep_Elements_Joined",
            "TaskDialog_Duplicate_Mark_Values",
            "TaskDialog_Imported_Geometry_Too_Small"
        };

        private static readonly HashSet<string> ClosePreferredTaskDialogIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "TaskDialog_Unresolved_References",
            "TaskDialog_Missing_Third_Party_Updater"
        };

        // Hard safety boundary: dialogs matching any of these DialogId or Message fragments
        // must NEVER be auto-dismissed (even when BIMPIPE_ALLOW_LEGACY_DIALOG_OVERRIDE=1).
        private static readonly string[] DangerDialogPatterns = new[]
        {
            // Unsigned add-ins / security / certificate / trust
            "unsigned",
            "security",
            "certificate",
            "untrusted",
            "digital signature",
            "publisher",
            "always load",
            "load once",
            "do not load",
            "add-in trust",
            "addin trust",
            "trust this add-in",
            // License / login / sign in
            "license",
            "licensing",
            "sign in",
            "sign-in",
            "login",
            "log in",
            "autodesk id",
            "activation",
            "subscription",
            "trial expired",
            // Save changes / save reminders
            "taskdialog_save",
            "save_file",
            "save_as",
            "save changes",
            "save the project",
            "save the model",
            "save your changes",
            "without saving",
            "reminder to save",
            "unsaved",
            "close_project_without_saving",
            // Relinquish / synchronize / central
            "relinquish",
            "synchronize",
            "sync with central",
            "central model",
            "central file",
            "worksharing",
            "borrow element",
            // Overwrite / replace existing
            "overwrite",
            "replace existing",
            "already exists",
            "replace it",
            // Delete / remove / purge
            "delete",
            "remove",
            "erase",
            "purge",
            "permanently",
            // Detach
            "detach",
            "discard worksets",
            "preserve worksets",
            // Upgrade central / model
            "upgrade",
            "older version",
            "newer version",
            "saved in a later",
            // Coordinates / shared site
            "shared coordinates",
            "shared site",
            "acquire coordinates",
            "publish coordinates",
            "survey point",
            "project base point",
            "coordinates",
            "location has changed",
            // Russian UI equivalents
            "неподписан",
            "сертификат",
            "безопасност",
            "лиценз",
            "войдите",
            "сохранить изменения",
            "сохранить файл",
            "освободить",
            "синхрониз",
            "перезаписать",
            "заменить существующ",
            "удалить",
            "отсоединить",
            "обновление модели",
            "общие координаты"
        };

        private static bool MatchesDangerBlocklist(string dialogId, string message, out string matchedPattern)
        {
            for (int i = 0; i < DangerDialogPatterns.Length; i++)
            {
                string pattern = DangerDialogPatterns[i];
                if ((!string.IsNullOrEmpty(dialogId) && dialogId.IndexOf(pattern, StringComparison.OrdinalIgnoreCase) >= 0) ||
                    (!string.IsNullOrEmpty(message) && message.IndexOf(pattern, StringComparison.OrdinalIgnoreCase) >= 0))
                {
                    matchedPattern = pattern;
                    return true;
                }
            }
            matchedPattern = null;
            return false;
        }

        private static bool IsLegacyDialogOverrideEnabled()
        {
            return string.Equals(
                Environment.GetEnvironmentVariable("BIMPIPE_ALLOW_LEGACY_DIALOG_OVERRIDE"),
                "1",
                StringComparison.Ordinal);
        }

        public void OnDialogBoxShowing(object sender, DialogBoxShowingEventArgs e)
        {
            lock (_dialogLock)
            {
                if (!_suppressDialogsActive)
                    return;

                string dialogId = e.DialogId ?? string.Empty;
                bool legacyOptIn = IsLegacyDialogOverrideEnabled();

                var record = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "revit_dialog_showing",
                    ["dialog_id"] = dialogId
                };

                if (e is TaskDialogShowingEventArgs td)
                {
                    string message = td.Message ?? string.Empty;
                    record["message"] = message;

                    if (MatchesDangerBlocklist(dialogId, message, out string dangerRule))
                    {
                        record["action"] = "escalated_unsafe_dialog";
                        record["reason"] = "danger_blocklist:" + dangerRule;
                        _registry.Log($"WARN Escalated unsafe TaskDialog '{dialogId}' (matched '{dangerRule}'): {message}");
                    }
                    else if (!e.Cancellable)
                    {
                        record["action"] = "escalated_unsafe_dialog";
                        record["reason"] = "not_cancellable";
                        _registry.Log($"WARN Escalated non-cancellable TaskDialog '{dialogId}': {message}");
                    }
                    else if (!string.IsNullOrEmpty(dialogId) && SafeTaskDialogIds.Contains(dialogId))
                    {
                        var overrideResult = ClosePreferredTaskDialogIds.Contains(dialogId)
                            ? TaskDialogResult.Close
                            : TaskDialogResult.Ok;
                        e.OverrideResult((int)overrideResult);
                        record["action"] = overrideResult == TaskDialogResult.Close ? "override_close" : "override_ok";
                    }
                    else if (legacyOptIn)
                    {
                        // Explicit opt-in legacy fallback for unlisted non-danger dialogs only.
                        e.OverrideResult((int)TaskDialogResult.Ok);
                        record["action"] = "override_ok_legacy_opt_in";
                    }
                    else
                    {
                        record["action"] = "escalated_unsafe_dialog";
                        record["reason"] = "unlisted_task_dialog";
                        _registry.Log($"WARN Escalated unlisted TaskDialog '{dialogId}': {message}");
                    }
                }
                else if (e is MessageBoxShowingEventArgs mb)
                {
                    string message = mb.Message ?? string.Empty;
                    record["message"] = message;

                    if (MatchesDangerBlocklist(dialogId, message, out string dangerRule))
                    {
                        record["action"] = "escalated_unsafe_dialog";
                        record["reason"] = "danger_blocklist:" + dangerRule;
                        _registry.Log($"WARN Escalated unsafe MessageBox '{dialogId}' (matched '{dangerRule}'): {message}");
                    }
                    else if (!e.Cancellable)
                    {
                        record["action"] = "escalated_unsafe_dialog";
                        record["reason"] = "not_cancellable";
                        _registry.Log($"WARN Escalated non-cancellable MessageBox '{dialogId}': {message}");
                    }
                    else if (message.IndexOf('?') >= 0)
                    {
                        // Never auto-confirm question/confirmation prompts.
                        record["action"] = "escalated_unsafe_dialog";
                        record["reason"] = "confirmation_prompt";
                        _registry.Log($"WARN Escalated confirmation MessageBox '{dialogId}': {message}");
                    }
                    else if (string.IsNullOrWhiteSpace(message))
                    {
                        if (legacyOptIn)
                        {
                            e.OverrideResult(1); // IDOK
                            record["action"] = "override_ok_legacy_opt_in";
                        }
                        else
                        {
                            record["action"] = "escalated_unsafe_dialog";
                            record["reason"] = "empty_message_box";
                            _registry.Log($"WARN Escalated empty MessageBox '{dialogId}'.");
                        }
                    }
                    else
                    {
                        e.OverrideResult(1); // IDOK (benign informational alert without '?')
                        record["action"] = "override_ok";
                    }
                }
                else
                {
                    record["action"] = "escalated_unsafe_dialog";
                    record["reason"] = "unknown_dialog_type";
                    _registry.Log($"WARN Escalated unknown dialog type '{e.GetType().Name}' (id='{dialogId}').");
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
