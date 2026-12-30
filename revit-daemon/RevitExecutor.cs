using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using Autodesk.Revit.DB;
using Autodesk.Revit.UI;
using Autodesk.Revit.UI.Events;

namespace Bimmux.RevitDaemon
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

        /// <summary>
        /// Pure-managed helper backfilling application-level <c>FailuresProcessing</c> records into a
        /// <c>REVIT_TRANSACTION_ROLLED_BACK</c> <see cref="ExecutionOutcome"/> ONLY when its failure list
        /// is still empty and bisection did not already run. Preserves any existing bisect culprit summary
        /// and never leaks stale failures onto non-rollback or already-populated/bisected outcomes.
        /// </summary>
        internal static ExecutionOutcome EnrichErrorOutcomeWithAppFailures(
            BimmuxException classified,
            FailureCollector appFailureCollector,
            List<Dictionary<string, object>> warnings)
        {
            var ctx = classified.Context != null
                ? new Dictionary<string, object>(classified.Context, StringComparer.Ordinal)
                : null;
            string errorMessage = classified.Message ?? string.Empty;

            bool isRollback = string.Equals(classified.ErrorCode, "REVIT_TRANSACTION_ROLLED_BACK", StringComparison.Ordinal);
            bool hasBisectContext = ctx != null && (
                ctx.ContainsKey("bisect_probes") ||
                ctx.ContainsKey("culprit_sync_keys") ||
                ctx.ContainsKey("bisect_culprits"));

            List<Dictionary<string, object>> existingFailures = null;
            if (ctx != null &&
                ctx.TryGetValue("failures", out var existingObj) &&
                existingObj is List<Dictionary<string, object>> existingList)
            {
                existingFailures = existingList;
            }

            bool hasExistingFailures = existingFailures != null && existingFailures.Count > 0;

            if (isRollback &&
                !hasBisectContext &&
                !hasExistingFailures &&
                appFailureCollector != null &&
                appFailureCollector.Count > 0)
            {
                var fallbackFailures = appFailureCollector.GetRollbackFailureDicts();
                if (fallbackFailures.Count > 0)
                {
                    ctx ??= new Dictionary<string, object>(StringComparer.Ordinal);
                    var merged = FailureCollector.MergeFailureDicts(existingFailures, fallbackFailures);
                    ctx["failures"] = merged;

                    var msgs = new List<string>();
                    foreach (var f in merged)
                    {
                        string m = JsonCodec.GetString(f, "message", string.Empty);
                        if (!string.IsNullOrWhiteSpace(m))
                            msgs.Add(m.Trim());
                    }
                    if (msgs.Count > 0)
                    {
                        string bisectSuffix = string.Empty;
                        int bisectIdx = errorMessage.IndexOf("; bisect culprits:", StringComparison.Ordinal);
                        if (bisectIdx >= 0)
                            bisectSuffix = errorMessage.Substring(bisectIdx);

                        string statusName = JsonCodec.GetString(ctx, "transaction_status", "RolledBack");
                        errorMessage = $"Revit transaction {statusName}: {string.Join(" | ", msgs)}{bisectSuffix}";
                    }
                }
            }

            return new ExecutionOutcome
            {
                Ok = false,
                ErrorCode = classified.ErrorCode,
                ErrorMessage = errorMessage,
                ErrorHint = classified.Hint,
                Retryable = classified.Retryable,
                ErrorContext = ctx,
                Warnings = warnings ?? new List<Dictionary<string, object>>()
            };
        }
    }

    /// <summary>
    /// Thread-safe progress &amp; cooperative cancellation tracker for long-running <c>apply</c> calls.
    /// Allows <see cref="RevitExecutor"/> to return an honest timeout snapshot showing what was
    /// committed, what was in-flight/rolled back, and whether Revit is still executing on the UI thread.
    /// </summary>
    internal sealed class ApplyProgressTracker
    {
        private readonly object _lock = new object();
        private volatile bool _cancelRequested;
        private string _phase = "queued";
        private int _familiesProcessed;
        private int _familiesTotal;
        private int _elementsProcessed;
        private int _elementsTotal;
        private int _committedElements;
        private int _assimilatedGroups;
        private bool _rolledBack;
        private bool _partiallyApplied;

        public bool IsCancelRequested => _cancelRequested;

        public void RequestCancel() => _cancelRequested = true;

        public void SetPhase(string phase)
        {
            lock (_lock) { _phase = phase ?? "unknown"; }
        }

        public void SetTotals(int familiesTotal, int elementsTotal)
        {
            lock (_lock)
            {
                _familiesTotal = familiesTotal;
                _elementsTotal = elementsTotal;
            }
        }

        public void SetFamiliesProcessed(int count)
        {
            lock (_lock) { _familiesProcessed = count; }
        }

        public void SetElementsProcessed(int count)
        {
            lock (_lock) { _elementsProcessed = count; }
        }

        public void RecordEarlyCommit(int committedElements, int assimilatedGroups)
        {
            lock (_lock)
            {
                if (committedElements > _committedElements)
                    _committedElements = committedElements;
                if (assimilatedGroups > _assimilatedGroups)
                    _assimilatedGroups = assimilatedGroups;
            }
        }

        public void MarkCommitted(int committedElements)
        {
            lock (_lock)
            {
                _committedElements = committedElements;
                _rolledBack = false;
                _partiallyApplied = false;
                _phase = "completed";
            }
        }

        public void MarkPartiallyApplied(int committedElements, int assimilatedGroups)
        {
            lock (_lock)
            {
                _committedElements = Math.Max(0, committedElements);
                _assimilatedGroups = Math.Max(0, assimilatedGroups);
                _rolledBack = false;
                _partiallyApplied = true;
                _phase = "partially_applied";
            }
        }

        public void MarkRolledBack()
        {
            lock (_lock)
            {
                _committedElements = 0;
                _rolledBack = true;
                _partiallyApplied = false;
                _phase = "rolled_back";
            }
        }

        public Dictionary<string, object> ToSnapshot(bool started, bool completed)
        {
            lock (_lock)
            {
                bool stillRunning = started && !completed;
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["started"] = started,
                    ["completed"] = completed,
                    ["still_running_in_revit"] = stillRunning,
                    ["cancellation_requested"] = _cancelRequested,
                    ["phase"] = _phase,
                    ["families_processed"] = _familiesProcessed,
                    ["families_total"] = _familiesTotal,
                    ["elements_processed"] = _elementsProcessed,
                    ["elements_total"] = _elementsTotal,
                    ["committed_elements"] = _committedElements,
                    ["assimilated_groups"] = _assimilatedGroups,
                    ["in_flight_elements"] = Math.Max(0, _elementsProcessed - _committedElements),
                    ["rolled_back"] = _rolledBack,
                    ["partially_applied"] = _partiallyApplied
                };
            }
        }

        /// <summary>
        /// Pure-managed builder for honest <c>REVIT_UI_TIMEOUT</c> responses reporting whether
        /// execution started, is still running in Revit, how much was committed, and whether rollback occurred.
        /// </summary>
        internal static ExecutionOutcome BuildTimeoutOutcome(
            int timeoutMs,
            bool started,
            bool completed,
            Dictionary<string, object> progressSnapshot = null)
        {
            bool stillRunning = started && !completed;
            var status = progressSnapshot != null
                ? new Dictionary<string, object>(progressSnapshot, StringComparer.Ordinal)
                : new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["started"] = started,
                    ["completed"] = completed,
                    ["still_running_in_revit"] = stillRunning,
                    ["phase"] = started ? "running" : "queued",
                    ["committed_elements"] = 0,
                    ["in_flight_elements"] = 0,
                    ["rolled_back"] = false
                };
            status["started"] = started;
            status["completed"] = completed;
            status["still_running_in_revit"] = stillRunning;
            status["timeout_ms"] = timeoutMs;

            string phase = JsonCodec.GetString(status, "phase", started ? "running" : "queued");
            int committed = JsonCodec.GetInt(status, "committed_elements", 0);
            int inFlight = JsonCodec.GetInt(status, "in_flight_elements", 0);
            bool rolledBack = JsonCodec.GetBool(status, "rolled_back", false);
            bool partiallyApplied = JsonCodec.GetBool(status, "partially_applied", false);

            string partialSuffix = partiallyApplied ? ", partially_applied=True" : string.Empty;
            string msg = !started
                ? $"Revit UI thread did not start ExternalEvent within {timeoutMs} ms (queued, not executed; committed=0, rolled_back=false)."
                : $"Revit operation exceeded timeout of {timeoutMs} ms at phase '{phase}' (still_running_in_revit={stillRunning}, committed={committed}, in_flight={inFlight}, rolled_back={rolledBack}{partialSuffix}).";

            string hint = !started
                ? "Check if Revit is sitting on Home Screen (no open document), has a modal dialog open, or is inside Sketch/Edit mode, then retry."
                : "Wait until Revit is idle again, then run the same apply once more: committed parts are skipped, and only the interrupted part is repeated. If a single part needs longer, increase --timeout-ms (e.g. --timeout-ms 600000).";

            return new ExecutionOutcome
            {
                Ok = false,
                ErrorCode = "REVIT_UI_TIMEOUT",
                ErrorMessage = msg,
                ErrorHint = hint,
                Retryable = true,
                ErrorContext = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["timeout_ms"] = timeoutMs,
                    ["timeout_status"] = status
                }
            };
        }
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
            public ApplyProgressTracker Progress;
            public volatile bool Started;
            public volatile bool Completed;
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
            bool suppressDialogs = true,
            ApplyProgressTracker progress = null)
        {
            if (_externalEvent == null)
            {
                return new ExecutionOutcome
                {
                    Ok = false,
                    ErrorCode = "DAEMON_NOT_READY",
                    ErrorMessage = "ExternalEvent has not been initialized yet.",
                    ErrorHint = "Wait 2-3 seconds for Revit startup to complete and retry, or check 'bimmux targets'.",
                    Retryable = true
                };
            }

            var item = new WorkItem
            {
                Action = action,
                Completion = new TaskCompletionSource<ExecutionOutcome>(TaskCreationOptions.RunContinuationsAsynchronously),
                SuppressDialogs = suppressDialogs,
                Progress = progress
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
                item.Progress?.RequestCancel();
                var snap = item.Progress?.ToSnapshot(item.Started, item.Completed);
                return ApplyProgressTracker.BuildTimeoutOutcome(timeoutMs, item.Started, item.Completed, snap);
            }

            return await item.Completion.Task.ConfigureAwait(false);
        }

        public void Execute(UIApplication app)
        {
            while (_queue.TryDequeue(out var item))
            {
                if (item.Cancelled)
                    continue;

                item.Started = true;
                var warnings = new List<Dictionary<string, object>>();
                var appFailureCollector = new FailureCollector();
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

                    var activeDoc = app?.ActiveUIDocument?.Document;
                    using (new FailuresProcessingScope(
                        app?.Application,
                        activeDoc,
                        appFailureCollector,
                        yieldToIsolatedInnerScopes: true))
                    {
                        var result = item.Action(app, warnings);
                        item.Completed = true;
                        item.Completion.TrySetResult(new ExecutionOutcome
                        {
                            Ok = true,
                            Result = result ?? new Dictionary<string, object>(StringComparer.Ordinal),
                            Warnings = warnings
                        });
                    }
                }
                catch (GuardViolationException gex)
                {
                    item.Completed = true;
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
                    item.Completed = true;
                    var classified = BimmuxException.Classify(ex);
                    var enrichedOutcome = ExecutionOutcome.EnrichErrorOutcomeWithAppFailures(classified, appFailureCollector, warnings);
                    _registry.Log($"ERROR [{enrichedOutcome.ErrorCode}] UI execution failed: {ex}");
                    item.Completion.TrySetResult(enrichedOutcome);
                }
                finally
                {
                    item.Completed = true;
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
        // must NEVER be auto-dismissed (even when BIMMUX_ALLOW_LEGACY_DIALOG_OVERRIDE=1).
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
                Environment.GetEnvironmentVariable("BIMMUX_ALLOW_LEGACY_DIALOG_OVERRIDE"),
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
        /// automatic IFailuresPreprocessor warning suppression and scoped FailuresProcessing capture.
        /// </summary>
        public static void RunBatchTransaction(
            Document doc,
            string groupName,
            Action<Document, List<Dictionary<string, object>>> body,
            List<Dictionary<string, object>> warnings,
            bool autoResolveErrors = false,
            Func<long, string> resolveSyncKeyByElementId = null,
            LastElementContext lastElement = null)
        {
            var collector = new FailureCollector(resolveSyncKeyByElementId);
            using (new FailuresProcessingScope(
                doc?.Application,
                doc,
                collector,
                resolveSyncKeyByElementId,
                isolateFromOuterScopes: true))
            using (var group = new TransactionGroup(doc, groupName))
            {
                group.Start();
                using (var tx = new Transaction(doc, groupName))
                {
                    var preprocessor = new BimmuxFailuresPreprocessor(autoResolveErrors, collector, resolveSyncKeyByElementId);
                    var opts = tx.GetFailureHandlingOptions();
                    opts.SetFailuresPreprocessor(preprocessor);
                    opts.SetClearAfterRollback(true);
                    tx.SetFailureHandlingOptions(opts);

                    tx.Start();
                    body(doc, warnings);
                    var status = tx.Commit();

                    var collectedWarnings = collector.GetWarningDicts(resolveSyncKeyByElementId);
                    if (collectedWarnings.Count > 0)
                        warnings?.AddRange(collectedWarnings);

                    if (status != TransactionStatus.Committed)
                    {
                        var rollbackFailures = collector.GetRollbackFailureDicts(resolveSyncKeyByElementId);
                        group.RollBack();
                        throw BatchTransactionContext.BuildRollbackException(
                            status.ToString(),
                            rollbackFailures,
                            resolveSyncKeyByElementId,
                            lastElement);
                    }
                }

                collector.Reset();
                var groupStatus = group.Assimilate();
                if (groupStatus != TransactionStatus.Committed)
                {
                    var assimilateWarnings = collector.GetWarningDicts(resolveSyncKeyByElementId);
                    if (assimilateWarnings.Count > 0)
                        warnings?.AddRange(assimilateWarnings);
                    var rollbackFailures = collector.GetRollbackFailureDicts(resolveSyncKeyByElementId);
                    throw BatchTransactionContext.BuildRollbackException(
                        groupStatus.ToString(),
                        rollbackFailures,
                        resolveSyncKeyByElementId,
                        lastElement);
                }
            }
        }

        public string GetName()
        {
            return "Bimmux Revit Daemon Executor";
        }
    }
}
