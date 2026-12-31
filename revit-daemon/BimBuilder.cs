using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;
using Microsoft.Win32;

namespace Bimmux.RevitDaemon
{
    internal sealed class BimApplyItemResult
    {
        public Element Element { get; set; }
        public string Action { get; set; } // created, updated_in_place, recreated
        public bool UsedMeshFallback { get; set; }
    }

    /// <summary>
    /// Pure-managed commit tracker recording how many elements and TransactionGroups have already been
    /// permanently assimilated during an apply batch (e.g. before a <see cref="StairsEditScope"/>), so
    /// failures later in the batch report <c>partially_applied</c> with the real committed count instead
    /// of falsely claiming <c>rolled_back</c> (<c>committed=0</c>).
    /// </summary>
    internal sealed class BatchCommitTracker
    {
        private bool _currentElementCommittedOutsideGroup;

        public int AssimilatedCount { get; private set; }
        public int CommittedElementsBeforeCurrentGroup { get; private set; }
        public int MutatedInCurrentGroup { get; private set; }
        public bool HasCommittedBeforeCurrentGroup => AssimilatedCount > 0 || CommittedElementsBeforeCurrentGroup > 0;

        public void BeginElement()
        {
            _currentElementCommittedOutsideGroup = false;
        }

        public void EndElementDiscarded()
        {
            _currentElementCommittedOutsideGroup = false;
        }

        public void RecordElementMutated()
        {
            if (_currentElementCommittedOutsideGroup)
            {
                _currentElementCommittedOutsideGroup = false;
                return;
            }
            MutatedInCurrentGroup++;
        }

        public void RecordGroupAssimilated()
        {
            AssimilatedCount++;
            CommittedElementsBeforeCurrentGroup += MutatedInCurrentGroup;
            MutatedInCurrentGroup = 0;
        }

        public void RecordOutsideGroupActionCommitted()
        {
            CommittedElementsBeforeCurrentGroup++;
            _currentElementCommittedOutsideGroup = true;
        }

        public void RecordComplete()
        {
            CommittedElementsBeforeCurrentGroup += MutatedInCurrentGroup;
            MutatedInCurrentGroup = 0;
        }
    }

    /// <summary>
    /// Manages a single Revit TransactionGroup with a pauseable/resumable inner Transaction
    /// so SketchEditScope can run outside an active Transaction while keeping the entire
    /// apply batch assimilated into one atomic Revit Undo operation.
    /// </summary>
    internal sealed class BatchTransactionContext : IDisposable
    {
        private readonly Document _doc;
        private readonly string _groupName;
        private readonly List<Dictionary<string, object>> _warnings;
        private readonly bool _autoResolveErrors;
        private readonly bool _dryRun;
        private readonly Func<long, string> _resolveSyncKeyByElementId;
        private readonly Action<int, int> _onEarlyCommit;
        private readonly BatchCommitTracker _commitTracker = new BatchCommitTracker();
        private readonly Dictionary<long, string> _createdElementIdToSyncKey = new Dictionary<long, string>();
        private readonly FailureCollector _failureCollector;
        private FailuresProcessingScope _failuresScope;
        private TransactionGroup _group;
        private Transaction _tx;
        private SubTransaction _elementTx;
        private BimmuxFailuresPreprocessor _preprocessor;
        private int _txIndex;
        private bool _completed;

        public bool HasCommittedBeforeCurrentGroup => _commitTracker.HasCommittedBeforeCurrentGroup;
        public int AssimilatedCount => _commitTracker.AssimilatedCount;
        public int CommittedElementsBeforeCurrentGroup => _commitTracker.CommittedElementsBeforeCurrentGroup;
        public BatchCommitTracker CommitTracker => _commitTracker;
        public LastElementContext LastElement { get; private set; }
        public IReadOnlyDictionary<long, string> CreatedElementIdToSyncKey => _createdElementIdToSyncKey;

        public BatchTransactionContext(
            Document doc,
            string groupName,
            List<Dictionary<string, object>> warnings,
            bool autoResolveErrors = false,
            Func<long, string> resolveSyncKeyByElementId = null,
            Action<int, int> onEarlyCommit = null,
            bool dryRun = false)
        {
            _doc = doc;
            _groupName = groupName;
            _warnings = warnings;
            _autoResolveErrors = autoResolveErrors;
            _dryRun = dryRun;
            _resolveSyncKeyByElementId = resolveSyncKeyByElementId;
            _onEarlyCommit = onEarlyCommit;
            _failureCollector = new FailureCollector(ResolveSyncKey);
        }

        private string ResolveSyncKey(long elementId)
        {
            if (_createdElementIdToSyncKey.TryGetValue(elementId, out var createdSk) && !string.IsNullOrEmpty(createdSk))
                return createdSk;
            return _resolveSyncKeyByElementId?.Invoke(elementId);
        }

        public void SetCurrentElement(string syncKey, string kind, int index, int total)
        {
            LastElement = new LastElementContext
            {
                SyncKey = syncKey ?? string.Empty,
                Kind = kind ?? string.Empty,
                Index = index,
                Total = total
            };
        }

        public void RegisterCreatedElement(long elementId, string syncKey)
        {
            if (elementId > 0 && !string.IsNullOrEmpty(syncKey))
                _createdElementIdToSyncKey[elementId] = syncKey;
        }

        public void Start()
        {
            _failuresScope ??= new FailuresProcessingScope(
                _doc?.Application,
                _doc,
                _failureCollector,
                ResolveSyncKey,
                isolateFromOuterScopes: true);
            _group = new TransactionGroup(_doc, _groupName);
            _group.Start();
            EnsureTransactionStarted();
        }

        /// <summary>
        /// Starts the nested transaction of one element, so an element Revit cannot build is undone alone and the
        /// rest of the part stays valid.
        /// </summary>
        public void BeginElement()
        {
            EndElement(keep: true);
            _commitTracker.BeginElement();
            if (_tx == null || !_tx.HasStarted() || _tx.HasEnded())
                return;
            _elementTx = new SubTransaction(_doc);
            _elementTx.Start();
        }

        public void RecordElementMutated()
        {
            _commitTracker.RecordElementMutated();
        }

        /// <summary>
        /// Ends the nested transaction of the element. Returns false when there was nothing left to undo: the element
        /// was built in its own transactions.
        /// </summary>
        public bool EndElement(bool keep)
        {
            if (!keep)
                _commitTracker.EndElementDiscarded();
            if (_elementTx == null)
                return false;
            var stx = _elementTx;
            _elementTx = null;
            using (stx)
            {
                if (!stx.HasStarted() || stx.HasEnded())
                    return false;
                if (keep)
                    stx.Commit();
                else
                    stx.RollBack();
                return true;
            }
        }

        public bool RunOutsideTransaction(Func<bool> scopeAction)
        {
            CommitActiveTransaction();
            try
            {
                bool res = scopeAction();
                // Any inner transaction failures that scopeAction cleanly recovered from (e.g. sketch edit
                // fallback to recreate) must not linger and pollute a later unrelated rollback.
                _failureCollector.Reset();
                return res;
            }
            finally
            {
                EnsureTransactionStarted();
            }
        }

        /// <summary>
        /// Commits the active inner Transaction, assimilates the outer TransactionGroup,
        /// executes <paramref name="action"/> outside any open TransactionGroup (required by
        /// <see cref="StairsEditScope"/> when <c>scope.IsPermitted</c> is false inside an outer
        /// TransactionGroup), and then opens a fresh TransactionGroup and inner Transaction so
        /// subsequent elements in the apply batch continue seamlessly.
        /// </summary>
        public bool RunOutsideTransactionGroup(Func<bool> action)
        {
            if (_dryRun)
                return false;

            CommitActiveTransaction();
            if (_group != null)
            {
                TransactionStatus groupStatus = TransactionStatus.Committed;
                bool assimilated = false;
                try
                {
                    if (_group.HasStarted() && !_group.HasEnded())
                    {
                        groupStatus = _group.Assimilate();
                        assimilated = groupStatus == TransactionStatus.Committed;
                        if (assimilated)
                        {
                            _commitTracker.RecordGroupAssimilated();
                            _onEarlyCommit?.Invoke(
                                _commitTracker.CommittedElementsBeforeCurrentGroup,
                                _commitTracker.AssimilatedCount);
                        }
                    }
                }
                finally
                {
                    try { _group.Dispose(); } catch { }
                    _group = null;
                }

                if (groupStatus != TransactionStatus.Committed)
                {
                    var groupWarnings = _failureCollector.GetWarningDicts(ResolveSyncKey);
                    if (groupWarnings.Count > 0)
                        _warnings?.AddRange(groupWarnings);
                    var rollbackFailures = _failureCollector.GetRollbackFailureDicts(ResolveSyncKey);
                    throw BuildRollbackException(groupStatus.ToString(), rollbackFailures, ResolveSyncKey, LastElement);
                }

                if (assimilated)
                    _failureCollector.Reset();
            }

            try
            {
                bool committedOutside = action();
                if (committedOutside)
                {
                    _commitTracker.RecordOutsideGroupActionCommitted();
                    _onEarlyCommit?.Invoke(
                        _commitTracker.CommittedElementsBeforeCurrentGroup,
                        _commitTracker.AssimilatedCount);
                }
                _failureCollector.Reset();
                return committedOutside;
            }
            finally
            {
                _group = new TransactionGroup(_doc, _groupName);
                _group.Start();
                EnsureTransactionStarted();
            }
        }

        public void Complete()
        {
            if (_dryRun)
            {
                CommitForDryRunProbe();
                return;
            }

            CommitActiveTransaction();
            if (_group != null && _group.HasStarted() && !_group.HasEnded())
            {
                var groupStatus = _group.Assimilate();
                if (groupStatus != TransactionStatus.Committed)
                {
                    var groupWarnings = _failureCollector.GetWarningDicts(ResolveSyncKey);
                    if (groupWarnings.Count > 0)
                        _warnings?.AddRange(groupWarnings);
                    var rollbackFailures = _failureCollector.GetRollbackFailureDicts(ResolveSyncKey);
                    throw BuildRollbackException(groupStatus.ToString(), rollbackFailures, ResolveSyncKey, LastElement);
                }
            }
            _commitTracker.RecordComplete();
            _completed = true;
        }

        /// <summary>
        /// Commits the active inner transaction to trigger full Revit commit-time validation and
        /// failure capture, while keeping the outer <see cref="TransactionGroup"/> unassimilated so
        /// <see cref="Dispose"/> always rolls back every change from the dry-run probe.
        /// </summary>
        public void CommitForDryRunProbe()
        {
            CommitActiveTransaction();
        }

        private void EnsureTransactionStarted()
        {
            if (_tx != null && _tx.HasStarted() && !_tx.HasEnded())
                return;

            _failureCollector.Reset();
            _txIndex++;
            string txName = _txIndex == 1 ? _groupName : $"{_groupName} (part {_txIndex})";
            _tx = new Transaction(_doc, txName);
            _preprocessor = new BimmuxFailuresPreprocessor(_autoResolveErrors, _failureCollector, ResolveSyncKey);
            var opts = _tx.GetFailureHandlingOptions();
            opts.SetFailuresPreprocessor(_preprocessor);
            opts.SetClearAfterRollback(true);
            _tx.SetFailureHandlingOptions(opts);
            _tx.Start();
        }

        /// <summary>
        /// Pure-managed builder producing <c>error.context</c> for <c>REVIT_TRANSACTION_ROLLED_BACK</c>
        /// with enriched Revit failure records, <c>last_element</c> fallback context, and optional
        /// bisection culprit details.
        /// </summary>
        internal static Dictionary<string, object> BuildRollbackErrorContext(
            string statusName,
            List<Dictionary<string, object>> capturedErrors,
            Func<long, string> resolveSyncKeyByElementId = null,
            LastElementContext lastElement = null,
            IReadOnlyList<string> culpritSyncKeys = null,
            IReadOnlyList<Dictionary<string, object>> bisectCulprits = null,
            int? bisectProbes = null,
            bool bisectInteractionOnly = false)
        {
            var enriched = EnrichRollbackFailures(capturedErrors, resolveSyncKeyByElementId, out _);
            var ctx = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["transaction_status"] = statusName ?? "RolledBack",
                ["failures"] = enriched
            };

            if (lastElement != null &&
                (!string.IsNullOrEmpty(lastElement.SyncKey) || !string.IsNullOrEmpty(lastElement.Kind)))
            {
                ctx["last_element"] = lastElement.ToDictionary();
            }

            if (culpritSyncKeys != null && culpritSyncKeys.Count > 0)
            {
                ctx["culprit_sync_keys"] = culpritSyncKeys
                    .Where(k => !string.IsNullOrEmpty(k))
                    .Distinct(StringComparer.Ordinal)
                    .ToList();
            }

            if (bisectCulprits != null && bisectCulprits.Count > 0)
                ctx["bisect_culprits"] = bisectCulprits.ToList();

            if (bisectProbes.HasValue)
                ctx["bisect_probes"] = bisectProbes.Value;

            if (bisectInteractionOnly)
                ctx["bisect_interaction_only"] = true;

            return ctx;
        }

        private static List<Dictionary<string, object>> EnrichRollbackFailures(
            List<Dictionary<string, object>> capturedErrors,
            Func<long, string> resolveSyncKeyByElementId,
            out List<string> summaryParts)
        {
            var enriched = new List<Dictionary<string, object>>();
            summaryParts = new List<string>();

            if (capturedErrors != null)
            {
                foreach (var err in capturedErrors)
                {
                    if (err == null) continue;
                    var copy = new Dictionary<string, object>(err, StringComparer.Ordinal);
                    var resolvedKeys = new List<string>();

                    // Preserve sync_keys already resolved pre-rollback before elements were invalidated.
                    if (copy.TryGetValue("sync_keys", out var existingKeysObj) &&
                        existingKeysObj is System.Collections.IEnumerable existingKeysEnum)
                    {
                        foreach (var rawKey in existingKeysEnum)
                        {
                            string sk = Convert.ToString(rawKey);
                            if (!string.IsNullOrEmpty(sk) && !resolvedKeys.Contains(sk, StringComparer.Ordinal))
                                resolvedKeys.Add(sk);
                        }
                    }
                    else
                    {
                        string existingSingle = JsonCodec.GetString(copy, "sync_key", string.Empty);
                        if (!string.IsNullOrEmpty(existingSingle))
                            resolvedKeys.Add(existingSingle);
                    }

                    if (resolveSyncKeyByElementId != null &&
                        err.TryGetValue("element_ids", out var idsObj) &&
                        idsObj is System.Collections.IEnumerable idsEnum)
                    {
                        foreach (var rawId in idsEnum)
                        {
                            try
                            {
                                long eid = Convert.ToInt64(rawId);
                                string sk = resolveSyncKeyByElementId(eid);
                                if (!string.IsNullOrEmpty(sk) && !resolvedKeys.Contains(sk, StringComparer.Ordinal))
                                    resolvedKeys.Add(sk);
                            }
                            catch { }
                        }
                    }
                    if (resolvedKeys.Count > 0)
                    {
                        copy["sync_keys"] = resolvedKeys;
                        copy["sync_key"] = resolvedKeys[0];
                    }
                    enriched.Add(copy);

                    string msg = JsonCodec.GetString(copy, "message", string.Empty);
                    if (!string.IsNullOrWhiteSpace(msg))
                    {
                        string suffix = resolvedKeys.Count > 0 ? $" [{string.Join(", ", resolvedKeys)}]" : string.Empty;
                        summaryParts.Add(msg.Trim() + suffix);
                    }
                }
            }

            return enriched;
        }

        /// <summary>
        /// Pure-managed builder turning captured Revit failure records into a structured
        /// <see cref="BimmuxException"/> with failure text, failure_id, element_ids, resolved sync_keys,
        /// last-processed element fallback, and optional bisection culprit summary.
        /// </summary>
        internal static BimmuxException BuildRollbackException(
            string statusName,
            List<Dictionary<string, object>> capturedErrors,
            Func<long, string> resolveSyncKeyByElementId = null,
            LastElementContext lastElement = null,
            IReadOnlyList<string> culpritSyncKeys = null,
            IReadOnlyList<Dictionary<string, object>> bisectCulprits = null,
            int? bisectProbes = null,
            bool bisectInteractionOnly = false)
        {
            var enriched = EnrichRollbackFailures(capturedErrors, resolveSyncKeyByElementId, out var summaryParts);
            var ctx = BuildRollbackErrorContext(
                statusName,
                enriched,
                resolveSyncKeyByElementId: null,
                lastElement: lastElement,
                culpritSyncKeys: culpritSyncKeys,
                bisectCulprits: bisectCulprits,
                bisectProbes: bisectProbes,
                bisectInteractionOnly: bisectInteractionOnly);

            string effectiveStatus = statusName ?? "RolledBack";
            string fullMsg;
            if (summaryParts.Count > 0)
            {
                fullMsg = $"Revit transaction {effectiveStatus}: {string.Join(" | ", summaryParts)}";
            }
            else if (lastElement != null && !string.IsNullOrEmpty(lastElement.SyncKey))
            {
                string pos = lastElement.Total > 0 ? $" [{lastElement.Index + 1}/{lastElement.Total}]" : string.Empty;
                fullMsg = $"Revit transaction {effectiveStatus} (no failure message emitted by Revit; last processed element: {lastElement.Kind} '{lastElement.SyncKey}'{pos})";
            }
            else
            {
                fullMsg = $"Revit transaction finished with status: {effectiveStatus}";
            }

            var distinctCulprits = culpritSyncKeys != null
                ? culpritSyncKeys.Where(k => !string.IsNullOrEmpty(k)).Distinct(StringComparer.Ordinal).ToList()
                : null;
            if (distinctCulprits != null && distinctCulprits.Count > 0)
            {
                fullMsg += $"; bisect culprits: [{string.Join(", ", distinctCulprits)}]";
            }

            string primarySyncKey = null;
            if (distinctCulprits != null && distinctCulprits.Count == 1)
                primarySyncKey = distinctCulprits[0];
            else if (enriched.Count > 0)
                primarySyncKey = JsonCodec.GetString(enriched[0], "sync_key", null);
            else if (lastElement != null && !string.IsNullOrEmpty(lastElement.SyncKey))
                primarySyncKey = lastElement.SyncKey;

            string hint = enriched.Count == 0 && (distinctCulprits == null || distinctCulprits.Count == 0)
                ? "Revit rolled back without emitting a failure description. Check error.context.last_element or retry apply with \"bisect_on_rollback\": true to pinpoint the failing element."
                : "Inspect error.context.failures (message, failure_id, element_ids, sync_keys), last_element, and warnings to resolve the Revit constraint or Copy/Monitor conflict.";

            return new BimmuxException(
                "REVIT_TRANSACTION_ROLLED_BACK",
                fullMsg,
                hint: hint,
                retryable: false,
                syncKey: primarySyncKey,
                context: ctx);
        }

        private void CommitActiveTransaction()
        {
            EndElement(keep: true);
            if (_tx == null) return;

            TransactionStatus status = TransactionStatus.Uninitialized;
            List<Dictionary<string, object>> rollbackFailures = null;
            try
            {
                if (_tx.HasStarted() && !_tx.HasEnded())
                {
                    status = _tx.Commit();
                    var collectedWarnings = _failureCollector.GetWarningDicts(ResolveSyncKey);
                    if (collectedWarnings.Count > 0)
                        _warnings.AddRange(collectedWarnings);

                    if (status == TransactionStatus.Committed)
                    {
                        _failureCollector.Reset();
                    }
                    else
                    {
                        rollbackFailures = _failureCollector.GetRollbackFailureDicts(ResolveSyncKey);
                    }
                }
                else
                {
                    status = TransactionStatus.Committed;
                }
            }
            finally
            {
                _tx.Dispose();
                _tx = null;
                _preprocessor = null;
            }

            if (status != TransactionStatus.Committed)
                throw BuildRollbackException(status.ToString(), rollbackFailures, ResolveSyncKey, LastElement);
        }

        public void Dispose()
        {
            try
            {
                if (!_completed)
                {
                    try { EndElement(keep: false); } catch { }
                    if (_tx != null)
                    {
                        try
                        {
                            if (_tx.HasStarted() && !_tx.HasEnded())
                                _tx.RollBack();
                        }
                        catch { }
                        try { _tx.Dispose(); } catch { }
                        _tx = null;
                    }

                    if (_group != null)
                    {
                        try
                        {
                            if (_group.HasStarted() && !_group.HasEnded())
                                _group.RollBack();
                        }
                        catch { }
                        try { _group.Dispose(); } catch { }
                        _group = null;
                    }
                }
                else
                {
                    try { _tx?.Dispose(); } catch { }
                    try { _group?.Dispose(); } catch { }
                    _tx = null;
                    _group = null;
                }
            }
            finally
            {
                try { _failuresScope?.Dispose(); } catch { }
                _failuresScope = null;
            }
        }
    }

    /// <summary>
    /// Per-apply document caches and state passed to <see cref="BimBuilder"/> static methods.
    /// Kept separate from <see cref="BimBuilder"/> so pure-managed helpers on <see cref="BimBuilder"/>
    /// can execute in headless unit tests without loading RevitAPI.dll.
    /// </summary>
    internal sealed partial class BimBuildContext
    {
        public Document Doc { get; }
        public CoordContext Ctx { get; }
        public bool FallbackTypes { get; }
        public string FamilyPolicy { get; }
        /// <summary>Generated families that could not be built: not tried again for every element.</summary>
        public HashSet<string> FailedOwnFamilies { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public string BaseDir { get; }
        public List<Dictionary<string, object>> Warnings { get; }
        public BatchTransactionContext TxContext { get; }
        public double ShortCurveTol { get; }
        public SharedParamSession SharedParams { get; set; }
        public ParameterWarningAggregator ParamWarnings { get; } = new ParameterWarningAggregator();
        public CurtainPanelTypeWarningAggregator UnmatchedCurtainPanelTypes { get; } = new CurtainPanelTypeWarningAggregator();
        public bool SharedParamsProvided => SharedParams?.File != null;

        public Dictionary<string, Level> LevelsByName { get; } = new Dictionary<string, Level>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, Level> LevelsBySyncKey { get; } = new Dictionary<string, Level>(StringComparer.Ordinal);
        public Dictionary<string, Element> ElementsBySyncKey { get; } = new Dictionary<string, Element>(StringComparer.Ordinal);
        public Dictionary<string, FamilySymbol> ResolvedFamilySymbols { get; } = new Dictionary<string, FamilySymbol>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> BlockedFamilyRefs { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> BlockedFamilyNames { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        public void RecordBlockedFamily(string familyRef, IEnumerable<string> familyNames)
        {
            if (!string.IsNullOrWhiteSpace(familyRef))
                BlockedFamilyRefs.Add(familyRef.Trim());
            if (familyNames != null)
            {
                foreach (var name in familyNames)
                {
                    if (string.IsNullOrWhiteSpace(name))
                        continue;
                    string trimmed = name.Trim();
                    BlockedFamilyNames.Add(trimmed);
                    string sanitized = BimBuilder.SanitizeFamilyName(trimmed);
                    if (!string.IsNullOrEmpty(sanitized))
                        BlockedFamilyNames.Add(sanitized);
                }
            }
        }
        /// <summary>
        /// Sync keys of 3D elements and detail_lines recreated (deleted + newly created) in this apply or
        /// earlier batches of the same batched apply, used to trigger associative annotation cascade rebuilds.
        /// </summary>
        public HashSet<string> RecreatedSyncKeys { get; } = new HashSet<string>(StringComparer.Ordinal);

        public List<WallType> WallTypes { get; }
        public List<FloorType> FloorTypes { get; }
        public List<CeilingType> CeilingTypes { get; }
        public List<RoofType> RoofTypes { get; }
        public List<ToposolidType> ToposolidTypes { get; }
        public List<StairsType> StairsTypes { get; }
        public List<RailingType> RailingTypes { get; }
        public Dictionary<string, BimBuilder.RailingTypeSpecModel> RailingSpecsByName { get; } =
            new Dictionary<string, BimBuilder.RailingTypeSpecModel>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, string> ResolvedRailingTypeNames { get; } =
            new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> AppliedOwnRailingTypes { get; } =
            new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        /// <summary>What every railing and railing type of the whole IR must look like, also for unchanged ones.</summary>
        public BimBuilder.WantedRailingPlans WantedRailings { get; }
        public HashSet<string> WarnedRailingTypes { get; } =
            new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public List<FamilySymbol> FamilySymbols { get; }
        public Dictionary<long, List<(ElementId Id, string Side)>> PendingStairSideRailings { get; } =
            new Dictionary<long, List<(ElementId Id, string Side)>>();
        public Dictionary<string, HashSet<(int Column, int Row)>> CurtainInsertCellsByWall { get; }
        public HashSet<long> CurtainWallsNeedingPartParamRefresh { get; } = new HashSet<long>();
        public Dictionary<string, Material> MaterialsByName { get; }
        public Dictionary<string, Workset> WorksetsByName { get; }
        public Dictionary<string, Phase> PhasesByName { get; }

        /// <summary>Elements that show their annotation color after this call of <c>apply --colors</c>.</summary>
        public HashSet<long> ColoredElementIds { get; } = new HashSet<long>();

        /// <summary>View the first part of a batched apply colored, so later parts do not switch to another one.</summary>
        public long PinnedColorViewId { get; set; }
        /// <summary>View this call colors, also when it does not allow overrides; 0 when there is none.</summary>
        public long ColorViewId { get; private set; }
        private View _colorView;
        private bool _colorViewResolved;
        private ElementId _solidFillPatternId;

        /// <summary>View for color overrides, or null (with one warning) when it does not allow them.</summary>
        public View GetColorOverrideView()
        {
            if (_colorViewResolved)
                return _colorView;
            _colorViewResolved = true;

            var view = PinnedColorViewId > 0 ? Doc.GetElement(new ElementId(PinnedColorViewId)) as View : Doc.ActiveView;
            ColorViewId = view?.Id.Value ?? PinnedColorViewId;
            if (view != null && view.AreGraphicsOverridesAllowed())
                _colorView = view;
            else
                Warnings.Add(BimBuilder.ColorWarning(
                    "VIEW_OVERRIDES_NOT_ALLOWED",
                    view == null
                        ? "No view to color: annotation colors were not applied."
                        : $"View '{view.Name}' does not allow graphic overrides: annotation colors were not applied. Open a plan, section or 3D view and repeat apply --colors."));
            return _colorView;
        }

        /// <summary>Solid fill pattern of the document, or InvalidElementId when it has none.</summary>
        public ElementId GetSolidFillPatternId()
        {
            return _solidFillPatternId ??= new FilteredElementCollector(Doc)
                .OfClass(typeof(FillPatternElement))
                .Cast<FillPatternElement>()
                .FirstOrDefault(p => p.GetFillPattern()?.IsSolidFill == true)?.Id ?? ElementId.InvalidElementId;
        }

        /// <summary>Drops cached elements that no longer exist after the changes of one element were undone.</summary>
        public void ForgetUndoneElements()
        {
            bool Dead(Element e) => e == null || !e.IsValidObject;
            WallTypes.RemoveAll(Dead);
            FloorTypes.RemoveAll(Dead);
            CeilingTypes.RemoveAll(Dead);
            RoofTypes.RemoveAll(Dead);
            ToposolidTypes.RemoveAll(Dead);
            StairsTypes.RemoveAll(Dead);
            RailingTypes.RemoveAll(Dead);
            var liveRailingNames = new HashSet<string>(RailingTypes.Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            AppliedOwnRailingTypes.RemoveWhere(n => !liveRailingNames.Contains(n));
            foreach (var key in ResolvedRailingTypeNames.Where(kv => !liveRailingNames.Contains(kv.Value)).Select(kv => kv.Key).ToList())
                ResolvedRailingTypeNames.Remove(key);
            FamilySymbols.RemoveAll(Dead);
            DropDead(LevelsByName);
            DropDead(LevelsBySyncKey);
            DropDead(ElementsBySyncKey);
            DropDead(ResolvedFamilySymbols);
            DropDead(MaterialsByName);
            ForgetExtendedCaches();
            _pipingSystemTypes = null;
            _pipeTypes = null;
            _pipeInsulationTypes = null;
            _mechanicalSystemTypes = null;
            _ductTypes = null;
            _ductInsulationTypes = null;
            _cableTrayTypes = null;
            _conduitTypes = null;
        }

        private static void DropDead<T>(Dictionary<string, T> map) where T : Element
        {
            foreach (var key in map.Where(kv => kv.Value == null || !kv.Value.IsValidObject).Select(kv => kv.Key).ToList())
                map.Remove(key);
        }

        private List<PipingSystemType> _pipingSystemTypes;
        private List<PipeType> _pipeTypes;
        private List<PipeInsulationType> _pipeInsulationTypes;
        private List<MechanicalSystemType> _mechanicalSystemTypes;
        private List<DuctType> _ductTypes;
        private List<DuctInsulationType> _ductInsulationTypes;
        private List<CableTrayType> _cableTrayTypes;
        private List<ConduitType> _conduitTypes;

        public List<PipingSystemType> PipingSystemTypes =>
            _pipingSystemTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(PipingSystemType)).Cast<PipingSystemType>().ToList();

        public List<PipeType> PipeTypes =>
            _pipeTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(PipeType)).Cast<PipeType>().ToList();

        public List<PipeInsulationType> PipeInsulationTypes =>
            _pipeInsulationTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(PipeInsulationType)).Cast<PipeInsulationType>().ToList();

        public List<MechanicalSystemType> MechanicalSystemTypes =>
            _mechanicalSystemTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(MechanicalSystemType)).Cast<MechanicalSystemType>().ToList();

        public List<DuctType> DuctTypes =>
            _ductTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(DuctType)).Cast<DuctType>().ToList();

        public List<DuctInsulationType> DuctInsulationTypes =>
            _ductInsulationTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(DuctInsulationType)).Cast<DuctInsulationType>().ToList();

        public List<CableTrayType> CableTrayTypes =>
            _cableTrayTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(CableTrayType)).Cast<CableTrayType>().ToList();

        public List<ConduitType> ConduitTypes =>
            _conduitTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(ConduitType)).Cast<ConduitType>().ToList();

        public Dictionary<string, Dictionary<string, object>> IrMaterialDefs { get; } = new Dictionary<string, Dictionary<string, object>>(StringComparer.OrdinalIgnoreCase);
        public string SourceId { get; }

        public BimBuildContext(
            Document doc,
            CoordContext ctx,
            bool fallbackTypes,
            string baseDir,
            Dictionary<string, TrackRecord> existingTracked,
            List<Dictionary<string, object>> warnings,
            BatchTransactionContext txContext = null,
            Dictionary<string, object> ir = null,
            string sourceId = null,
            string familyPolicy = NativeFamilyPolicyHelper.PolicyExisting)
        {
            Doc = doc;
            Ctx = ctx;
            FallbackTypes = fallbackTypes;
            FamilyPolicy = NativeFamilyPolicyHelper.NormalizePolicyOrThrow(familyPolicy);
            BaseDir = baseDir;
            Warnings = warnings;
            TxContext = txContext;
            ShortCurveTol = doc.Application.ShortCurveTolerance;
            SourceId = sourceId ?? (JsonCodec.GetString(JsonCodec.GetObject(ir, "source"), "id", string.Empty) ?? string.Empty);
            WantedRailings = BimBuilder.CollectWantedRailingPlans(ir);
            CurtainInsertCellsByWall = BimBuilder.CollectCurtainInsertCellsByWall(
                ir != null && ir.TryGetValue("elements", out var irElsObj) && irElsObj is IList<object> irElsList
                    ? irElsList.OfType<Dictionary<string, object>>()
                    : null);

            if (ir != null && ir.TryGetValue("materials", out var mObj) && mObj is IList<object> mList)
            {
                foreach (var item in mList)
                {
                    if (item is Dictionary<string, object> md)
                    {
                        string mn = JsonCodec.GetString(md, "name")?.Trim();
                        if (!string.IsNullOrEmpty(mn) && !IrMaterialDefs.ContainsKey(mn))
                            IrMaterialDefs[mn] = md;
                    }
                }
            }

            foreach (Level lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)))
            {
                if (!string.IsNullOrEmpty(lvl.Name) && !LevelsByName.ContainsKey(lvl.Name))
                    LevelsByName[lvl.Name] = lvl;
            }

            if (existingTracked != null)
            {
                foreach (var kv in existingTracked)
                {
                    ElementsBySyncKey[kv.Key] = kv.Value.Element;
                    if (kv.Value.Element is Level trackedLvl)
                        LevelsBySyncKey[kv.Key] = trackedLvl;
                }
            }

            WallTypes = new FilteredElementCollector(doc).OfClass(typeof(WallType)).Cast<WallType>().ToList();
            FloorTypes = new FilteredElementCollector(doc).OfClass(typeof(FloorType)).Cast<FloorType>().ToList();
            CeilingTypes = new FilteredElementCollector(doc).OfClass(typeof(CeilingType)).Cast<CeilingType>().ToList();
            RoofTypes = new FilteredElementCollector(doc).OfClass(typeof(RoofType)).Cast<RoofType>().ToList();
            ToposolidTypes = new FilteredElementCollector(doc).OfClass(typeof(ToposolidType)).Cast<ToposolidType>().ToList();
            StairsTypes = new FilteredElementCollector(doc).OfClass(typeof(StairsType)).Cast<StairsType>().ToList();
            RailingTypes = new FilteredElementCollector(doc).OfClass(typeof(RailingType)).Cast<RailingType>().ToList();
            FamilySymbols = new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();

            MaterialsByName = new Dictionary<string, Material>(StringComparer.OrdinalIgnoreCase);
            foreach (Material m in new FilteredElementCollector(doc).OfClass(typeof(Material)))
            {
                if (!string.IsNullOrEmpty(m.Name) && !MaterialsByName.ContainsKey(m.Name))
                    MaterialsByName[m.Name] = m;
            }

            WorksetsByName = new Dictionary<string, Workset>(StringComparer.OrdinalIgnoreCase);
            if (doc.IsWorkshared)
            {
                foreach (Workset ws in new FilteredWorksetCollector(doc).OfKind(WorksetKind.UserWorkset))
                {
                    if (!string.IsNullOrEmpty(ws.Name) && !WorksetsByName.ContainsKey(ws.Name))
                        WorksetsByName[ws.Name] = ws;
                }
            }

            PhasesByName = new Dictionary<string, Phase>(StringComparer.OrdinalIgnoreCase);
            if (doc.Phases != null)
            {
                foreach (Phase ph in doc.Phases)
                {
                    if (!string.IsNullOrEmpty(ph.Name) && !PhasesByName.ContainsKey(ph.Name))
                        PhasesByName[ph.Name] = ph;
                }
            }
        }

        /// <summary>
        /// Refreshes <see cref="FamilySymbols"/> after loading or duplicating a family mid-batch,
        /// preventing stale-cache MISSING_TYPE errors on subsequent instances in the same apply run.
        /// </summary>
        public void RegisterFamilySymbols(Family loadedFamily)
        {
            FamilySymbols.RemoveAll(s => s == null || !s.IsValidObject);
            if (loadedFamily == null || !loadedFamily.IsValidObject)
                return;

            var existingIds = new HashSet<long>(FamilySymbols.Select(s => s.Id.Value));
            foreach (ElementId symId in loadedFamily.GetFamilySymbolIds())
            {
                if (existingIds.Contains(symId.Value))
                    continue;
                if (Doc.GetElement(symId) is FamilySymbol sym && sym.IsValidObject)
                {
                    FamilySymbols.Add(sym);
                    existingIds.Add(symId.Value);
                }
            }
        }

        public void RefreshFamilySymbols()
        {
            FamilySymbols.Clear();
            FamilySymbols.AddRange(new FilteredElementCollector(Doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>());
        }
    }

    /// <summary>
    /// Creates and updates BIM &amp; MEP elements from Scene/BIM IR v0.1 / v0.2 objects.
    /// Split across partial files:
    /// - BimBuilder.cs (core dispatch, type/level/material resolution, parameters, family template resolution)
    /// - BimBuilder.Architecture.cs (levels, grids, walls, slabs, toposolids, openings, rooms/areas)
    /// - BimBuilder.Structure.cs (columns, beams, family instances, direct shapes, component families)
    /// - BimBuilder.Mep.cs (pipes, ducts, cable trays, conduits, MEP equipment, automatic fitting connection)
    /// </summary>
    internal static partial class BimBuilder
    {
        // Metric-only templates (EN/RU). Imperial templates are deliberately excluded so literal
        // numbers in family formulas are never silently interpreted in feet (15,240 mm instead of 50 mm).
        private static readonly string[] GenericModelTemplateRelativePaths =
        {
            "Metric Generic Model.rft",
            "Метрическая система, типовая модель.rft",
            Path.Combine("English", "Metric Generic Model.rft"),
            Path.Combine("Russian", "Метрическая система, типовая модель.rft")
        };

        private static readonly Dictionary<string, string[]> CategoryTemplateBaseNames =
            new Dictionary<string, string[]>(StringComparer.OrdinalIgnoreCase)
            {
                ["OST_Doors"] = new[] { "Metric Door.rft", "Метрическая система, дверь.rft" },
                ["OST_Windows"] = new[] { "Metric Window.rft", "Метрическая система, окно.rft" },
                ["OST_Furniture"] = new[] { "Metric Furniture.rft", "Метрическая система, мебель.rft" },
                ["OST_Casework"] = new[] { "Metric Casework.rft", "Метрическая система, шкаф.rft" },
                ["OST_PlumbingFixtures"] = new[] { "Metric Plumbing Fixture.rft", "Метрическая система, сантехнический прибор.rft" },
                ["OST_LightingFixtures"] = new[] { "Metric Lighting Fixture.rft", "Метрическая система, осветительный прибор.rft" },
                ["OST_ElectricalEquipment"] = new[] { "Metric Electrical Equipment.rft", "Метрическая система, электрооборудование.rft" },
                ["OST_ElectricalFixtures"] = new[] { "Metric Electrical Fixture.rft", "Метрическая система, электрический прибор.rft" },
                ["OST_MechanicalEquipment"] = new[] { "Metric Mechanical Equipment.rft", "Метрическая система, оборудование.rft" },
                ["OST_Columns"] = new[] { "Metric Column.rft", "Метрическая система, колонна.rft" },
                ["OST_StructuralColumns"] = new[] { "Metric Structural Column.rft", "Метрическая система, несущая колонна.rft" },
                ["OST_StructuralFraming"] = new[] { "Metric Structural Framing - Beams and Braces.rft", "Метрическая система, каркас несущий - балки и раскосы.rft" },
                ["OST_GenericModel"] = new[] { "Metric Generic Model.rft", "Метрическая система, типовая модель.rft" }
            };

        private static readonly Dictionary<string, string[]> HostingTemplateBaseNames =
            new Dictionary<string, string[]>(StringComparer.OrdinalIgnoreCase)
            {
                ["face"] = new[] { "Metric Generic Model face based.rft", "Метрическая система, типовая модель на основе грани.rft" },
                ["face_based"] = new[] { "Metric Generic Model face based.rft", "Метрическая система, типовая модель на основе грани.rft" },
                ["wall"] = new[] { "Metric Generic Model wall based.rft", "Метрическая система, типовая модель на основе стены.rft" },
                ["ceiling"] = new[] { "Metric Generic Model ceiling based.rft", "Метрическая система, типовая модель на основе потолка.rft" },
                ["adaptive"] = new[]
                {
                    "Metric Generic Model Adaptive.rft",
                    "Generic Model Adaptive.rft",
                    "Метрическая система, адаптивная типовая модель.rft",
                    "Метрическая система, типовая модель адаптивная.rft"
                },
                ["profile"] = new[] { "Metric Profile.rft", "Метрическая система, профиль.rft" }
            };

        internal static bool IsImperialTemplatePath(string path)
        {
            if (string.IsNullOrWhiteSpace(path))
                return false;
            var segments = path.Split(new[] { Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar }, StringSplitOptions.RemoveEmptyEntries);
            foreach (var seg in segments)
            {
                if (seg.Equals("English-Imperial", StringComparison.OrdinalIgnoreCase) ||
                    seg.Equals("English_I", StringComparison.OrdinalIgnoreCase) ||
                    seg.Equals("Imperial", StringComparison.OrdinalIgnoreCase) ||
                    seg.IndexOf("Imperial", StringComparison.OrdinalIgnoreCase) >= 0)
                    return true;
            }
            return false;
        }

        /// <summary>
        /// Pure-managed metric EN/RU family template candidate resolver aware of category &amp; hosting behavior.
        /// Wall-hosted Doors/Windows require dedicated Door/Window .rft templates (mutating Generic Model
        /// to OST_Doors produces an unhosted family that cannot cut walls).
        /// </summary>
        internal static List<string> FindFamilyTemplateCandidatesForCategory(
            string category,
            string hosting,
            string revitVersion,
            string appTemplatePath,
            string envOverride,
            string commonAppData)
        {
            var baseNames = new List<string>();
            var seenNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddNames(string[] names)
            {
                if (names == null) return;
                foreach (var n in names)
                {
                    if (!string.IsNullOrWhiteSpace(n) && seenNames.Add(n))
                        baseNames.Add(n);
                }
            }

            string normHost = (hosting ?? string.Empty).Trim().ToLowerInvariant();
            string normCat = (category ?? string.Empty).Trim();

            if ((normHost == "wall_opening" || normHost == "wall") &&
                (normCat.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase) ||
                 normCat.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase)))
            {
                if (CategoryTemplateBaseNames.TryGetValue(normCat, out var catNames))
                    AddNames(catNames);
            }
            else if (normHost == "curtain_panel")
            {
                AddNames(normCat.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase)
                    ? new[] { "Metric Door - Curtain Wall.rft", "Метрическая система, дверь - Витраж.rft" }
                    : normCat.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase)
                        ? new[] { "Metric Window - Curtain Wall.rft", "Метрическая система, окно - Витраж.rft" }
                        : new[] { "Metric Curtain Wall Panel.rft", "Метрическая система, панель витража.rft" });
            }
            else if (normHost == "adaptive")
            {
                if (HostingTemplateBaseNames.TryGetValue("adaptive", out var adpNames))
                    AddNames(adpNames);
            }
            else
            {
                if (!string.IsNullOrEmpty(normHost) && HostingTemplateBaseNames.TryGetValue(normHost, out var hostNames))
                    AddNames(hostNames);
                if (!string.IsNullOrEmpty(normCat) && CategoryTemplateBaseNames.TryGetValue(normCat, out var catNames))
                    AddNames(catNames);
            }

            // Never fall back to Generic Model for wall-hosted Doors/Windows or Profiles/Adaptive
            bool allowGenericFallback =
                !normCat.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase) &&
                !normCat.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase) &&
                normHost != "wall_opening" &&
                normHost != "curtain_panel" &&
                normHost != "profile" &&
                normHost != "adaptive";

            if (baseNames.Count == 0 || allowGenericFallback)
                AddNames(CategoryTemplateBaseNames["OST_GenericModel"]);

            var relPaths = new List<string>();
            foreach (var bn in baseNames)
            {
                relPaths.Add(bn);
                relPaths.Add(Path.Combine("English", bn));
                relPaths.Add(Path.Combine("Russian", bn));
            }

            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddCandidate(string candidatePath)
            {
                if (string.IsNullOrWhiteSpace(candidatePath))
                    return;
                string normalized = candidatePath.Trim();
                if (IsImperialTemplatePath(normalized))
                    return;
                if (seen.Add(normalized))
                    results.Add(normalized);
            }

            void ExpandRoot(string rootPath)
            {
                if (string.IsNullOrWhiteSpace(rootPath))
                    return;
                string trimmed = rootPath.Trim();
                if (trimmed.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    AddCandidate(trimmed);
                    return;
                }
                foreach (var rel in relPaths)
                    AddCandidate(Path.Combine(trimmed, rel));
            }

            ExpandRoot(envOverride);
            ExpandRoot(appTemplatePath);
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                var ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                ExpandRoot(Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates"));
            }

            return results;
        }

        public static BimApplyItemResult Upsert(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            bool applyAnnotations,
            bool applyColors)
        {
            var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            BimApplyItemResult res;
            switch (kind)
            {
                case "level": res = UpsertLevel(b, el, existing); break;
                case "grid": res = UpsertGrid(b, el, existing); break;
                case "wall": res = UpsertWall(b, el, existing); break;
                case "floor": res = UpsertFloor(b, el, existing); break;
                case "ceiling": res = UpsertCeiling(b, el, existing); break;
                case "roof": res = UpsertRoof(b, el, existing); break;
                case "column": res = UpsertColumn(b, el, existing); break;
                case "beam": res = UpsertBeam(b, el, existing); break;
                case "stair": res = UpsertStair(b, el, existing); break;
                case "ramp": res = UpsertRamp(b, el, existing); break;
                case "railing": res = UpsertRailing(b, el, existing); break;
                case "opening": res = UpsertOpening(b, el, existing); break;
                case "family_instance": res = UpsertFamilyInstance(b, el, existing); break;
                case "component_family": res = UpsertComponentFamily(b, el, existing); break;
                case "direct_shape": res = UpsertDirectShape(b, el, existing); break;
                case "toposolid": res = UpsertToposolid(b, el, existing); break;
                case "property_line": res = UpsertPropertyLine(b, el, existing); break;
                case "room_separator": res = UpsertRoomSeparator(b, el, existing); break;
                case "room": res = UpsertRoom(b, el, existing); break;
                case "area": res = UpsertArea(b, el, existing); break;
                case "pipe": res = UpsertPipe(b, el, existing); break;
                case "duct": res = UpsertDuct(b, el, existing); break;
                case "cable_tray": res = UpsertCableTray(b, el, existing); break;
                case "conduit": res = UpsertConduit(b, el, existing); break;
                case "mep_equipment": res = UpsertMepEquipment(b, el, existing); break;
                default:
                    throw new NotSupportedException($"Apply for IR kind '{kind}' is not implemented in daemon v0.2.");
            }

            if (res.Element != null)
            {
                b.ElementsBySyncKey[syncKey] = res.Element;
                if (res.Element is Level lvl)
                {
                    b.LevelsBySyncKey[syncKey] = lvl;
                    if (!string.IsNullOrEmpty(lvl.Name))
                        b.LevelsByName[lvl.Name] = lvl;
                }

                ApplyParametersAndAnnotations(b, res.Element, el, applyAnnotations, applyColors);
            }

            return res;
        }

        /// <summary>
        /// Pure-managed candidate path builder for Generic Model .rft family templates.
        /// Priority order:
        /// 1. <paramref name="envOverride"/> (BIMMUX_FAMILY_TEMPLATES_DIR)
        /// 2. <paramref name="appTemplatePath"/> (live Revit doc.Application.FamilyTemplatePath)
        /// 3. <paramref name="commonAppData"/> + Autodesk\RVT &lt;ver&gt;\Family Templates
        /// </summary>
        internal static List<string> FindFamilyTemplateCandidates(
            string revitVersion,
            string appTemplatePath,
            string envOverride,
            string commonAppData)
        {
            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddCandidate(string candidatePath)
            {
                if (string.IsNullOrWhiteSpace(candidatePath))
                    return;
                string normalized = candidatePath.Trim();
                if (seen.Add(normalized))
                    results.Add(normalized);
            }

            void ExpandRoot(string rootPath)
            {
                if (string.IsNullOrWhiteSpace(rootPath))
                    return;
                string trimmed = rootPath.Trim();
                if (trimmed.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    AddCandidate(trimmed);
                    return;
                }

                foreach (var rel in GenericModelTemplateRelativePaths)
                    AddCandidate(Path.Combine(trimmed, rel));
            }

            // Priority 1: explicit environment variable override (BIMMUX_FAMILY_TEMPLATES_DIR)
            ExpandRoot(envOverride);

            // Priority 2: live Revit Application.FamilyTemplatePath
            ExpandRoot(appTemplatePath);

            // Priority 3: CommonApplicationData\Autodesk\RVT <ver>\Family Templates
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                var ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                string fallbackRoot = Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates");
                ExpandRoot(fallbackRoot);
            }

            return results;
        }

        /// <summary>
        /// Resolves a Generic Model .rft family template path in strict priority order:
        /// 1. Explicit template_path from IR element (validated)
        /// 2. BIMMUX_FAMILY_TEMPLATES_DIR environment variable
        /// 3. Live Revit doc.Application.FamilyTemplatePath
        /// 4. Windows Registry (HKLM\SOFTWARE\Autodesk\Revit\&lt;ver&gt; and HKCU\SOFTWARE\Autodesk\Revit\...)
        /// 5. Environment.SpecialFolder.CommonApplicationData + Autodesk\RVT &lt;ver&gt;\Family Templates
        /// </summary>
        internal static string ResolveFamilyTemplatePath(string customPath, Document doc)
        {
            // 1. Explicit IR template_path (validated)
            if (!string.IsNullOrWhiteSpace(customPath))
            {
                string trimmedCustom = customPath.Trim();
                if (trimmedCustom.EndsWith(".rft", StringComparison.OrdinalIgnoreCase) && File.Exists(trimmedCustom))
                    return Path.GetFullPath(trimmedCustom);
            }

            string revitVersion = doc?.Application?.VersionNumber;
            string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
            string envOverride = Environment.GetEnvironmentVariable("BIMMUX_FAMILY_TEMPLATES_DIR");
            string appTemplatePath = null;
            try { appTemplatePath = doc?.Application?.FamilyTemplatePath; } catch { }
            string commonAppData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);

            // Build ordered search roots preserving exact priority:
            // env -> live Revit Application.FamilyTemplatePath -> Windows Registry -> CommonApplicationData
            var orderedRoots = new List<string>();
            if (!string.IsNullOrWhiteSpace(envOverride))
                orderedRoots.Add(envOverride.Trim());
            if (!string.IsNullOrWhiteSpace(appTemplatePath))
                orderedRoots.Add(appTemplatePath.Trim());
            foreach (var regDir in DiscoverRegistryFamilyTemplateDirs(ver))
                orderedRoots.Add(regDir);
            if (!string.IsNullOrWhiteSpace(commonAppData))
                orderedRoots.Add(Path.Combine(commonAppData, "Autodesk", $"RVT {ver}", "Family Templates"));

            // Check each priority tier: direct candidates first, then safe recursive search within that tier
            foreach (var root in orderedRoots)
            {
                if (string.IsNullOrWhiteSpace(root))
                    continue;

                if (root.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    if (File.Exists(root))
                        return Path.GetFullPath(root);
                    continue;
                }

                foreach (var rel in GenericModelTemplateRelativePaths)
                {
                    string candidate = Path.Combine(root, rel);
                    if (File.Exists(candidate))
                        return candidate;
                }

                if (Directory.Exists(root))
                {
                    try
                    {
                        var found = Directory.GetFiles(root, "*Generic Model.rft", SearchOption.AllDirectories)
                                .FirstOrDefault(p => !IsImperialTemplatePath(p))
                            ?? Directory.GetFiles(root, "*типовая модель.rft", SearchOption.AllDirectories)
                                .FirstOrDefault(p => !IsImperialTemplatePath(p));
                        if (!string.IsNullOrEmpty(found))
                            return found;
                    }
                    catch
                    {
                        // Ignore inaccessible directories and continue to lower-priority fallback
                    }
                }
            }

            // Final check over FindFamilyTemplateCandidates in case a custom path format matched directly
            foreach (var candidate in FindFamilyTemplateCandidates(ver, appTemplatePath, envOverride, commonAppData))
            {
                if (File.Exists(candidate))
                    return candidate;
            }

            return null;
        }

        private static List<string> DiscoverRegistryFamilyTemplateDirs(string revitVersion)
        {
            var dirs = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddDir(string raw)
            {
                if (string.IsNullOrWhiteSpace(raw)) return;
                string cleaned = Environment.ExpandEnvironmentVariables(raw.Trim());
                if (!string.IsNullOrWhiteSpace(cleaned) && seen.Add(cleaned))
                    dirs.Add(cleaned);
            }

            void InspectKey(RegistryKey rootKey, string subKeyPath)
            {
                try
                {
                    using (var key = rootKey.OpenSubKey(subKeyPath))
                    {
                        if (key == null) return;
                        AddDir(key.GetValue("FamilyTemplatePath") as string);
                        var dataLoc = key.GetValue("DataLocation") as string;
                        if (!string.IsNullOrWhiteSpace(dataLoc))
                            AddDir(Path.Combine(Environment.ExpandEnvironmentVariables(dataLoc.Trim()), "Family Templates"));

                        foreach (var childName in key.GetSubKeyNames())
                        {
                            try
                            {
                                using (var child = key.OpenSubKey(childName))
                                {
                                    if (child == null) continue;
                                    AddDir(child.GetValue("FamilyTemplatePath") as string);
                                    var childData = child.GetValue("DataLocation") as string;
                                    if (!string.IsNullOrWhiteSpace(childData))
                                        AddDir(Path.Combine(Environment.ExpandEnvironmentVariables(childData.Trim()), "Family Templates"));
                                }
                            }
                            catch { }
                        }
                    }
                }
                catch { }
            }

            InspectKey(Registry.LocalMachine, $@"SOFTWARE\Autodesk\Revit\{revitVersion}");
            InspectKey(Registry.CurrentUser, $@"SOFTWARE\Autodesk\Revit\Autodesk Revit {revitVersion}\Directories");
            InspectKey(Registry.CurrentUser, $@"SOFTWARE\Autodesk\Revit\{revitVersion}\Directories");
            InspectKey(Registry.CurrentUser, $@"SOFTWARE\Autodesk\Revit\{revitVersion}");

            return dirs;
        }

        internal static void ApplyParametersAndAnnotations(
            BimBuildContext b,
            Element elem,
            Dictionary<string, object> el,
            bool applyAnnotations,
            bool applyColors)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            if (el.TryGetValue("revit", out var revitObj) && revitObj is Dictionary<string, object> revitMap)
            {
                var worksetName = JsonCodec.GetString(revitMap, "workset");
                if (!string.IsNullOrWhiteSpace(worksetName))
                {
                    if (b.Doc.IsWorkshared)
                    {
                        if (b.WorksetsByName.TryGetValue(worksetName.Trim(), out var ws))
                        {
                            var wsParam = elem.get_Parameter(BuiltInParameter.ELEM_PARTITION_PARAM);
                            if (wsParam != null && !wsParam.IsReadOnly)
                            {
                                try { wsParam.Set(ws.Id.IntegerValue); }
                                catch (Exception ex)
                                {
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "workset_applier",
                                        ["severity"] = "warning",
                                        ["sync_key"] = syncKey,
                                        ["message"] = $"Failed setting workset '{worksetName}': {ex.Message}"
                                    });
                                }
                            }
                        }
                        else
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "workset_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"User workset '{worksetName}' not found in workshared document."
                            });
                        }
                    }
                    else
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "workset_applier",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Workset '{worksetName}' requested, but document is not workshared."
                        });
                    }
                }

                var phaseName = JsonCodec.GetString(revitMap, "phase");
                if (!string.IsNullOrWhiteSpace(phaseName))
                {
                    if (b.PhasesByName.TryGetValue(phaseName.Trim(), out var phase))
                    {
                        var phParam = elem.get_Parameter(BuiltInParameter.PHASE_CREATED);
                        if (phParam != null && !phParam.IsReadOnly)
                        {
                            try { phParam.Set(phase.Id); }
                            catch (Exception ex)
                            {
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "phase_applier",
                                    ["severity"] = "warning",
                                    ["sync_key"] = syncKey,
                                    ["message"] = $"Failed setting phase '{phaseName}': {ex.Message}"
                                });
                            }
                        }
                    }
                    else
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "phase_applier",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Phase '{phaseName}' not found in document."
                        });
                    }
                }
            }

            ApplyIfcExportSettings(b, elem, el, syncKey);

            if (el.TryGetValue("type_parameters", out var tpObj) && tpObj is Dictionary<string, object> typeParamMap && typeParamMap.Count > 0)
            {
                var typeId = elem.GetTypeId();
                var typeElem = (typeId != null && typeId != ElementId.InvalidElementId) ? b.Doc.GetElement(typeId) : null;
                if (typeElem != null)
                {
                    foreach (var kv in typeParamMap)
                        TrySetParameter(b, typeElem, kv.Key, kv.Value, syncKey, isInstance: false);
                }
                else
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "parameter_applier",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Element {elem.Id.Value} has no ElementType; skipped type_parameters."
                    });
                }
            }

            if (el.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> paramMap)
            {
                foreach (var kv in paramMap)
                    TrySetParameter(b, elem, kv.Key, kv.Value, syncKey, isInstance: true);
            }

            if (applyAnnotations && el.TryGetValue("annotations", out var aObj) && aObj is IList<object> annList)
            {
                foreach (var item in annList)
                {
                    if (item is Dictionary<string, object> ann &&
                        ann.TryGetValue("write_parameters", out var wpObj) &&
                        wpObj is Dictionary<string, object> wpMap)
                    {
                        foreach (var kv in wpMap)
                            TrySetParameter(b, elem, kv.Key, kv.Value, syncKey, isInstance: true);
                    }
                }
            }

            if (applyColors)
                ApplyAnnotationColor(b, elem, el, syncKey);

            if (elem is Wall curtainWall && curtainWall.CurtainGrid != null)
                ApplyCurtainPartParameters(b, curtainWall, el, syncKey);

            WarnIfGenericModelMissingIfcClass(b, elem, syncKey);
        }

        internal sealed class IfcExportSpec
        {
            public string ElementClass { get; set; }
            public string TypeClass { get; set; }
            public string PredefinedType { get; set; }
            public string TypePredefinedType { get; set; }

            public bool HasAny =>
                !string.IsNullOrWhiteSpace(ElementClass)
                || !string.IsNullOrWhiteSpace(TypeClass)
                || !string.IsNullOrWhiteSpace(PredefinedType)
                || !string.IsNullOrWhiteSpace(TypePredefinedType);
        }

        private static string TrimOrNull(string s)
        {
            if (string.IsNullOrWhiteSpace(s))
                return null;
            return s.Trim();
        }

        /// <summary>
        /// Pure-managed extractor for IFC export settings from IR <c>extensions.ifc</c>
        /// (with optional top-level <c>ifc_class</c> fallback). Legacy IR without these keys
        /// returns an empty spec (<see cref="IfcExportSpec.HasAny"/> == false).
        /// </summary>
        internal static IfcExportSpec ExtractIfcExportSpec(Dictionary<string, object> el)
        {
            var spec = new IfcExportSpec();
            if (el == null)
                return spec;

            if (el.TryGetValue("extensions", out var extObj) && extObj is Dictionary<string, object> extMap &&
                extMap.TryGetValue("ifc", out var ifcObj) && ifcObj is Dictionary<string, object> ifcMap)
            {
                spec.ElementClass = TrimOrNull(JsonCodec.GetString(ifcMap, "class"));
                spec.TypeClass = TrimOrNull(JsonCodec.GetString(ifcMap, "type_class"));
                spec.PredefinedType = TrimOrNull(JsonCodec.GetString(ifcMap, "predefined_type"));
                spec.TypePredefinedType = TrimOrNull(JsonCodec.GetString(ifcMap, "type_predefined_type"));
            }

            if (string.IsNullOrWhiteSpace(spec.ElementClass))
                spec.ElementClass = TrimOrNull(JsonCodec.GetString(el, "ifc_class"));

            if (string.IsNullOrWhiteSpace(spec.ElementClass) &&
                string.Equals(JsonCodec.GetString(el, "kind")?.Trim(), "property_line", StringComparison.OrdinalIgnoreCase))
                spec.ElementClass = PropertyLineIfcClass;

            return spec;
        }

        internal static bool HasIfcExportDiff(
            IfcExportSpec spec,
            string currentElementClass,
            string currentTypeClass,
            string currentPredefinedType,
            string currentTypePredefinedType)
        {
            if (spec == null || !spec.HasAny)
                return false;

            if (!string.IsNullOrWhiteSpace(spec.ElementClass) &&
                !string.Equals(spec.ElementClass, TrimOrNull(currentElementClass), StringComparison.Ordinal))
                return true;

            if (!string.IsNullOrWhiteSpace(spec.TypeClass) &&
                !string.Equals(spec.TypeClass, TrimOrNull(currentTypeClass), StringComparison.Ordinal))
                return true;

            if (!string.IsNullOrWhiteSpace(spec.PredefinedType) &&
                !string.Equals(spec.PredefinedType, TrimOrNull(currentPredefinedType), StringComparison.Ordinal))
                return true;

            if (!string.IsNullOrWhiteSpace(spec.TypePredefinedType) &&
                !string.Equals(spec.TypePredefinedType, TrimOrNull(currentTypePredefinedType), StringComparison.Ordinal))
                return true;

            return false;
        }

        internal static bool ShouldWarnGenericModelMissingIfcClass(
            bool isGenericModelCategory,
            string instanceIfcClass,
            string typeIfcClass)
        {
            if (!isGenericModelCategory)
                return false;
            return string.IsNullOrWhiteSpace(instanceIfcClass)
                && string.IsNullOrWhiteSpace(typeIfcClass);
        }

        internal static bool NeedsIfcExportUpdate(Document doc, Element elem, Dictionary<string, object> el)
        {
            var spec = ExtractIfcExportSpec(el);
            if (!spec.HasAny || elem == null)
                return false;

            string curClass = elem.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_AS)?.AsString();
            string curPredef = elem.get_Parameter(BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE)?.AsString();
            string curTypeClass = null;
            string curTypePredef = null;

            if ((!string.IsNullOrWhiteSpace(spec.TypeClass) || !string.IsNullOrWhiteSpace(spec.TypePredefinedType)) && doc != null)
            {
                var typeId = elem.GetTypeId();
                var typeElem = (typeId != null && typeId != ElementId.InvalidElementId) ? doc.GetElement(typeId) : null;
                if (typeElem != null)
                {
                    curTypeClass = typeElem.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_TYPE_AS)?.AsString();
                    curTypePredef = typeElem.get_Parameter(BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE_TYPE)?.AsString();
                }
            }

            return HasIfcExportDiff(spec, curClass, curTypeClass, curPredef, curTypePredef);
        }

        private static void TrySetBuiltInStringParam(
            BimBuildContext b,
            Element target,
            BuiltInParameter bip,
            string fieldLabel,
            string value,
            string syncKey)
        {
            if (string.IsNullOrWhiteSpace(value))
                return;

            var param = target?.get_Parameter(bip);
            if (param == null || param.IsReadOnly)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "ifc_export",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"BuiltInParameter '{bip}' for {fieldLabel}='{value}' not found or read-only on element {target?.Id.Value}."
                });
                return;
            }

            try
            {
                param.Set(value);
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "ifc_export",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed setting {bip} ({fieldLabel}='{value}'): {ex.Message}"
                });
            }
        }

        private static void ApplyIfcExportSettings(
            BimBuildContext b,
            Element elem,
            Dictionary<string, object> el,
            string syncKey)
        {
            var spec = ExtractIfcExportSpec(el);
            if (!spec.HasAny)
                return;

            TrySetBuiltInStringParam(b, elem, BuiltInParameter.IFC_EXPORT_ELEMENT_AS, "extensions.ifc.class", spec.ElementClass, syncKey);
            TrySetBuiltInStringParam(b, elem, BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE, "extensions.ifc.predefined_type", spec.PredefinedType, syncKey);

            if (!string.IsNullOrWhiteSpace(spec.TypeClass) || !string.IsNullOrWhiteSpace(spec.TypePredefinedType))
            {
                var typeId = elem.GetTypeId();
                var typeElem = (typeId != null && typeId != ElementId.InvalidElementId) ? b.Doc.GetElement(typeId) : null;
                if (typeElem != null)
                {
                    TrySetBuiltInStringParam(b, typeElem, BuiltInParameter.IFC_EXPORT_ELEMENT_TYPE_AS, "extensions.ifc.type_class", spec.TypeClass, syncKey);
                    TrySetBuiltInStringParam(b, typeElem, BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE_TYPE, "extensions.ifc.type_predefined_type", spec.TypePredefinedType, syncKey);
                }
                else
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "ifc_export",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Element {elem.Id.Value} has no ElementType; skipped extensions.ifc.type_class / type_predefined_type."
                    });
                }
            }
        }

        private static void WarnIfGenericModelMissingIfcClass(BimBuildContext b, Element elem, string syncKey)
        {
            if (elem?.Category == null)
                return;
            bool isGenericModel = elem.Category.Id.Value == (long)BuiltInCategory.OST_GenericModel;
            if (!isGenericModel)
                return;

            string instClass = elem.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_AS)?.AsString();
            string typeClass = null;
            var typeId = elem.GetTypeId();
            if (typeId != null && typeId != ElementId.InvalidElementId && b?.Doc != null)
            {
                var typeElem = b.Doc.GetElement(typeId);
                typeClass = typeElem?.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_TYPE_AS)?.AsString();
            }

            if (ShouldWarnGenericModelMissingIfcClass(true, instClass, typeClass))
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "ifc_export",
                    ["severity"] = "warning",
                    ["code"] = "GENERIC_MODEL_MISSING_IFC_CLASS",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Generic Model element '{syncKey}' (id={elem.Id.Value}) has no IFC export class (IFC_EXPORT_ELEMENT_AS / IFC_EXPORT_ELEMENT_TYPE_AS) and will export as IfcBuildingElementProxy. Set extensions.ifc.class or parameters['bip:IFC_EXPORT_ELEMENT_AS']."
                });
            }
        }

        internal static bool TryExtractParameterGuid(string name, object value, out Guid guid)
        {
            guid = Guid.Empty;
            if (value is Dictionary<string, object> dict)
            {
                var rawGuid = JsonCodec.GetString(dict, "guid");
                if (!string.IsNullOrWhiteSpace(rawGuid) && Guid.TryParse(rawGuid.Trim(), out guid))
                    return true;
            }

            if (!string.IsNullOrWhiteSpace(name))
            {
                string trimmed = name.Trim();
                if (trimmed.StartsWith("guid:", StringComparison.OrdinalIgnoreCase))
                    trimmed = trimmed.Substring(5).Trim();
                if (Guid.TryParse(trimmed, out guid))
                    return true;
            }

            return false;
        }

        /// <summary>
        /// Pure-managed unit converter from IR parameter units to Revit internal units
        /// (feet, sq ft, cu ft, radians). Returns <c>false</c> for unrecognized/dimensionless units.
        /// </summary>
        internal static bool TryConvertUnitToRevitInternal(double rawValue, string unit, out double internalValue)
        {
            const double MetersPerFoot = 0.3048;
            const double MmPerFoot = 304.8;
            const double CmPerFoot = 30.48;
            const double InchesPerFoot = 12.0;

            string u = (unit ?? string.Empty).Trim().ToLowerInvariant();
            switch (u)
            {
                case "mm":
                    internalValue = rawValue / MmPerFoot;
                    return true;
                case "cm":
                    internalValue = rawValue / CmPerFoot;
                    return true;
                case "m":
                    internalValue = rawValue / MetersPerFoot;
                    return true;
                case "ft":
                    internalValue = rawValue;
                    return true;
                case "in":
                    internalValue = rawValue / InchesPerFoot;
                    return true;
                case "mm2":
                case "mm²":
                    internalValue = rawValue / (MmPerFoot * MmPerFoot);
                    return true;
                case "m2":
                case "m²":
                    internalValue = rawValue / (MetersPerFoot * MetersPerFoot);
                    return true;
                case "mm3":
                case "mm³":
                    internalValue = rawValue / (MmPerFoot * MmPerFoot * MmPerFoot);
                    return true;
                case "m3":
                case "m³":
                    internalValue = rawValue / (MetersPerFoot * MetersPerFoot * MetersPerFoot);
                    return true;
                case "deg":
                    internalValue = rawValue * Math.PI / 180.0;
                    return true;
                case "rad":
                    internalValue = rawValue;
                    return true;
                default:
                    internalValue = rawValue;
                    return false;
            }
        }

        /// <summary>
        /// Pure-managed parser for explicit BuiltInParameter selectors such as
        /// <c>"bip:IFC_EXPORT_ELEMENT_AS"</c> or <c>{ "bip": "IFC_EXPORT_ELEMENT_AS", "value": "IfcStair" }</c>.
        /// Rejects numeric literals and <c>INVALID</c>.
        /// </summary>
        internal static bool TryExtractBuiltInParameterName(string name, object value, out string bipName)
        {
            bipName = null;
            string candidate = null;

            if (value is Dictionary<string, object> dict)
            {
                candidate = JsonCodec.GetString(dict, "bip");
                if (string.IsNullOrWhiteSpace(candidate))
                    candidate = JsonCodec.GetString(dict, "builtin_parameter");
            }

            if (string.IsNullOrWhiteSpace(candidate) && !string.IsNullOrWhiteSpace(name))
            {
                string trimmed = name.Trim();
                if (trimmed.StartsWith("bip:", StringComparison.OrdinalIgnoreCase))
                    candidate = trimmed.Substring(4).Trim();
            }

            if (string.IsNullOrWhiteSpace(candidate))
                return false;

            candidate = candidate.Trim();
            if (string.Equals(candidate, "INVALID", StringComparison.OrdinalIgnoreCase))
                return false;

            // Require a valid enum identifier (starts with letter, contains only letters/digits/underscore)
            if (!char.IsLetter(candidate[0]))
                return false;
            for (int i = 1; i < candidate.Length; i++)
            {
                char ch = candidate[i];
                if (!(char.IsLetterOrDigit(ch) || ch == '_'))
                    return false;
            }

            bipName = candidate;
            return true;
        }

        internal static string ResolveEnglishFallbackBuiltInName(string name)
        {
            if (string.IsNullOrWhiteSpace(name))
                return null;
            string trimmed = name.Trim();
            if (string.Equals(trimmed, "Mark", StringComparison.OrdinalIgnoreCase))
                return "ALL_MODEL_MARK";
            if (string.Equals(trimmed, "Comments", StringComparison.OrdinalIgnoreCase))
                return "ALL_MODEL_INSTANCE_COMMENTS";
            if (string.Equals(trimmed, "Type Mark", StringComparison.OrdinalIgnoreCase))
                return "ALL_MODEL_TYPE_MARK";
            if (string.Equals(trimmed, "Type Comments", StringComparison.OrdinalIgnoreCase))
                return "ALL_MODEL_TYPE_COMMENTS";
            if (string.Equals(trimmed, "Export to IFC As", StringComparison.OrdinalIgnoreCase))
                return "IFC_EXPORT_ELEMENT_AS";
            if (string.Equals(trimmed, "Export Type to IFC As", StringComparison.OrdinalIgnoreCase))
                return "IFC_EXPORT_ELEMENT_TYPE_AS";
            if (string.Equals(trimmed, "IFC Predefined Type", StringComparison.OrdinalIgnoreCase))
                return "IFC_EXPORT_PREDEFINEDTYPE";
            if (string.Equals(trimmed, "Type IFC Predefined Type", StringComparison.OrdinalIgnoreCase))
                return "IFC_EXPORT_PREDEFINEDTYPE_TYPE";
            return null;
        }

        /// <summary>
        /// Pure-managed parameter lookup pipeline shared by <see cref="ResolveElementParameter"/>
        /// and unit tests (zero RevitAPI runtime dependency):
        /// 1. Explicit BuiltInParameter (<c>bip:NAME</c> or <c>value["bip"]</c>) — strict, no display-name fallback.
        /// 2. Explicit Shared Parameter GUID (<c>guid:...</c> or <c>value["guid"]</c>).
        /// 3. Display-name lookup.
        /// 4. Language-independent BuiltInParameter fallback for common English keys.
        /// </summary>
        internal static T ResolveParameterWithStrategies<T>(
            string name,
            object value,
            Func<string, T> lookupByBuiltInName,
            Func<Guid, T> lookupByGuid,
            Func<string, T> lookupByDisplayName) where T : class
        {
            if (TryExtractBuiltInParameterName(name, value, out string explicitBip))
                return lookupByBuiltInName?.Invoke(explicitBip);

            if (TryExtractParameterGuid(name, value, out Guid paramGuid))
            {
                var byGuid = lookupByGuid?.Invoke(paramGuid);
                if (byGuid != null)
                    return byGuid;
            }

            if (!string.IsNullOrEmpty(name))
            {
                var byName = lookupByDisplayName?.Invoke(name);
                if (byName != null)
                    return byName;
            }

            string fallbackBip = ResolveEnglishFallbackBuiltInName(name);
            if (!string.IsNullOrEmpty(fallbackBip))
                return lookupByBuiltInName?.Invoke(fallbackBip);

            return null;
        }

        private static Parameter TryGetBuiltInParameter(Element elem, string bipName)
        {
            if (elem == null || string.IsNullOrWhiteSpace(bipName))
                return null;
            if (!Enum.TryParse<BuiltInParameter>(bipName.Trim(), ignoreCase: true, out var bip))
                return null;
            if (bip == BuiltInParameter.INVALID || !Enum.IsDefined(typeof(BuiltInParameter), bip))
                return null;
            return elem.get_Parameter(bip);
        }

        internal static Parameter ResolveElementParameter(Element elem, string name, object value, SharedParamSession session = null)
        {
            Parameter LookupDisplayName(string displayName)
            {
                var matches = elem.GetParameters(displayName);
                if (matches == null || matches.Count == 0)
                    return null;
                Parameter bestShared = null;
                Parameter bestAny = null;
                foreach (var p in matches)
                {
                    if (p == null) continue;
                    if (p.IsShared && !p.IsReadOnly)
                        return p;
                    if (p.IsShared && bestShared == null)
                        bestShared = p;
                    if (!p.IsReadOnly && bestAny == null)
                        bestAny = p;
                }
                return bestShared ?? bestAny ?? matches[0];
            }

            var resolved = ResolveParameterWithStrategies(
                name,
                value,
                lookupByBuiltInName: bipName => TryGetBuiltInParameter(elem, bipName),
                lookupByGuid: guid => elem.get_Parameter(guid),
                lookupByDisplayName: LookupDisplayName);

            if (resolved == null &&
                session != null &&
                session.TryResolveNameForGuidLookup(name, value, out string spDisplayName) &&
                !string.IsNullOrEmpty(spDisplayName) &&
                !string.Equals(spDisplayName, name, StringComparison.OrdinalIgnoreCase))
            {
                resolved = LookupDisplayName(spDisplayName);
            }

            return resolved;
        }

        internal static bool TrySetParameter(BimBuildContext b, Element elem, string name, object value, string syncKey, bool isInstance = true)
        {
            if (value == null) return false;
            var param = ResolveElementParameter(elem, name, value, b.SharedParams);

            if (param == null && b.SharedParamsProvided)
            {
                EnsureSharedParameterBoundForLiveElement(b, elem, isInstance, name, value);
                param = ResolveElementParameter(elem, name, value, b.SharedParams);
            }

            if (param == null || param.IsReadOnly)
            {
                b.ParamWarnings.Record(name, syncKey, isReadOnly: param != null && param.IsReadOnly);
                return false;
            }

            ParameterValueConverter.UnwrapValueAndUnit(value, out var effectiveValue, out var explicitUnit);
            if (effectiveValue == null) return false;

            try
            {
                switch (param.StorageType)
                {
                    case StorageType.String:
                    {
                        if (!ParameterValueConverter.TryFormatForStringParameter(effectiveValue, out string strVal, out string strErr))
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "parameter_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Parameter '{name}': {strErr}"
                            });
                            return false;
                        }
                        param.Set(strVal);
                        return true;
                    }
                    case StorageType.Integer:
                    {
                        int intVal;
                        string intErr;
                        bool ok = IsYesNoParameter(param)
                            ? ParameterValueConverter.TryConvertYesNo(effectiveValue, out intVal, out intErr)
                            : ParameterValueConverter.TryConvertInteger(effectiveValue, out intVal, out intErr);
                        if (!ok)
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "parameter_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Parameter '{name}': {intErr}"
                            });
                            return false;
                        }
                        param.Set(intVal);
                        return true;
                    }
                    case StorageType.Double:
                    {
                        var kind = ClassifyDoubleParameterKind(param);
                        if (!ParameterValueConverter.TryConvertDoubleToRevitInternal(
                                effectiveValue,
                                explicitUnit,
                                kind,
                                b.Ctx.ToFeet(1.0),
                                out double num,
                                out string dblErr))
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "parameter_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Parameter '{name}': {dblErr}"
                            });
                            return false;
                        }
                        param.Set(num);
                        return true;
                    }
                    case StorageType.ElementId:
                    {
                        if (effectiveValue is string matName)
                        {
                            if (!string.IsNullOrWhiteSpace(matName) && b.MaterialsByName.TryGetValue(matName.Trim(), out var mat))
                            {
                                param.Set(mat.Id);
                                return true;
                            }
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "parameter_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Parameter '{name}': text value '{matName}' could not be resolved to an ElementId or Material."
                            });
                            return false;
                        }
                        if (effectiveValue is bool)
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "parameter_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Parameter '{name}': boolean value cannot be written to an ElementId parameter."
                            });
                            return false;
                        }
                        long elemIdVal = Convert.ToInt64(effectiveValue, System.Globalization.CultureInfo.InvariantCulture);
                        param.Set(new ElementId(elemIdVal));
                        return true;
                    }
                    default:
                        return false;
                }
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "parameter_applier",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed setting parameter '{name}': {ex.Message}"
                });
                return false;
            }
        }

        private static Level ResolveLevel(BimBuildContext b, string nameOrKey, string syncKey)
        {
            if (!string.IsNullOrEmpty(nameOrKey))
            {
                if (b.LevelsBySyncKey.TryGetValue(nameOrKey, out var byKey)) return byKey;
                if (b.LevelsByName.TryGetValue(nameOrKey, out var byName)) return byName;
            }
            if (b.FallbackTypes && b.LevelsByName.Count > 0)
            {
                var fb = b.LevelsByName.Values.OrderBy(l => l.Elevation).First();
                AddFallbackWarning(b, syncKey, "Level", nameOrKey, fb.Name);
                return fb;
            }
            var availLvls = b.LevelsByName.Keys.OrderBy(x => x, StringComparer.OrdinalIgnoreCase).Take(15).Cast<object>().ToList();
            throw new BimmuxException(
                "MISSING_LEVEL",
                $"Level '{nameOrKey}' not found in document.",
                hint: "Use an existing level name from context.available, define this level earlier in IR elements[], or pass --fallback-types.",
                retryable: false,
                syncKey: syncKey,
                field: "level",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["requested"] = nameOrKey ?? string.Empty,
                    ["available"] = availLvls
                });
        }

        private static WallType ResolveWallType(BimBuildContext b, string typeName, string syncKey, bool preferCurtain = false)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.WallTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            WallType fallback = preferCurtain
                ? (b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Curtain) ?? b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic))
                : (b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic) ?? b.WallTypes.FirstOrDefault());

            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fallback != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "WallType", typeName, fallback.Name);
                return fallback;
            }
            throw MissingTypeEx("WallType", typeName, syncKey, b.WallTypes.Select(t => t.Name));
        }

        private static ToposolidType ResolveToposolidType(
            BimBuildContext b,
            string typeName,
            double? thicknessMm,
            string materialName,
            string syncKey)
        {
            var exact = string.IsNullOrEmpty(typeName)
                ? null
                : b.ToposolidTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
            if (!thicknessMm.HasValue)
            {
                if (exact != null)
                    return exact;
            }
            else
            {
                bool create = b.FallbackTypes || string.IsNullOrEmpty(typeName);
                bool hasSeed = b.ToposolidTypes.Any(t => t.GetCompoundStructure() != null);
                var decision = DecideTypeByThickness(
                    typeName, thicknessMm, thicknessMm.Value, create, hasSeed,
                    ReadToposolidTypeThicknesses(b, materialName), "bimmux Toposolid ");
                if (decision.Kind == ThicknessTypeDecisionKind.UseExisting)
                    return b.ToposolidTypes.First(t => string.Equals(t.Name, decision.TargetTypeName, StringComparison.OrdinalIgnoreCase));
                if (decision.Kind == ThicknessTypeDecisionKind.CreateOwn)
                {
                    var own = CreateOwnToposolidType(b, decision.TargetTypeName, thicknessMm.Value, materialName, syncKey);
                    if (own != null)
                        return own;
                }
                if (exact != null)
                {
                    AddOwnTypeWarning(b, syncKey,
                        $"Toposolid type '{exact.Name}' does not match thickness {FormatSizeMm(thicknessMm.Value)} mm of the toposolid" +
                        (create ? ", and the exact type could not be built." : ". Pass --fallback-types to build the exact type."));
                    return exact;
                }
            }

            var fb = b.ToposolidTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "ToposolidType", typeName, fb.Name);
                else if (thicknessMm.HasValue)
                    AddOwnTypeWarning(b, syncKey,
                        $"Toposolid needs thickness {FormatSizeMm(thicknessMm.Value)} mm, but got type '{fb.Name}'.");
                return fb;
            }
            throw MissingTypeEx("ToposolidType", typeName, syncKey, b.ToposolidTypes.Select(t => t.Name));
        }

        private static FloorType ResolveFloorType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.FloorTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.FloorTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "FloorType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("FloorType", typeName, syncKey, b.FloorTypes.Select(t => t.Name));
        }

        private static CeilingType ResolveCeilingType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.CeilingTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.CeilingTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "CeilingType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("CeilingType", typeName, syncKey, b.CeilingTypes.Select(t => t.Name));
        }

        private static RoofType ResolveRoofType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.RoofTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.RoofTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "RoofType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("RoofType", typeName, syncKey, b.RoofTypes.Select(t => t.Name));
        }

        private static StairsType ResolveStairsType(
            BimBuildContext b,
            string typeName,
            string syncKey,
            double waistFt,
            bool waistIsKnown,
            double riserFt,
            double treadFt,
            double widthFt)
        {
            var exact = string.IsNullOrEmpty(typeName)
                ? null
                : b.StairsTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
            if (exact != null && !IsOwnType(exact)) return exact;

            bool create = b.FallbackTypes || string.IsNullOrEmpty(typeName);
            var own = EnsureOwnStairsType(b, typeName, waistFt, riserFt, treadFt, widthFt, create);
            if (own != null) return own;
            if (exact != null)
            {
                if (waistIsKnown)
                    AddOwnTypeWarning(b, syncKey,
                        $"Stairs type '{exact.Name}' has another waist than {FormatSizeMm(waistFt * 304.8)} mm of the stair. " +
                        "Pass --fallback-types to build the exact type.");
                return exact;
            }
            var fb = b.StairsTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "StairsType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("StairsType", typeName, syncKey, b.StairsTypes.Select(t => t.Name));
        }

        private static RailingType ResolveRailingType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.RailingTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.RailingTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "RailingType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("RailingType", typeName, syncKey, b.RailingTypes.Select(t => t.Name));
        }

        /// <summary>
        /// Pure-managed FamilySymbol matching rule.
        /// When both <paramref name="requestedFamily"/> and <paramref name="requestedType"/> are provided,
        /// loose type-only or family-only matches are NEVER returned silently: they are only permitted when
        /// <paramref name="fallbackTypes"/> is true and always set <paramref name="usedFallback"/> = true.
        /// </summary>
        internal static int ResolveSymbolMatchIndex(
            IReadOnlyList<(string FamilyName, string TypeName)> candidates,
            string requestedFamily,
            string requestedType,
            bool fallbackTypes,
            out bool usedFallback)
        {
            usedFallback = false;
            if (candidates == null || candidates.Count == 0)
                return -1;

            bool hasFam = !string.IsNullOrEmpty(requestedFamily);
            bool hasType = !string.IsNullOrEmpty(requestedType);

            if (hasFam && hasType)
            {
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (string.Equals(candidates[i].FamilyName, requestedFamily, StringComparison.OrdinalIgnoreCase) &&
                        string.Equals(candidates[i].TypeName, requestedType, StringComparison.OrdinalIgnoreCase))
                        return i;
                }

                if (!fallbackTypes)
                    return -1;

                // Explicit fallback only: prefer same family first, then same type, then first candidate
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (string.Equals(candidates[i].FamilyName, requestedFamily, StringComparison.OrdinalIgnoreCase))
                    {
                        usedFallback = true;
                        return i;
                    }
                }
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (string.Equals(candidates[i].TypeName, requestedType, StringComparison.OrdinalIgnoreCase))
                    {
                        usedFallback = true;
                        return i;
                    }
                }

                usedFallback = true;
                return 0;
            }

            if (hasType)
            {
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (string.Equals(candidates[i].TypeName, requestedType, StringComparison.OrdinalIgnoreCase))
                        return i;
                }
            }
            else if (hasFam)
            {
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (string.Equals(candidates[i].FamilyName, requestedFamily, StringComparison.OrdinalIgnoreCase))
                        return i;
                }
            }
            else
            {
                return 0;
            }

            if (fallbackTypes)
            {
                usedFallback = true;
                return 0;
            }

            return -1;
        }

        private static FamilySymbol ResolveFamilySymbol(
            BimBuildContext b,
            string familyName,
            string typeName,
            BuiltInCategory? preferredCategory,
            string syncKey,
            BuiltInCategory? altCategory = null)
        {
            if (NativeFamilyPolicyHelper.IsBlockedFamilyReference(null, familyName, b.BlockedFamilyRefs, b.BlockedFamilyNames, out string blockedName))
                throw NativeFamilyPolicyHelper.BuildBlockedFamilyCollisionException(syncKey, blockedName);

            List<FamilySymbol> candidates = b.FamilySymbols
                .Where(s => s != null && s.IsValidObject && !b.BlockedFamilyNames.Contains(s.FamilyName ?? string.Empty))
                .ToList();
            if (preferredCategory.HasValue)
            {
                var catMatches = candidates.Where(s =>
                    s.Category != null &&
                    (s.Category.Id.Value == (long)preferredCategory.Value ||
                     (altCategory.HasValue && s.Category.Id.Value == (long)altCategory.Value))).ToList();
                if (catMatches.Count > 0)
                    candidates = catMatches;
            }

            var pairs = candidates.Select(s => (s.FamilyName, s.Name)).ToList();
            int matchIdx = ResolveSymbolMatchIndex(pairs, familyName, typeName, b.FallbackTypes, out bool usedFallback);
            if (matchIdx >= 0)
            {
                var chosen = candidates[matchIdx];
                if (usedFallback)
                    AddFallbackWarning(b, syncKey, "FamilySymbol", $"{familyName}:{typeName}", $"{chosen.FamilyName}:{chosen.Name}");
                return chosen;
            }

            throw MissingTypeEx(
                "FamilySymbol",
                $"{familyName}:{typeName}",
                syncKey,
                candidates.Select(s => $"{s.FamilyName}:{s.Name}"));
        }

        private static ElementId ResolveMaterialId(BimBuildContext b, string matName, string syncKey)
        {
            if (string.IsNullOrWhiteSpace(matName))
                return ElementId.InvalidElementId;

            if (b.MaterialsByName.TryGetValue(matName.Trim(), out var mat))
                return mat.Id;

            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "material_resolver",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = $"Material '{matName}' not found in document; using default material."
            });
            return ElementId.InvalidElementId;
        }

        private static BimmuxException MissingTypeEx(string typeKind, string requested, string syncKey, IEnumerable<string> available)
        {
            var sample = available
                .Where(n => !string.IsNullOrWhiteSpace(n))
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .OrderBy(n => n, StringComparer.OrdinalIgnoreCase)
                .Take(15)
                .Cast<object>()
                .ToList();

            return new BimmuxException(
                "MISSING_TYPE",
                $"{typeKind} '{requested}' not found in document.",
                hint: $"Pick an exact {typeKind} from context.available (or 'bimmux pull --catalog'), or re-run with --fallback-types.",
                retryable: false,
                syncKey: syncKey,
                field: "type_name",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type_kind"] = typeKind,
                    ["requested"] = requested ?? string.Empty,
                    ["available"] = sample
                });
        }

        private static void AddFallbackWarning(BimBuildContext b, string syncKey, string kind, string requested, string chosen)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "type_resolver",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = $"{kind} '{requested}' not found; fell back to '{chosen}'."
            });
        }

        private static double? TryGetOptionalDouble(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return null;
            try { return Convert.ToDouble(val); }
            catch { return null; }
        }

        private static double GetDouble(Dictionary<string, object> dict, string key, double fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToDouble(val); }
            catch { return fallback; }
        }

        /// <summary>
        /// Pure-managed builder for structured <c>HOSTED_ANNOTATIONS_LOST</c> warnings emitted before
        /// a recreate fallback deletes an existing Revit element that hosts dimensions or tags (ARC-213).
        /// </summary>
        internal static Dictionary<string, object> BuildHostedAnnotationsLostWarning(
            string syncKey,
            long elementId,
            int dependentCount,
            IEnumerable<string> affectedViewNames,
            int dimensionCount = 0,
            int tagCount = 0)
        {
            var sortedViews = (affectedViewNames ?? Enumerable.Empty<string>())
                .Where(v => !string.IsNullOrWhiteSpace(v))
                .Select(v => v.Trim())
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .OrderBy(v => v, StringComparer.OrdinalIgnoreCase)
                .ToList();

            var breakdownParts = new List<string>();
            if (dimensionCount > 0)
                breakdownParts.Add($"{dimensionCount} dimension(s)");
            if (tagCount > 0)
                breakdownParts.Add($"{tagCount} tag(s)");
            string breakdown = breakdownParts.Count > 0
                ? $" ({string.Join(", ", breakdownParts)})"
                : string.Empty;

            string viewSuffix = sortedViews.Count > 0
                ? $" in view(s): {string.Join(", ", sortedViews)}"
                : string.Empty;

            string keyLabel = syncKey ?? string.Empty;
            var warning = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "bim_builder",
                ["severity"] = "warning",
                ["code"] = "HOSTED_ANNOTATIONS_LOST",
                ["sync_key"] = keyLabel,
                ["element_id"] = elementId,
                ["dependent_count"] = dependentCount,
                ["affected_views"] = sortedViews.Cast<object>().ToList(),
                ["message"] = $"Recreating '{keyLabel}' (element_id={elementId}) will delete {dependentCount} hosted annotation(s){breakdown}{viewSuffix}."
            };
            if (dimensionCount > 0)
                warning["dimension_count"] = dimensionCount;
            if (tagCount > 0)
                warning["tag_count"] = tagCount;
            return warning;
        }

        internal static Dictionary<string, object> BuildHostedAnnotationsCheckFailedWarning(
            string syncKey,
            long elementId,
            string errorMessage)
        {
            string keyLabel = syncKey ?? string.Empty;
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "bim_builder",
                ["severity"] = "warning",
                ["code"] = "HOSTED_ANNOTATIONS_CHECK_FAILED",
                ["sync_key"] = keyLabel,
                ["element_id"] = elementId,
                ["message"] = $"Could not inspect dependent dimensions/tags before recreating '{keyLabel}' (element_id={elementId}): {errorMessage}"
            };
        }

        internal static void WarnIfHostedAnnotationsWillBeLost(BimBuildContext b, ElementId existingId, string syncKey)
        {
            if (b?.Doc == null || existingId == null || existingId == ElementId.InvalidElementId)
                return;
            WarnIfHostedAnnotationsWillBeLost(b.Doc, b.Warnings, b.Doc.GetElement(existingId), syncKey);
        }

        internal static void WarnIfHostedAnnotationsWillBeLost(BimBuildContext b, Element existing, string syncKey)
        {
            if (b == null)
                return;
            WarnIfHostedAnnotationsWillBeLost(b.Doc, b.Warnings, existing, syncKey);
        }

        /// <summary>
        /// Revit <see cref="ElementMulticlassFilter"/> / <see cref="ElementClassFilter"/> supported base types for
        /// hosted annotations. Subclasses rejected by Revit's class filter (such as <c>RoomTag</c>, <c>AreaTag</c>,
        /// and <c>SpaceTag</c>) are deliberately excluded here; <see cref="SpatialElementTag"/> is queried instead
        /// and narrowed in managed code.
        /// </summary>
        internal static readonly string[] HostedAnnotationFilterTypeNames =
        {
            "Autodesk.Revit.DB.Dimension",
            "Autodesk.Revit.DB.IndependentTag",
            "Autodesk.Revit.DB.SpatialElementTag"
        };

        private static Type[] ResolveHostedAnnotationFilterTypes()
        {
            var types = new List<Type>(HostedAnnotationFilterTypeNames.Length);
            foreach (var name in HostedAnnotationFilterTypeNames)
            {
                switch (name)
                {
                    case "Autodesk.Revit.DB.Dimension": types.Add(typeof(Dimension)); break;
                    case "Autodesk.Revit.DB.IndependentTag": types.Add(typeof(IndependentTag)); break;
                    case "Autodesk.Revit.DB.SpatialElementTag": types.Add(typeof(SpatialElementTag)); break;
                    default:
                        throw new InvalidOperationException($"Unsupported hosted annotation filter type '{name}'.");
                }
            }
            return types.ToArray();
        }

        /// <summary>
        /// Checks whether deleting <paramref name="existing"/> during a recreate fallback will destroy
        /// dependent Revit dimensions or tags (<see cref="Dimension"/>, <see cref="IndependentTag"/>,
        /// <see cref="RoomTag"/>, <see cref="AreaTag"/> via <see cref="SpatialElementTag"/>) and emits a
        /// structured <c>HOSTED_ANNOTATIONS_LOST</c> warning naming the sync_key, dependent count, and affected
        /// view names.
        /// </summary>
        internal static void WarnIfHostedAnnotationsWillBeLost(
            Document doc,
            List<Dictionary<string, object>> warnings,
            Element existing,
            string syncKey)
        {
            if (doc == null || warnings == null || existing == null || !existing.IsValidObject)
                return;

            long elemId = existing.Id?.Value ?? -1L;
            try
            {
                var filter = new ElementMulticlassFilter(ResolveHostedAnnotationFilterTypes());
                var depIds = existing.GetDependentElements(filter);
                if (depIds == null || depIds.Count == 0)
                    return;

                int dimCount = 0;
                int tagCount = 0;
                var viewNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var depId in depIds)
                {
                    var dep = doc.GetElement(depId);
                    if (dep == null)
                        continue;
                    if (dep is Dimension)
                        dimCount++;
                    else if (dep is IndependentTag || dep is RoomTag || dep is AreaTag)
                        tagCount++;
                    else
                        continue;

                    var ownerViewId = dep.OwnerViewId;
                    if (ownerViewId != null && ownerViewId != ElementId.InvalidElementId)
                    {
                        if (doc.GetElement(ownerViewId) is View v && !string.IsNullOrWhiteSpace(v.Name))
                            viewNames.Add(v.Name);
                    }
                }

                int matchedCount = dimCount + tagCount;
                if (matchedCount == 0)
                    return;

                warnings.Add(BuildHostedAnnotationsLostWarning(
                    syncKey,
                    elemId,
                    matchedCount,
                    viewNames,
                    dimCount,
                    tagCount));
            }
            catch (Exception ex)
            {
                warnings.Add(BuildHostedAnnotationsCheckFailedWarning(syncKey, elemId, ex.Message));
            }
        }
    }
}
