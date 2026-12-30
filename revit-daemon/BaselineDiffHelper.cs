using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Diff classification for a single incoming IR element against a baseline IR snapshot (ARC-243).
    /// </summary>
    internal sealed class BaselineElementDiff
    {
        public int IncomingIndex { get; set; }
        public string SyncKey { get; set; }
        public string Kind { get; set; }
        /// <summary><c>unchanged</c>, <c>changed</c>, or <c>added</c>.</summary>
        public string Status { get; set; }
        /// <summary><c>unique_id</c>, <c>element_id</c>, <c>sync_key</c>, <c>spatial_signature</c>, or null for added.</summary>
        public string MatchedBy { get; set; }
        public int? BaselineIndex { get; set; }
        public string BaselineSyncKey { get; set; }
        public string BaselineUniqueId { get; set; }
        public long? BaselineElementId { get; set; }
        public List<string> ChangedFields { get; } = new List<string>();
        public List<string> ProtectedFields { get; } = new List<string>();
        /// <summary>True when only metadata/parameters/workset/annotations changed (no geometry rebuild required).</summary>
        public bool ParamsOnly { get; set; }
        /// <summary>
        /// Effective cloned element prepared for <c>apply</c>: carries matched baseline adoption hints
        /// (<c>revit.unique_id</c> / <c>revit.element_id</c>), preserves omitted/lossy fields, and restricts
        /// <c>parameters</c>/<c>workset</c> to changed entries only.
        /// </summary>
        public Dictionary<string, object> ProtectedElement { get; set; }

        public Dictionary<string, object> ToDictionary()
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["status"] = Status ?? string.Empty
            };
            if (!string.IsNullOrEmpty(MatchedBy))
                dict["matched_by"] = MatchedBy;
            if (!string.IsNullOrEmpty(BaselineSyncKey) && !string.Equals(BaselineSyncKey, SyncKey, StringComparison.Ordinal))
                dict["baseline_sync_key"] = BaselineSyncKey;
            if (!string.IsNullOrEmpty(BaselineUniqueId))
                dict["unique_id"] = BaselineUniqueId;
            if (BaselineElementId.HasValue && BaselineElementId.Value > 0)
                dict["element_id"] = BaselineElementId.Value;
            if (ChangedFields.Count > 0)
                dict["changed_fields"] = ChangedFields.Cast<object>().ToList();
            if (ProtectedFields.Count > 0)
                dict["protected_fields"] = ProtectedFields.Cast<object>().ToList();
            if (Status == BaselineDiffHelper.StatusChanged)
                dict["params_only"] = ParamsOnly;
            return dict;
        }
    }

    /// <summary>
    /// Baseline element absent from the incoming IR (ARC-243). Never deleted unless explicitly authorized
    /// via <c>--delete-keys</c>.
    /// </summary>
    internal sealed class BaselineRemovedElement
    {
        public int BaselineIndex { get; set; }
        public string SyncKey { get; set; }
        public string Kind { get; set; }
        public string UniqueId { get; set; }
        public long? ElementId { get; set; }
        public bool WillDelete { get; set; }

        public Dictionary<string, object> ToDictionary()
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["will_delete"] = WillDelete
            };
            if (!string.IsNullOrEmpty(UniqueId))
                dict["unique_id"] = UniqueId;
            if (ElementId.HasValue && ElementId.Value > 0)
                dict["element_id"] = ElementId.Value;
            return dict;
        }
    }

    /// <summary>
    /// Full baseline diff result produced by <see cref="BaselineDiffHelper.ComputeDiff"/> (ARC-243).
    /// </summary>
    internal sealed class BaselineDiffResult
    {
        public List<BaselineElementDiff> ByIncomingIndex { get; } = new List<BaselineElementDiff>();
        public List<BaselineElementDiff> Unchanged { get; } = new List<BaselineElementDiff>();
        public List<BaselineElementDiff> Changed { get; } = new List<BaselineElementDiff>();
        public List<BaselineElementDiff> Added { get; } = new List<BaselineElementDiff>();
        public List<BaselineRemovedElement> Removed { get; } = new List<BaselineRemovedElement>();
        public List<Dictionary<string, object>> Warnings { get; } = new List<Dictionary<string, object>>();

        public int ExplicitDeleteCount => Removed.Count(r => r.WillDelete);

        public BaselineElementDiff GetForIncomingIndex(int index)
        {
            return index >= 0 && index < ByIncomingIndex.Count ? ByIncomingIndex[index] : null;
        }

        public Dictionary<string, object> ToDictionary()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["enabled"] = true,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["unchanged"] = Unchanged.Count,
                    ["changed"] = Changed.Count,
                    ["added"] = Added.Count,
                    ["removed"] = Removed.Count,
                    ["explicit_deletes"] = ExplicitDeleteCount
                },
                ["unchanged"] = Unchanged.Select(x => (object)x.ToDictionary()).ToList(),
                ["changed"] = Changed.Select(x => (object)x.ToDictionary()).ToList(),
                ["added"] = Added.Select(x => (object)x.ToDictionary()).ToList(),
                ["removed"] = Removed.Select(x => (object)x.ToDictionary()).ToList()
            };
        }
    }

    /// <summary>
    /// Single level elevation delta when <c>--keep-existing-levels</c> preserves an existing Revit level (ARC-249).
    /// </summary>
    internal sealed class LevelDeltaInfo
    {
        public string LevelName { get; set; }
        public string SyncKey { get; set; }
        public double IrElevationMm { get; set; }
        public double RevitElevationMm { get; set; }
        public double DeltaZMm { get; set; }
        public bool IsMonitored { get; set; }
        public int CompensatedElementsCount { get; set; }

        public Dictionary<string, object> ToDictionary()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["level_name"] = LevelName ?? string.Empty,
                ["sync_key"] = SyncKey ?? string.Empty,
                ["ir_elevation_mm"] = Math.Round(IrElevationMm, 2),
                ["revit_elevation_mm"] = Math.Round(RevitElevationMm, 2),
                ["delta_z_mm"] = Math.Round(DeltaZMm, 2),
                ["is_monitored"] = IsMonitored,
                ["compensated_elements"] = CompensatedElementsCount
            };
        }
    }

    /// <summary>
    /// Result of compensating per-level Z deltas into dependent element offsets (ARC-249).
    /// </summary>
    internal sealed class LevelCompensationResult
    {
        public List<Dictionary<string, object>> CompensatedElements { get; } = new List<Dictionary<string, object>>();
        public List<LevelDeltaInfo> LevelDeltas { get; } = new List<LevelDeltaInfo>();
        public int CompensatedElementCount { get; set; }

        public Dictionary<string, object> ToSummaryDictionary()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["enabled"] = true,
                ["compensated_elements"] = CompensatedElementCount,
                ["level_deltas"] = LevelDeltas.Select(d => (object)d.ToDictionary()).ToList()
            };
        }
    }

    /// <summary>
    /// Pure-managed baseline diff engine (ARC-243) and Copy/Monitor monitored-level guard &amp;
    /// <c>--keep-existing-levels</c> offset compensator (ARC-249).
    /// Zero RevitAPI references so all logic executes directly in headless xUnit tests.
    /// </summary>
    internal static class BaselineDiffHelper
    {
        internal const string StatusUnchanged = "unchanged";
        internal const string StatusChanged = "changed";
        internal const string StatusAdded = "added";
        internal const string StatusRemoved = "removed";

        internal const string MatchUniqueId = "unique_id";
        internal const string MatchElementId = "element_id";
        internal const string MatchSyncKey = "sync_key";
        internal const string MatchSpatialSignature = "spatial_signature";

        internal const string CodeMonitoredLevelProtected = "MONITORED_LEVEL_PROTECTED";
        internal const string CodeDeleteKeyNotFound = "BASELINE_DELETE_KEY_NOT_FOUND";
        internal const string CodeDeleteKeyNotRemoved = "BASELINE_DELETE_KEY_NOT_REMOVED";

        internal const double DefaultSpatialMatchTolMm = 10.0;
        internal const double DefaultGeomDiffTolMm = 0.5;
        internal const double DefaultScalarDiffTol = 1e-6;
        internal const double DefaultAngleDiffTolDeg = 0.05;
        internal const double MonitoredLevelElevationTolMm = 0.5;

        private static readonly HashSet<string> IgnoredDiffKeys = new HashSet<string>(StringComparer.Ordinal)
        {
            "sync_key",
            "kind",
            "revit",
            "revit_unique_id",
            "revit_element_id",
            "content_hash",
            "extensions",
            "annotations",
            "quantities",
            "link_source",
            "lossy",
            "layer",
            "id"
        };

        private static readonly HashSet<string> DocUnitScalarFields = new HashSet<string>(StringComparer.Ordinal)
        {
            "elevation",
            "base_offset",
            "top_offset",
            "offset",
            "height",
            "sill_height",
            "width",
            "depth",
            "thickness",
            "diameter",
            "radius",
            "length"
        };

        private static readonly HashSet<string> MillimeterScalarFields = new HashSet<string>(StringComparer.Ordinal)
        {
            "thickness_mm",
            "width_mm",
            "depth_mm",
            "height_mm",
            "diameter_mm",
            "edge_inset_mm"
        };

        private static readonly HashSet<string> AngleDegFields = new HashSet<string>(StringComparer.Ordinal)
        {
            "rotation_deg",
            "slope_deg"
        };

        private static readonly HashSet<string> DocUnitGeometryFields = new HashSet<string>(StringComparer.Ordinal)
        {
            "curve",
            "boundary",
            "polygon",
            "profile",
            "openings",
            "location",
            "base_point",
            "top_point",
            "position",
            "point",
            "points",
            "start",
            "end",
            "mid",
            "center",
            "centre",
            "control_points",
            "path",
            "runs",
            "landings"
        };

        private static readonly string[] CurtainMullionSubfields =
        {
            "mullion_types",
            "mullions",
            "remove_mullions",
            "mullion_parameters"
        };

        private static readonly string[] CurtainPanelSubfields =
        {
            "panels",
            "panel_parameters",
            "panel_parameters_by_type"
        };

        private static readonly string[] CurtainProtectedOnOmitSubfields =
        {
            "panels",
            "mullion_types",
            "mullions",
            "remove_mullions",
            "merged_cells",
            "mullion_parameters",
            "panel_parameters",
            "panel_parameters_by_type"
        };

        // ------------------------------------------------------------------
        // Units & Identity Extraction
        // ------------------------------------------------------------------

        internal static double UnitsToMm(string units)
        {
            if (string.IsNullOrWhiteSpace(units))
                return 1.0;
            switch (units.Trim().ToLowerInvariant())
            {
                case "m":
                case "meter":
                case "meters":
                case "metre":
                case "metres":
                    return 1000.0;
                case "cm":
                    return 10.0;
                case "ft":
                case "foot":
                case "feet":
                    return 304.8;
                case "in":
                case "inch":
                case "inches":
                    return 25.4;
                default:
                    return 1.0;
            }
        }

        internal static string ExtractUniqueId(Dictionary<string, object> el)
        {
            if (el == null) return null;

            string direct = JsonCodec.GetString(el, "revit_unique_id")?.Trim();
            if (!string.IsNullOrEmpty(direct))
                return direct;

            var revitObj = JsonCodec.FindObject(el, "revit");
            string fromRevit = JsonCodec.GetString(revitObj, "unique_id")?.Trim();
            if (!string.IsNullOrEmpty(fromRevit))
                return fromRevit;

            var extObj = JsonCodec.FindObject(el, "extensions");
            if (extObj != null)
            {
                string fromExt = JsonCodec.GetString(extObj, "revit_unique_id")?.Trim();
                if (!string.IsNullOrEmpty(fromExt))
                    return fromExt;
                var extRevit = JsonCodec.FindObject(extObj, "revit");
                string fromExtRevit = JsonCodec.GetString(extRevit, "unique_id")?.Trim();
                if (!string.IsNullOrEmpty(fromExtRevit))
                    return fromExtRevit;
            }

            return null;
        }

        internal static long? ExtractElementId(Dictionary<string, object> el)
        {
            if (el == null) return null;

            if (TryReadPositiveLong(el, "revit_element_id", out long direct))
                return direct;

            var revitObj = JsonCodec.FindObject(el, "revit");
            if (TryReadPositiveLong(revitObj, "element_id", out long fromRevit))
                return fromRevit;

            var extObj = JsonCodec.FindObject(el, "extensions");
            if (extObj != null)
            {
                if (TryReadPositiveLong(extObj, "revit_element_id", out long fromExt))
                    return fromExt;
                var extRevit = JsonCodec.FindObject(extObj, "revit");
                if (TryReadPositiveLong(extRevit, "element_id", out long fromExtRevit))
                    return fromExtRevit;
            }

            return null;
        }

        internal static string ExtractWorkset(Dictionary<string, object> el)
        {
            if (el == null) return null;
            string top = JsonCodec.GetString(el, "workset")?.Trim();
            if (!string.IsNullOrEmpty(top))
                return top;
            var revitObj = JsonCodec.FindObject(el, "revit");
            string nested = JsonCodec.GetString(revitObj, "workset")?.Trim();
            return string.IsNullOrEmpty(nested) ? null : nested;
        }

        internal static bool HasExplicitWorkset(Dictionary<string, object> el)
        {
            return !string.IsNullOrEmpty(ExtractWorkset(el));
        }

        // ------------------------------------------------------------------
        // ARC-243: 4-Tier Matching, Field-Level Diff & Omitted/Lossy Protection
        // ------------------------------------------------------------------

        internal static BaselineDiffResult ComputeDiff(
            IList<Dictionary<string, object>> incomingElements,
            IList<Dictionary<string, object>> baselineElements,
            IList<string> explicitDeleteKeys = null,
            double incomingUnitsToMm = 1.0,
            double baselineUnitsToMm = 1.0,
            double spatialTolMm = DefaultSpatialMatchTolMm,
            double geomDiffTolMm = DefaultGeomDiffTolMm,
            bool applyAnnotations = true,
            bool keepExistingLevels = false)
        {
            if (incomingUnitsToMm <= 0.0) incomingUnitsToMm = 1.0;
            if (baselineUnitsToMm <= 0.0) baselineUnitsToMm = 1.0;

            var result = new BaselineDiffResult();
            int incCount = incomingElements?.Count ?? 0;
            int baseCount = baselineElements?.Count ?? 0;

            // Pre-extract baseline identity and spatial signatures
            var baseUids = new string[baseCount];
            var baseElIds = new long?[baseCount];
            var baseSyncKeys = new string[baseCount];
            var baseKinds = new string[baseCount];
            var baseSpatial = new SpatialSignature[baseCount];

            var baseIdxByUid = new Dictionary<string, List<int>>(StringComparer.Ordinal);
            var baseIdxByElId = new Dictionary<long, List<int>>();
            var baseIdxBySyncKey = new Dictionary<string, List<int>>(StringComparer.Ordinal);

            for (int b = 0; b < baseCount; b++)
            {
                var bel = baselineElements[b];
                if (bel == null) continue;

                baseUids[b] = ExtractUniqueId(bel);
                baseElIds[b] = ExtractElementId(bel);
                baseSyncKeys[b] = JsonCodec.GetString(bel, "sync_key", string.Empty)?.Trim() ?? string.Empty;
                baseKinds[b] = (JsonCodec.GetString(bel, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                baseSpatial[b] = BuildSpatialSignature(bel, baselineUnitsToMm);

                if (!string.IsNullOrEmpty(baseUids[b]))
                    AddIndex(baseIdxByUid, baseUids[b], b);
                if (baseElIds[b].HasValue)
                    AddIndex(baseIdxByElId, baseElIds[b].Value, b);
                if (!string.IsNullOrEmpty(baseSyncKeys[b]))
                    AddIndex(baseIdxBySyncKey, baseSyncKeys[b], b);
            }

            var matchedBaseIdx = new int[incCount];
            var matchedBy = new string[incCount];
            for (int i = 0; i < incCount; i++)
                matchedBaseIdx[i] = -1;

            var claimedBase = new bool[baseCount];

            // Pass 1: Match by revit.unique_id / extensions.revit_unique_id
            for (int i = 0; i < incCount; i++)
            {
                var el = incomingElements[i];
                if (el == null) continue;
                string uid = ExtractUniqueId(el);
                if (string.IsNullOrEmpty(uid) || !baseIdxByUid.TryGetValue(uid, out var cands))
                    continue;
                int picked = PickUnclaimed(cands, claimedBase);
                if (picked >= 0)
                {
                    matchedBaseIdx[i] = picked;
                    matchedBy[i] = MatchUniqueId;
                    claimedBase[picked] = true;
                }
            }

            // Pass 2: Match by revit.element_id / extensions.revit_element_id
            for (int i = 0; i < incCount; i++)
            {
                if (matchedBaseIdx[i] >= 0) continue;
                var el = incomingElements[i];
                if (el == null) continue;
                long? elId = ExtractElementId(el);
                if (!elId.HasValue || !baseIdxByElId.TryGetValue(elId.Value, out var cands))
                    continue;
                int picked = PickUnclaimed(cands, claimedBase);
                if (picked >= 0)
                {
                    matchedBaseIdx[i] = picked;
                    matchedBy[i] = MatchElementId;
                    claimedBase[picked] = true;
                }
            }

            // Pass 3: Match by exact sync_key
            for (int i = 0; i < incCount; i++)
            {
                if (matchedBaseIdx[i] >= 0) continue;
                var el = incomingElements[i];
                if (el == null) continue;
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty)?.Trim() ?? string.Empty;
                if (string.IsNullOrEmpty(sk) || !baseIdxBySyncKey.TryGetValue(sk, out var cands))
                    continue;
                int picked = PickUnclaimed(cands, claimedBase);
                if (picked >= 0)
                {
                    matchedBaseIdx[i] = picked;
                    matchedBy[i] = MatchSyncKey;
                    claimedBase[picked] = true;
                }
            }

            // Pass 4: Match by spatial + semantic type signature (within spatialTolMm)
            for (int i = 0; i < incCount; i++)
            {
                if (matchedBaseIdx[i] >= 0) continue;
                var el = incomingElements[i];
                if (el == null) continue;
                var incSig = BuildSpatialSignature(el, incomingUnitsToMm);
                if (!incSig.CanSpatialMatch)
                    continue;

                int bestBase = -1;
                double bestDist = double.PositiveInfinity;
                for (int b = 0; b < baseCount; b++)
                {
                    if (claimedBase[b] || baselineElements[b] == null)
                        continue;
                    if (!SpatialSignaturesMatch(incSig, baseSpatial[b], spatialTolMm, out double dist))
                        continue;
                    if (dist < bestDist)
                    {
                        bestDist = dist;
                        bestBase = b;
                    }
                }

                if (bestBase >= 0)
                {
                    matchedBaseIdx[i] = bestBase;
                    matchedBy[i] = MatchSpatialSignature;
                    claimedBase[bestBase] = true;
                }
            }

            // Classify every incoming element: unchanged / changed / added
            for (int i = 0; i < incCount; i++)
            {
                var el = incomingElements[i];
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty)?.Trim() ?? string.Empty;
                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();

                int bIdx = matchedBaseIdx[i];
                if (bIdx < 0)
                {
                    var added = new BaselineElementDiff
                    {
                        IncomingIndex = i,
                        SyncKey = sk,
                        Kind = kind,
                        Status = StatusAdded,
                        ProtectedElement = el
                    };
                    result.ByIncomingIndex.Add(added);
                    result.Added.Add(added);
                    continue;
                }

                var bel = baselineElements[bIdx];
                var entry = new BaselineElementDiff
                {
                    IncomingIndex = i,
                    SyncKey = sk,
                    Kind = kind,
                    MatchedBy = matchedBy[i],
                    BaselineIndex = bIdx,
                    BaselineSyncKey = baseSyncKeys[bIdx],
                    BaselineUniqueId = baseUids[bIdx],
                    BaselineElementId = baseElIds[bIdx]
                };

                var changedParams = new HashSet<string>(StringComparer.Ordinal);
                bool worksetChanged = false;
                ComputeElementFieldDiff(
                    el,
                    bel,
                    incomingUnitsToMm,
                    baselineUnitsToMm,
                    geomDiffTolMm,
                    applyAnnotations,
                    keepExistingLevels,
                    entry.ChangedFields,
                    entry.ProtectedFields,
                    changedParams,
                    out worksetChanged);

                if (entry.ChangedFields.Count == 0)
                {
                    entry.Status = StatusUnchanged;
                    entry.ParamsOnly = false;
                    result.ByIncomingIndex.Add(entry);
                    result.Unchanged.Add(entry);
                }
                else
                {
                    entry.Status = StatusChanged;
                    entry.ParamsOnly = AreAllChangesParamsOnly(entry.ChangedFields);
                    entry.ProtectedElement = BuildProtectedElementForApply(
                        el,
                        bel,
                        entry.BaselineUniqueId,
                        entry.BaselineElementId,
                        entry.ProtectedFields,
                        changedParams,
                        worksetChanged);
                    result.ByIncomingIndex.Add(entry);
                    result.Changed.Add(entry);
                }
            }

            // Build normalized explicit delete key set
            var normalizedDeleteKeys = new List<string>();
            var deleteKeySetExact = new HashSet<string>(StringComparer.Ordinal);
            var deleteKeySetInsensitive = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (explicitDeleteKeys != null)
            {
                foreach (var raw in explicitDeleteKeys)
                {
                    if (string.IsNullOrWhiteSpace(raw)) continue;
                    foreach (var part in raw.Split(','))
                    {
                        string k = part.Trim();
                        if (string.IsNullOrEmpty(k)) continue;
                        if (deleteKeySetExact.Add(k))
                            normalizedDeleteKeys.Add(k);
                        deleteKeySetInsensitive.Add(k);
                    }
                }
            }

            var matchedDeleteKeys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            // Classify unmatched baseline elements as removed (NEVER deleted unless explicitly in --delete-keys)
            for (int b = 0; b < baseCount; b++)
            {
                if (claimedBase[b] || baselineElements[b] == null)
                    continue;

                bool authorized = IsExplicitlyAuthorizedForDelete(
                    baseSyncKeys[b],
                    baseUids[b],
                    deleteKeySetExact,
                    deleteKeySetInsensitive,
                    out string matchedKey);
                if (authorized && !string.IsNullOrEmpty(matchedKey))
                    matchedDeleteKeys.Add(matchedKey);

                result.Removed.Add(new BaselineRemovedElement
                {
                    BaselineIndex = b,
                    SyncKey = baseSyncKeys[b],
                    Kind = baseKinds[b],
                    UniqueId = baseUids[b],
                    ElementId = baseElIds[b],
                    WillDelete = authorized
                });
            }

            // Warn about any explicit --delete-keys that matched a still-present element or matched nothing in baseline
            if (normalizedDeleteKeys.Count > 0)
            {
                var presentSyncKeys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                var presentUids = new HashSet<string>(StringComparer.Ordinal);
                foreach (var item in result.ByIncomingIndex)
                {
                    if (!string.IsNullOrEmpty(item.SyncKey)) presentSyncKeys.Add(item.SyncKey);
                    if (!string.IsNullOrEmpty(item.BaselineSyncKey)) presentSyncKeys.Add(item.BaselineSyncKey);
                    if (!string.IsNullOrEmpty(item.BaselineUniqueId)) presentUids.Add(item.BaselineUniqueId);
                }

                foreach (var dk in normalizedDeleteKeys)
                {
                    if (matchedDeleteKeys.Contains(dk))
                        continue;

                    if (presentSyncKeys.Contains(dk) || presentUids.Contains(dk))
                    {
                        result.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "baseline_diff",
                            ["severity"] = "warning",
                            ["code"] = CodeDeleteKeyNotRemoved,
                            ["sync_key"] = dk,
                            ["message"] = $"--delete-keys entry '{dk}' is still present in the incoming IR and was not deleted."
                        });
                    }
                    else
                    {
                        result.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "baseline_diff",
                            ["severity"] = "warning",
                            ["code"] = CodeDeleteKeyNotFound,
                            ["sync_key"] = dk,
                            ["message"] = $"--delete-keys entry '{dk}' did not match any removed element in the baseline IR."
                        });
                    }
                }
            }

            return result;
        }

        internal static bool IsExplicitlyAuthorizedForDelete(
            string baselineSyncKey,
            string baselineUniqueId,
            ISet<string> deleteKeysExact,
            ISet<string> deleteKeysInsensitive,
            out string matchedKey)
        {
            matchedKey = null;
            if ((deleteKeysExact == null || deleteKeysExact.Count == 0) &&
                (deleteKeysInsensitive == null || deleteKeysInsensitive.Count == 0))
            {
                return false;
            }

            if (!string.IsNullOrEmpty(baselineUniqueId) &&
                deleteKeysExact != null &&
                deleteKeysExact.Contains(baselineUniqueId))
            {
                matchedKey = baselineUniqueId;
                return true;
            }

            if (!string.IsNullOrEmpty(baselineSyncKey) &&
                deleteKeysInsensitive != null &&
                deleteKeysInsensitive.Contains(baselineSyncKey))
            {
                matchedKey = baselineSyncKey;
                return true;
            }

            return false;
        }

        private static bool AreAllChangesParamsOnly(List<string> changedFields)
        {
            if (changedFields == null || changedFields.Count == 0)
                return false;
            foreach (var f in changedFields)
            {
                if (f == "workset" ||
                    f == "annotations.write_parameters" ||
                    f.StartsWith("parameters.", StringComparison.Ordinal))
                {
                    continue;
                }
                return false;
            }
            return true;
        }

        private static bool IsSubsystemLossy(LossyElementInfo lossy, string subsystem)
        {
            if (lossy == null || lossy.Reasons.Count == 0 || string.IsNullOrEmpty(subsystem))
                return false;

            foreach (var raw in lossy.Reasons)
            {
                string r = (raw ?? string.Empty).Trim().ToLowerInvariant();
                if (string.IsNullOrEmpty(r)) continue;

                switch (subsystem)
                {
                    case "curtain_mullions":
                        if (r.Contains("mullion") || (r.Contains("curtain") && !r.Contains("panel")))
                            return true;
                        break;
                    case "curtain_panels":
                        if (r.Contains("panel") || (r.Contains("curtain") && !r.Contains("mullion")))
                            return true;
                        break;
                    case "curtain_general":
                        if (r.Contains("curtain"))
                            return true;
                        break;
                    case "parameters":
                        if (r.Contains("param"))
                            return true;
                        break;
                    case "workset":
                        if (r.Contains("workset"))
                            return true;
                        break;
                    case "profile":
                        if (r.Contains("profile"))
                            return true;
                        break;
                    case "mesh":
                        if (r.Contains("mesh") || r.Contains("tessellat"))
                            return true;
                        break;
                }
            }
            return false;
        }

        private static void ComputeElementFieldDiff(
            Dictionary<string, object> inc,
            Dictionary<string, object> bas,
            double incToMm,
            double basToMm,
            double geomTolMm,
            bool applyAnnotations,
            bool keepExistingLevels,
            List<string> changedFields,
            List<string> protectedFields,
            HashSet<string> changedParamKeys,
            out bool worksetChanged)
        {
            worksetChanged = false;
            var lossy = NativeFamilyPolicyHelper.TryExtractElementLossy(inc);
            string kind = (JsonCodec.GetString(inc, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();

            // 1. Workset (top-level or revit.workset): omitted in incoming => protected
            string incWs = ExtractWorkset(inc);
            string basWs = ExtractWorkset(bas);
            if (!string.IsNullOrEmpty(incWs))
            {
                if (IsSubsystemLossy(lossy, "workset"))
                {
                    AddUnique(protectedFields, "workset");
                }
                else if (!string.Equals(incWs, basWs ?? string.Empty, StringComparison.OrdinalIgnoreCase))
                {
                    worksetChanged = true;
                    AddUnique(changedFields, "workset");
                }
            }
            else if (!string.IsNullOrEmpty(basWs))
            {
                AddUnique(protectedFields, "workset");
            }

            // 2. Parameters: omitted dict or omitted keys => protected; only compare keys present in incoming
            var incParams = JsonCodec.FindObject(inc, "parameters");
            var basParams = JsonCodec.FindObject(bas, "parameters");
            if (incParams == null || incParams.Count == 0)
            {
                if (basParams != null && basParams.Count > 0)
                    AddUnique(protectedFields, "parameters");
            }
            else if (IsSubsystemLossy(lossy, "parameters"))
            {
                AddUnique(protectedFields, "parameters");
            }
            else
            {
                foreach (var kv in incParams.OrderBy(k => k.Key, StringComparer.Ordinal))
                {
                    if (kv.Value == null)
                        continue;
                    bool hasBasVal = basParams != null && basParams.TryGetValue(kv.Key, out var bv) && bv != null;
                    if (!hasBasVal || !ValuesEqual(kv.Value, basParams[kv.Key], 1.0, 1.0, geomTolMm, isLength: false, isAngleDeg: false))
                    {
                        changedParamKeys.Add(kv.Key);
                        AddUnique(changedFields, "parameters." + kv.Key);
                    }
                }
                if (basParams != null)
                {
                    foreach (var bk in basParams.Keys)
                    {
                        if (!incParams.ContainsKey(bk))
                            AddUnique(protectedFields, "parameters." + bk);
                    }
                }
            }

            // 3. Annotations write_parameters (when applyAnnotations is true)
            if (applyAnnotations)
            {
                var incWp = CollectAnnotationWriteParameters(inc);
                var basWp = CollectAnnotationWriteParameters(bas);
                if (incWp.Count > 0)
                {
                    bool wpDiff = false;
                    foreach (var kv in incWp)
                    {
                        if (!basWp.TryGetValue(kv.Key, out var bv) || !ValuesEqual(kv.Value, bv, 1.0, 1.0, geomTolMm, isLength: false, isAngleDeg: false))
                        {
                            wpDiff = true;
                            break;
                        }
                    }
                    if (wpDiff)
                        AddUnique(changedFields, "annotations.write_parameters");
                }
            }

            // 4. Curtain wall structure & protected subfields (panels, mullion_types, mullions, etc.)
            var incCurtain = JsonCodec.FindObject(inc, "curtain");
            var basCurtain = JsonCodec.FindObject(bas, "curtain");
            if (incCurtain == null)
            {
                if (basCurtain != null && basCurtain.Count > 0)
                    AddUnique(protectedFields, "curtain");
            }
            else
            {
                ComputeCurtainDiff(
                    incCurtain,
                    basCurtain,
                    lossy,
                    incToMm,
                    basToMm,
                    geomTolMm,
                    changedFields,
                    protectedFields);
            }

            // 5. All other top-level fields present in incoming (omitted fields are NEVER treated as changed)
            foreach (var kv in inc.OrderBy(k => k.Key, StringComparer.Ordinal))
            {
                string key = kv.Key;
                if (IgnoredDiffKeys.Contains(key) ||
                    key == "workset" ||
                    key == "parameters" ||
                    key == "curtain")
                {
                    continue;
                }

                // Omitted / null in incoming => never clear or overwrite baseline value
                if (kv.Value == null)
                    continue;

                // When --keep-existing-levels is active, existing Revit level elevations stay untouched
                if (keepExistingLevels && kind == "level" && key == "elevation")
                {
                    AddUnique(protectedFields, "elevation");
                    continue;
                }

                if (key == "profile" && IsSubsystemLossy(lossy, "profile") && bas.ContainsKey("profile"))
                {
                    AddUnique(protectedFields, "profile");
                    continue;
                }
                if (key == "mesh" && IsSubsystemLossy(lossy, "mesh") && bas.ContainsKey("mesh"))
                {
                    AddUnique(protectedFields, "mesh");
                    continue;
                }

                bool hasBas = bas.TryGetValue(key, out var basVal) && basVal != null;
                if (!hasBas)
                {
                    // Avoid false diffs for default zero offsets or default false booleans omitted in baseline
                    if (IsDefaultEquivalentValue(key, kv.Value))
                        continue;
                    AddUnique(changedFields, key);
                    continue;
                }

                bool isLength = IsLengthField(key);
                double sInc = ResolveFieldUnitScale(key, incToMm);
                double sBas = ResolveFieldUnitScale(key, basToMm);
                bool isAngle = AngleDegFields.Contains(key);
                if (!ValuesEqual(kv.Value, basVal, sInc, sBas, geomTolMm, isLength, isAngle))
                {
                    AddUnique(changedFields, key);
                }
            }
        }

        private static void ComputeCurtainDiff(
            Dictionary<string, object> incCurtain,
            Dictionary<string, object> basCurtain,
            LossyElementInfo lossy,
            double incToMm,
            double basToMm,
            double geomTolMm,
            List<string> changedFields,
            List<string> protectedFields)
        {
            bool mullionsLossy = IsSubsystemLossy(lossy, "curtain_mullions");
            bool panelsLossy = IsSubsystemLossy(lossy, "curtain_panels");
            bool generalLossy = IsSubsystemLossy(lossy, "curtain_general");

            // Check baseline protected subfields that were omitted in incoming
            if (basCurtain != null)
            {
                foreach (var sub in CurtainProtectedOnOmitSubfields)
                {
                    if (basCurtain.TryGetValue(sub, out var bv) && bv != null &&
                        (!incCurtain.TryGetValue(sub, out var iv) || iv == null))
                    {
                        AddUnique(protectedFields, "curtain." + sub);
                    }
                }
            }

            foreach (var kv in incCurtain.OrderBy(k => k.Key, StringComparer.Ordinal))
            {
                string subKey = kv.Key;
                if (kv.Value == null)
                    continue;

                bool isMullionField = CurtainMullionSubfields.Contains(subKey, StringComparer.Ordinal);
                bool isPanelField = CurtainPanelSubfields.Contains(subKey, StringComparer.Ordinal);

                if ((isMullionField && mullionsLossy) ||
                    (isPanelField && panelsLossy) ||
                    (subKey == "merged_cells" && generalLossy))
                {
                    AddUnique(protectedFields, "curtain." + subKey);
                    continue;
                }

                object basVal = null;
                bool hasBas = basCurtain != null && basCurtain.TryGetValue(subKey, out basVal) && basVal != null;
                if (!hasBas)
                {
                    AddUnique(changedFields, "curtain." + subKey);
                    continue;
                }

                bool isCurtainLength = subKey == "columns" || subKey == "rows";
                double sInc = isCurtainLength ? incToMm : 1.0;
                double sBas = isCurtainLength ? basToMm : 1.0;
                if (!ValuesEqual(kv.Value, basVal, sInc, sBas, geomTolMm, isLength: isCurtainLength, isAngleDeg: false))
                {
                    AddUnique(changedFields, "curtain." + subKey);
                }
            }
        }

        private static Dictionary<string, object> BuildProtectedElementForApply(
            Dictionary<string, object> inc,
            Dictionary<string, object> bas,
            string baselineUniqueId,
            long? baselineElementId,
            List<string> protectedFields,
            HashSet<string> changedParamKeys,
            bool worksetChanged)
        {
            var effective = DeepCloneDict(inc);
            var protectedSet = new HashSet<string>(protectedFields, StringComparer.Ordinal);

            // 1. Attach matched baseline adoption hints (revit.unique_id / revit.element_id)
            var revitDict = JsonCodec.FindObject(effective, "revit");
            if (revitDict == null)
            {
                revitDict = new Dictionary<string, object>(StringComparer.Ordinal);
                effective["revit"] = revitDict;
            }
            if (!string.IsNullOrEmpty(baselineUniqueId))
            {
                if (string.IsNullOrEmpty(JsonCodec.GetString(revitDict, "unique_id")))
                    revitDict["unique_id"] = baselineUniqueId;
                if (string.IsNullOrEmpty(JsonCodec.GetString(effective, "revit_unique_id")))
                    effective["revit_unique_id"] = baselineUniqueId;
            }
            if (baselineElementId.HasValue && baselineElementId.Value > 0)
            {
                if (!TryReadPositiveLong(revitDict, "element_id", out _))
                    revitDict["element_id"] = baselineElementId.Value;
            }

            // 2. Protect workset: only keep revit.workset if explicitly changed
            if (worksetChanged)
            {
                string targetWs = ExtractWorkset(inc);
                if (!string.IsNullOrEmpty(targetWs))
                    revitDict["workset"] = targetWs;
            }
            else
            {
                effective.Remove("workset");
                revitDict.Remove("workset");
            }

            // 3. Protect parameters: restrict to ONLY changed parameter keys (never overwrite/clear omitted/unchanged)
            if (protectedSet.Contains("parameters") || changedParamKeys.Count == 0)
            {
                effective.Remove("parameters");
            }
            else
            {
                var incParams = JsonCodec.FindObject(inc, "parameters");
                if (incParams != null)
                {
                    var onlyChangedParams = new Dictionary<string, object>(StringComparer.Ordinal);
                    foreach (var pk in changedParamKeys)
                    {
                        if (incParams.TryGetValue(pk, out var pv))
                            onlyChangedParams[pk] = DeepCloneValue(pv);
                    }
                    effective["parameters"] = onlyChangedParams;
                }
            }

            // 4. Protect omitted/lossy curtain subfields by restoring baseline values (or stripping lossy incoming)
            var basCurtain = JsonCodec.FindObject(bas, "curtain");
            var effCurtain = JsonCodec.FindObject(effective, "curtain");
            if (effCurtain != null)
            {
                foreach (var pf in protectedFields)
                {
                    if (!pf.StartsWith("curtain.", StringComparison.Ordinal))
                        continue;
                    string subKey = pf.Substring("curtain.".Length);
                    if (basCurtain != null && basCurtain.TryGetValue(subKey, out var basSubVal) && basSubVal != null)
                        effCurtain[subKey] = DeepCloneValue(basSubVal);
                    else
                        effCurtain.Remove(subKey);
                }
            }

            // 5. Protect lossy profile/mesh fields if baseline carries them
            foreach (var geomKey in new[] { "profile", "mesh" })
            {
                if (protectedSet.Contains(geomKey) && bas != null && bas.TryGetValue(geomKey, out var basGeom) && basGeom != null)
                    effective[geomKey] = DeepCloneValue(basGeom);
            }

            return effective;
        }

        // ------------------------------------------------------------------
        // ARC-249: Monitored Level Protection & --keep-existing-levels Compensation
        // ------------------------------------------------------------------

        internal static bool ShouldProtectMonitoredLevelElevation(
            bool isMonitoringLinkElement,
            int monitoredLinkElementCount,
            double elevationDeltaMm)
        {
            return (isMonitoringLinkElement || monitoredLinkElementCount > 0)
                && Math.Abs(elevationDeltaMm) > MonitoredLevelElevationTolMm;
        }

        internal static Dictionary<string, object> BuildMonitoredLevelProtectedWarning(
            string syncKey,
            string levelName,
            long elementId,
            double irElevationMm,
            double revitElevationMm,
            IList<long> monitoredLinkIds = null,
            bool compensatedByKeepExistingLevels = false)
        {
            double deltaMm = Math.Round(irElevationMm - revitElevationMm, 2);
            string actionNote = compensatedByKeepExistingLevels
                ? "kept existing Revit level elevation untouched and compensated delta into dependent element offsets (--keep-existing-levels)."
                : "skipped moving level elevation to protect Copy/Monitor link relationship.";

            var w = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "copy_monitor_guard",
                ["severity"] = "warning",
                ["code"] = CodeMonitoredLevelProtected,
                ["sync_key"] = syncKey ?? string.Empty,
                ["kind"] = "level",
                ["level_name"] = levelName ?? string.Empty,
                ["element_id"] = elementId,
                ["ir_elevation_mm"] = Math.Round(irElevationMm, 2),
                ["revit_elevation_mm"] = Math.Round(revitElevationMm, 2),
                ["delta_z_mm"] = deltaMm,
                ["message"] = FormattableString.Invariant(
                    $"Level '{levelName}' (id={elementId}) is Copy/Monitored from a linked model and differs from IR by {deltaMm:+0.0;-0.0;0.0} mm (IR={irElevationMm:F1} mm vs Revit={revitElevationMm:F1} mm); {actionNote}"),
                ["hint"] = "Pass --keep-existing-levels to preserve existing Revit level elevations and automatically compensate Z deltas into dependent wall, slab, column, and opening offsets."
            };
            if (monitoredLinkIds != null && monitoredLinkIds.Count > 0)
                w["monitored_link_ids"] = monitoredLinkIds.Cast<object>().ToList();
            return w;
        }

        /// <summary>
        /// Computes per-level Z deltas (<c>delta_z_mm = ir_level_elev_mm - revit_level_elev_mm</c>) for every
        /// incoming IR <c>level</c> whose elevation differs from an existing Revit level by more than
        /// <see cref="MonitoredLevelElevationTolMm"/>.
        /// </summary>
        internal static Dictionary<string, double> ComputeLevelDeltasMm(
            IList<Dictionary<string, object>> incomingElements,
            IReadOnlyDictionary<string, double> revitElevMmByName,
            IReadOnlyDictionary<string, double> revitElevMmBySyncKey,
            IReadOnlyDictionary<string, bool> monitoredByName,
            double docUnitsToMm,
            double originZMm,
            out List<LevelDeltaInfo> deltaInfos)
        {
            deltaInfos = new List<LevelDeltaInfo>();
            var deltaByLookupKey = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
            if (incomingElements == null || incomingElements.Count == 0)
                return deltaByLookupKey;
            if (docUnitsToMm <= 0.0)
                docUnitsToMm = 1.0;

            foreach (var el in incomingElements)
            {
                if (el == null) continue;
                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim();
                if (!string.Equals(kind, "level", StringComparison.OrdinalIgnoreCase))
                    continue;
                if (!TryReadFiniteDouble(el, "elevation", out double rawElev))
                    continue;

                string name = JsonCodec.GetString(el, "name")?.Trim() ?? string.Empty;
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty)?.Trim() ?? string.Empty;
                double irElevMm = rawElev * docUnitsToMm + originZMm;

                double revitElevMm;
                bool matched = false;
                if (!string.IsNullOrEmpty(sk) && revitElevMmBySyncKey != null && revitElevMmBySyncKey.TryGetValue(sk, out revitElevMm))
                {
                    matched = true;
                }
                else if (!string.IsNullOrEmpty(name) && revitElevMmByName != null && revitElevMmByName.TryGetValue(name, out revitElevMm))
                {
                    matched = true;
                }
                else
                {
                    revitElevMm = 0.0;
                }

                if (!matched)
                    continue;

                double deltaMm = irElevMm - revitElevMm;
                if (Math.Abs(deltaMm) <= MonitoredLevelElevationTolMm)
                    continue;

                bool isMonitored = !string.IsNullOrEmpty(name) &&
                    monitoredByName != null &&
                    monitoredByName.TryGetValue(name, out bool mon) &&
                    mon;

                if (!string.IsNullOrEmpty(name))
                    deltaByLookupKey[name] = deltaMm;
                if (!string.IsNullOrEmpty(sk))
                    deltaByLookupKey[sk] = deltaMm;

                deltaInfos.Add(new LevelDeltaInfo
                {
                    LevelName = name,
                    SyncKey = sk,
                    IrElevationMm = irElevMm,
                    RevitElevationMm = revitElevMm,
                    DeltaZMm = deltaMm,
                    IsMonitored = isMonitored
                });
            }

            return deltaByLookupKey;
        }

        /// <summary>
        /// Pure-managed <c>--keep-existing-levels</c> offset compensator (ARC-249).
        /// Given per-level elevation deltas <c>delta_z_mm = ir_level_elev_mm - revit_level_elev_mm</c>,
        /// returns cloned elements with dependent offsets adjusted so world Z geometry stays exact while
        /// existing Revit levels remain unmoved:
        /// <list type="bullet">
        /// <item><c>wall</c>: <c>base_offset</c> (+base level delta) &amp; <c>top_offset</c> (+<c>top_level</c> delta)</item>
        /// <item><c>floor</c> / <c>ceiling</c> / <c>roof</c> / <c>toposolid</c>: <c>offset</c> (+<c>level</c> delta)</item>
        /// <item><c>column</c> / <c>stair</c> / <c>ramp</c>: <c>base_offset</c> (+base level delta) &amp; <c>top_offset</c> (+<c>top_level</c> delta)</item>
        /// <item>hosted doors &amp; windows (<c>family_instance</c>/<c>door</c>/<c>window</c>): <c>sill_height</c> (+<c>level</c> delta)</item>
        /// </list>
        /// </summary>
        internal static LevelCompensationResult CompensateLevelDeltas(
            IList<Dictionary<string, object>> elements,
            IReadOnlyDictionary<string, double> levelDeltasMm,
            double docUnitsToMm = 1.0,
            IList<LevelDeltaInfo> existingDeltaInfos = null)
        {
            var result = new LevelCompensationResult();
            if (docUnitsToMm <= 0.0)
                docUnitsToMm = 1.0;

            var deltaInfoByKey = new Dictionary<string, LevelDeltaInfo>(StringComparer.OrdinalIgnoreCase);
            if (existingDeltaInfos != null)
            {
                foreach (var info in existingDeltaInfos)
                {
                    result.LevelDeltas.Add(info);
                    if (!string.IsNullOrEmpty(info.LevelName) && !deltaInfoByKey.ContainsKey(info.LevelName))
                        deltaInfoByKey[info.LevelName] = info;
                    if (!string.IsNullOrEmpty(info.SyncKey) && !deltaInfoByKey.ContainsKey(info.SyncKey))
                        deltaInfoByKey[info.SyncKey] = info;
                }
            }
            else if (levelDeltasMm != null)
            {
                foreach (var kv in levelDeltasMm.OrderBy(k => k.Key, StringComparer.OrdinalIgnoreCase))
                {
                    if (Math.Abs(kv.Value) <= MonitoredLevelElevationTolMm)
                        continue;
                    var info = new LevelDeltaInfo
                    {
                        LevelName = kv.Key,
                        DeltaZMm = kv.Value
                    };
                    result.LevelDeltas.Add(info);
                    deltaInfoByKey[kv.Key] = info;
                }
            }

            if (elements == null || elements.Count == 0)
                return result;

            bool TryLookupDelta(string levelRef, out double deltaMm, out LevelDeltaInfo info)
            {
                deltaMm = 0.0;
                info = null;
                if (string.IsNullOrWhiteSpace(levelRef) || levelDeltasMm == null)
                    return false;
                string key = levelRef.Trim();
                if (!levelDeltasMm.TryGetValue(key, out deltaMm) || Math.Abs(deltaMm) <= MonitoredLevelElevationTolMm)
                    return false;
                deltaInfoByKey.TryGetValue(key, out info);
                return true;
            }

            foreach (var el in elements)
            {
                if (el == null)
                {
                    result.CompensatedElements.Add(null);
                    continue;
                }

                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (kind == "level" || levelDeltasMm == null || levelDeltasMm.Count == 0)
                {
                    result.CompensatedElements.Add(el);
                    continue;
                }

                string baseLevelRef = JsonCodec.GetString(el, "level")?.Trim();
                if (string.IsNullOrEmpty(baseLevelRef))
                    baseLevelRef = JsonCodec.GetString(el, "base_level")?.Trim();
                string topLevelRef = JsonCodec.GetString(el, "top_level")?.Trim();

                bool hasBaseDelta = TryLookupDelta(baseLevelRef, out double baseDeltaMm, out var baseInfo);
                bool hasTopDelta = TryLookupDelta(topLevelRef, out double topDeltaMm, out var topInfo);

                if (!hasBaseDelta && !hasTopDelta)
                {
                    result.CompensatedElements.Add(el);
                    continue;
                }

                Dictionary<string, object> cloned = null;
                var touchedInfos = new HashSet<LevelDeltaInfo>();

                void EnsureCloned()
                {
                    if (cloned == null)
                        cloned = DeepCloneDict(el);
                }

                void AddOffsetField(string fieldName, double defaultDocVal, double deltaMm, LevelDeltaInfo info)
                {
                    EnsureCloned();
                    double cur = TryReadFiniteDouble(cloned, fieldName, out double existingVal) ? existingVal : defaultDocVal;
                    double updated = Math.Round(cur + (deltaMm / docUnitsToMm), 4);
                    cloned[fieldName] = updated;
                    if (info != null)
                        touchedInfos.Add(info);
                }

                switch (kind)
                {
                    case "wall":
                    case "column":
                    case "stair":
                    case "ramp":
                        if (hasBaseDelta)
                            AddOffsetField("base_offset", 0.0, baseDeltaMm, baseInfo);
                        if (hasTopDelta)
                            AddOffsetField("top_offset", 0.0, topDeltaMm, topInfo);
                        break;

                    case "floor":
                    case "roof":
                    case "toposolid":
                        if (hasBaseDelta)
                            AddOffsetField("offset", 0.0, baseDeltaMm, baseInfo);
                        break;

                    case "ceiling":
                        if (hasBaseDelta)
                            AddOffsetField("offset", 2700.0 / docUnitsToMm, baseDeltaMm, baseInfo);
                        break;

                    case "family_instance":
                    case "door":
                    case "window":
                        if (hasBaseDelta)
                        {
                            bool hasExplicitSill = el.ContainsKey("sill_height") && el["sill_height"] != null;
                            bool isHostedInsert = !string.IsNullOrWhiteSpace(JsonCodec.GetString(el, "host_sync_key")) &&
                                                  !(el.ContainsKey("cell") && el["cell"] != null);
                            if (hasExplicitSill || isHostedInsert || kind == "door" || kind == "window")
                                AddOffsetField("sill_height", 0.0, baseDeltaMm, baseInfo);
                        }
                        break;
                }

                if (cloned != null)
                {
                    result.CompensatedElementCount++;
                    foreach (var ti in touchedInfos)
                        ti.CompensatedElementsCount++;
                    result.CompensatedElements.Add(cloned);
                }
                else
                {
                    result.CompensatedElements.Add(el);
                }
            }

            return result;
        }

        // ------------------------------------------------------------------
        // Spatial & Semantic Signature Extraction (Pass 4)
        // ------------------------------------------------------------------

        private sealed class SpatialSignature
        {
            public string Kind;
            public string Level;
            public string TypeName;
            public string FamilyName;
            public string Name;
            public bool HasPoint;
            public double Px, Py, Pz;
            public bool HasPointZ;
            public bool HasCurve;
            public double C0x, C0y, C0z, C1x, C1y, C1z;
            public bool HasCurveMid;
            public double CMx, CMy, CMz;
            public bool HasBbox;
            public double MinX, MinY, MinZ, MaxX, MaxY, MaxZ;
            public double Cx, Cy, Cz;
            public bool HasBboxZ;
            public bool HasElevation;
            public double ElevationMm;

            public bool CanSpatialMatch =>
                !string.IsNullOrEmpty(Kind) &&
                (HasPoint || HasCurve || HasBbox || (Kind == "level" && (!string.IsNullOrEmpty(Name) || HasElevation)));
        }

        private static SpatialSignature BuildSpatialSignature(Dictionary<string, object> el, double unitsToMm)
        {
            var sig = new SpatialSignature
            {
                Kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant(),
                Level = (JsonCodec.GetString(el, "level") ?? JsonCodec.GetString(el, "base_level") ?? string.Empty).Trim(),
                TypeName = (JsonCodec.GetString(el, "type_name") ?? string.Empty).Trim(),
                FamilyName = (JsonCodec.GetString(el, "family_name") ?? string.Empty).Trim(),
                Name = (JsonCodec.GetString(el, "name") ?? string.Empty).Trim()
            };

            if (sig.Kind == "level" && TryReadFiniteDouble(el, "elevation", out double elev))
            {
                sig.HasElevation = true;
                sig.ElevationMm = elev * unitsToMm;
            }

            // Curve-based elements (wall, beam, grid, pipe, duct, cable_tray, conduit, room_separator)
            var curve = JsonCodec.FindObject(el, "curve");
            if (curve != null && TryExtractCurveEndpointsMm(curve, unitsToMm, out double x0, out double y0, out double z0, out double x1, out double y1, out double z1, out bool hasMid, out double xm, out double ym, out double zm))
            {
                sig.HasCurve = true;
                sig.C0x = x0; sig.C0y = y0; sig.C0z = z0;
                sig.C1x = x1; sig.C1y = y1; sig.C1z = z1;
                sig.HasCurveMid = hasMid;
                sig.CMx = xm; sig.CMy = ym; sig.CMz = zm;
            }

            // Point-based elements (column, family_instance, component_family, mep_equipment, room, area)
            foreach (var ptKey in new[] { "location", "base_point", "position", "point" })
            {
                if (el.TryGetValue(ptKey, out var ptRaw) && TryReadPointMm(ptRaw, unitsToMm, out double px, out double py, out double pz, out bool hasZ))
                {
                    sig.HasPoint = true;
                    sig.Px = px; sig.Py = py; sig.Pz = pz;
                    sig.HasPointZ = hasZ;
                    break;
                }
            }

            // Boundary / profile / points-based elements (floor, ceiling, roof, toposolid, profile wall, room, area, opening)
            var pts = new List<(double X, double Y, double Z, bool HasZ)>();
            foreach (var polyKey in new[] { "boundary", "polygon", "profile", "points", "path" })
            {
                if (el.TryGetValue(polyKey, out var raw))
                {
                    CollectPointsMm(raw, unitsToMm, pts);
                    if (pts.Count > 0)
                        break;
                }
            }
            if (pts.Count > 0)
            {
                double minX = double.MaxValue, minY = double.MaxValue, minZ = double.MaxValue;
                double maxX = double.MinValue, maxY = double.MinValue, maxZ = double.MinValue;
                double sx = 0.0, sy = 0.0, sz = 0.0;
                bool anyZ = false;
                foreach (var p in pts)
                {
                    if (p.X < minX) minX = p.X;
                    if (p.Y < minY) minY = p.Y;
                    if (p.X > maxX) maxX = p.X;
                    if (p.Y > maxY) maxY = p.Y;
                    sx += p.X;
                    sy += p.Y;
                    if (p.HasZ)
                    {
                        anyZ = true;
                        if (p.Z < minZ) minZ = p.Z;
                        if (p.Z > maxZ) maxZ = p.Z;
                        sz += p.Z;
                    }
                }
                sig.HasBbox = true;
                sig.MinX = minX; sig.MinY = minY; sig.MaxX = maxX; sig.MaxY = maxY;
                sig.Cx = sx / pts.Count; sig.Cy = sy / pts.Count;
                sig.HasBboxZ = anyZ;
                if (anyZ)
                {
                    sig.MinZ = minZ; sig.MaxZ = maxZ;
                    sig.Cz = sz / pts.Count;
                }
            }

            return sig;
        }

        private static bool SpatialSignaturesMatch(
            SpatialSignature a,
            SpatialSignature b,
            double tolMm,
            out double distanceMm)
        {
            distanceMm = double.PositiveInfinity;
            if (a == null || b == null)
                return false;

            if (!string.Equals(a.Kind, b.Kind, StringComparison.OrdinalIgnoreCase))
                return false;

            // Level semantic match: same name (case-insensitive) OR same elevation within tolerance
            if (a.Kind == "level")
            {
                if (!string.IsNullOrEmpty(a.Name) && !string.IsNullOrEmpty(b.Name))
                {
                    if (string.Equals(a.Name, b.Name, StringComparison.OrdinalIgnoreCase))
                    {
                        distanceMm = (a.HasElevation && b.HasElevation) ? Math.Abs(a.ElevationMm - b.ElevationMm) : 0.0;
                        return true;
                    }
                    return false;
                }
                if (a.HasElevation && b.HasElevation && Math.Abs(a.ElevationMm - b.ElevationMm) <= tolMm)
                {
                    distanceMm = Math.Abs(a.ElevationMm - b.ElevationMm);
                    return true;
                }
                return false;
            }

            // Same level (when both specify a level)
            if (!string.IsNullOrEmpty(a.Level) && !string.IsNullOrEmpty(b.Level) &&
                !string.Equals(a.Level, b.Level, StringComparison.OrdinalIgnoreCase))
                return false;

            // Same semantic type_name & family_name (when present on both)
            if (!string.IsNullOrEmpty(a.TypeName) && !string.IsNullOrEmpty(b.TypeName) &&
                !string.Equals(a.TypeName, b.TypeName, StringComparison.OrdinalIgnoreCase))
                return false;
            if (!string.IsNullOrEmpty(a.FamilyName) && !string.IsNullOrEmpty(b.FamilyName) &&
                !string.Equals(a.FamilyName, b.FamilyName, StringComparison.OrdinalIgnoreCase))
                return false;

            // Curve match (supports forward & reversed direction)
            if (a.HasCurve && b.HasCurve)
            {
                double fwd = Math.Max(
                    Dist3(a.C0x, a.C0y, a.C0z, b.C0x, b.C0y, b.C0z),
                    Dist3(a.C1x, a.C1y, a.C1z, b.C1x, b.C1y, b.C1z));
                double rev = Math.Max(
                    Dist3(a.C0x, a.C0y, a.C0z, b.C1x, b.C1y, b.C1z),
                    Dist3(a.C1x, a.C1y, a.C1z, b.C0x, b.C0y, b.C0z));
                double endDist = Math.Min(fwd, rev);
                if (a.HasCurveMid && b.HasCurveMid)
                    endDist = Math.Max(endDist, Dist3(a.CMx, a.CMy, a.CMz, b.CMx, b.CMy, b.CMz));
                if (endDist <= tolMm)
                {
                    distanceMm = endDist;
                    return true;
                }
                return false;
            }

            // Boundary / profile / points match (bbox + centroid)
            if (a.HasBbox && b.HasBbox)
            {
                double dxMin = Math.Abs(a.MinX - b.MinX);
                double dyMin = Math.Abs(a.MinY - b.MinY);
                double dxMax = Math.Abs(a.MaxX - b.MaxX);
                double dyMax = Math.Abs(a.MaxY - b.MaxY);
                double cDist = Math.Sqrt(Math.Pow(a.Cx - b.Cx, 2) + Math.Pow(a.Cy - b.Cy, 2));
                double maxDelta = Math.Max(Math.Max(dxMin, dyMin), Math.Max(Math.Max(dxMax, dyMax), cDist));
                if (a.HasBboxZ && b.HasBboxZ)
                {
                    maxDelta = Math.Max(maxDelta, Math.Max(Math.Abs(a.MinZ - b.MinZ), Math.Abs(a.MaxZ - b.MaxZ)));
                }
                if (maxDelta <= tolMm)
                {
                    distanceMm = maxDelta;
                    return true;
                }
                return false;
            }

            // Point match (3D when both have Z, else 2D)
            if (a.HasPoint && b.HasPoint)
            {
                double d = (a.HasPointZ && b.HasPointZ)
                    ? Dist3(a.Px, a.Py, a.Pz, b.Px, b.Py, b.Pz)
                    : Math.Sqrt(Math.Pow(a.Px - b.Px, 2) + Math.Pow(a.Py - b.Py, 2));
                if (d <= tolMm)
                {
                    distanceMm = d;
                    return true;
                }
                return false;
            }

            return false;
        }

        // ------------------------------------------------------------------
        // Value Comparison, Geometry Parsing & Deep Cloning Helpers
        // ------------------------------------------------------------------

        private static bool ValuesEqual(
            object a,
            object b,
            double scaleA,
            double scaleB,
            double geomTolMm,
            bool isLength,
            bool isAngleDeg)
        {
            if (ReferenceEquals(a, b)) return true;
            if (a == null || b == null) return false;

            if (a is bool ba && b is bool bb)
                return ba == bb;

            // Compare strings directly without numeric coercion (e.g. "1.01" != "1.02", "01" != "1").
            if (a is string sa && b is string sb)
                return string.Equals(sa.Trim(), sb.Trim(), StringComparison.Ordinal);

            if (TryReadStrictNumericObject(a, out double da) && TryReadStrictNumericObject(b, out double db))
            {
                if (isAngleDeg)
                {
                    double diff = Math.Abs(((da - db) % 360.0 + 540.0) % 360.0 - 180.0);
                    return diff <= DefaultAngleDiffTolDeg;
                }
                double tol = isLength ? geomTolMm : DefaultScalarDiffTol;
                return Math.Abs(da * scaleA - db * scaleB) <= tol;
            }

            if (a is IList<object> la && b is IList<object> lb)
            {
                if (la.Count != lb.Count)
                    return false;
                for (int i = 0; i < la.Count; i++)
                {
                    if (!ValuesEqual(la[i], lb[i], scaleA, scaleB, geomTolMm, isLength, isAngleDeg: false))
                        return false;
                }
                return true;
            }

            if (a is Dictionary<string, object> dictA && b is Dictionary<string, object> dictB)
            {
                if (dictA.Count != dictB.Count)
                    return false;
                foreach (var kv in dictA)
                {
                    if (!dictB.TryGetValue(kv.Key, out var bv))
                        return false;
                    bool subAngle = AngleDegFields.Contains(kv.Key);
                    bool subIsLength = ResolveNestedIsLength(kv.Key, isLength);
                    double subScaleA = ResolveNestedUnitScale(kv.Key, scaleA, subIsLength);
                    double subScaleB = ResolveNestedUnitScale(kv.Key, scaleB, subIsLength);
                    if (!ValuesEqual(kv.Value, bv, subScaleA, subScaleB, geomTolMm, subIsLength, subAngle))
                        return false;
                }
                return true;
            }

            return string.Equals(
                Convert.ToString(a, CultureInfo.InvariantCulture),
                Convert.ToString(b, CultureInfo.InvariantCulture),
                StringComparison.Ordinal);
        }

        private static bool IsLengthField(string fieldName)
        {
            return DocUnitScalarFields.Contains(fieldName) ||
                   MillimeterScalarFields.Contains(fieldName) ||
                   DocUnitGeometryFields.Contains(fieldName);
        }

        private static bool ResolveNestedIsLength(string key, bool inheritedIsLength)
        {
            if (IsLengthField(key))
                return true;
            if (key == "type" || key == "column" || key == "row" || key == "side" ||
                key == "defines_slope" || key == "slope" || key == "slope_deg" ||
                key == "rotation_deg" || key == "facing" || key == "hand" ||
                key == "normal" || key == "direction" || key == "unit")
                return false;
            return inheritedIsLength;
        }

        private static double ResolveFieldUnitScale(string fieldName, double docUnitsToMm)
        {
            if (MillimeterScalarFields.Contains(fieldName))
                return 1.0;
            if (DocUnitScalarFields.Contains(fieldName) || DocUnitGeometryFields.Contains(fieldName))
                return docUnitsToMm;
            return 1.0;
        }

        private static double ResolveNestedUnitScale(string key, double inheritedScale, bool subIsLength)
        {
            if (!subIsLength || MillimeterScalarFields.Contains(key))
                return 1.0;
            if (DocUnitScalarFields.Contains(key) || DocUnitGeometryFields.Contains(key))
                return inheritedScale;
            return inheritedScale;
        }

        private static bool TryReadStrictNumericObject(object raw, out double value)
        {
            value = 0.0;
            if (raw == null || raw is bool || raw is string)
                return false;
            if (raw is double d)
            {
                if (double.IsNaN(d) || double.IsInfinity(d)) return false;
                value = d;
                return true;
            }
            if (raw is float f)
            {
                if (float.IsNaN(f) || float.IsInfinity(f)) return false;
                value = f;
                return true;
            }
            if (raw is int i) { value = i; return true; }
            if (raw is long l) { value = l; return true; }
            if (raw is decimal dec) { value = (double)dec; return true; }
            return false;
        }

        /// <summary>
        /// Pure-managed guard deciding whether a baseline-matched tracked Revit element (previously stored
        /// under a different <c>sync_key</c>) may be re-keyed and updated in place rather than duplicated.
        /// </summary>
        internal static bool CanRekeyBaselineTrackedElement(
            bool hasDirectSyncKeyMatch,
            bool matchedRecordAlive,
            bool categoryCompatible,
            string candidateUniqueId,
            ISet<string> claimedUidsThisRun)
        {
            if (hasDirectSyncKeyMatch || !matchedRecordAlive || !categoryCompatible)
                return false;
            if (!string.IsNullOrEmpty(candidateUniqueId) &&
                claimedUidsThisRun != null &&
                claimedUidsThisRun.Contains(candidateUniqueId))
            {
                return false;
            }
            return true;
        }

        private static bool IsDefaultEquivalentValue(string fieldName, object val)
        {
            if ((fieldName == "base_offset" || fieldName == "top_offset" || fieldName == "offset" || fieldName == "rotation_deg") &&
                TryReadFiniteDoubleObject(val, out double d) && Math.Abs(d) <= 1e-6)
            {
                return true;
            }
            if ((fieldName == "flipped" || fieldName == "structural") && val is bool b && !b)
                return true;
            return false;
        }

        private static Dictionary<string, object> CollectAnnotationWriteParameters(Dictionary<string, object> el)
        {
            var merged = new Dictionary<string, object>(StringComparer.Ordinal);
            if (el == null || !el.TryGetValue("annotations", out var aObj) || !(aObj is IList<object> annList))
                return merged;
            foreach (var item in annList)
            {
                if (item is Dictionary<string, object> ann &&
                    ann.TryGetValue("write_parameters", out var wpObj) &&
                    wpObj is Dictionary<string, object> wpMap)
                {
                    foreach (var kv in wpMap)
                        merged[kv.Key] = kv.Value;
                }
            }
            return merged;
        }

        private static bool TryExtractCurveEndpointsMm(
            Dictionary<string, object> curve,
            double unitsToMm,
            out double x0, out double y0, out double z0,
            out double x1, out double y1, out double z1,
            out bool hasMid, out double xm, out double ym, out double zm)
        {
            x0 = y0 = z0 = x1 = y1 = z1 = xm = ym = zm = 0.0;
            hasMid = false;
            if (curve == null) return false;

            if (curve.TryGetValue("start", out var sRaw) && curve.TryGetValue("end", out var eRaw) &&
                TryReadPointMm(sRaw, unitsToMm, out x0, out y0, out z0, out _) &&
                TryReadPointMm(eRaw, unitsToMm, out x1, out y1, out z1, out _))
            {
                if (curve.TryGetValue("mid", out var mRaw) && TryReadPointMm(mRaw, unitsToMm, out xm, out ym, out zm, out _))
                    hasMid = true;
                else if (curve.TryGetValue("center", out var cRaw) && TryReadPointMm(cRaw, unitsToMm, out xm, out ym, out zm, out _))
                    hasMid = true;
                return true;
            }

            if (curve.TryGetValue("points", out var ptsRaw) && ptsRaw is IList<object> ptsList && ptsList.Count >= 2 &&
                TryReadPointMm(ptsList[0], unitsToMm, out x0, out y0, out z0, out _) &&
                TryReadPointMm(ptsList[ptsList.Count - 1], unitsToMm, out x1, out y1, out z1, out _))
            {
                return true;
            }

            return false;
        }

        private static void CollectPointsMm(
            object raw,
            double unitsToMm,
            List<(double X, double Y, double Z, bool HasZ)> pts)
        {
            if (raw == null) return;
            if (TryReadPointMm(raw, unitsToMm, out double px, out double py, out double pz, out bool hasZ))
            {
                pts.Add((px, py, pz, hasZ));
                return;
            }
            if (raw is Dictionary<string, object> dict)
            {
                if (dict.TryGetValue("start", out var s)) CollectPointsMm(s, unitsToMm, pts);
                if (dict.TryGetValue("mid", out var m)) CollectPointsMm(m, unitsToMm, pts);
                if (dict.TryGetValue("end", out var e)) CollectPointsMm(e, unitsToMm, pts);
                if (dict.TryGetValue("points", out var p)) CollectPointsMm(p, unitsToMm, pts);
                return;
            }
            if (raw is IList<object> list)
            {
                foreach (var item in list)
                    CollectPointsMm(item, unitsToMm, pts);
            }
        }

        private static bool TryReadPointMm(
            object raw,
            double unitsToMm,
            out double x,
            out double y,
            out double z,
            out bool hasZ)
        {
            x = y = z = 0.0;
            hasZ = false;
            if (raw is IList<object> arr && arr.Count >= 2 &&
                TryReadFiniteDoubleObject(arr[0], out double rx) &&
                TryReadFiniteDoubleObject(arr[1], out double ry))
            {
                x = rx * unitsToMm;
                y = ry * unitsToMm;
                if (arr.Count >= 3 && TryReadFiniteDoubleObject(arr[2], out double rz))
                {
                    z = rz * unitsToMm;
                    hasZ = true;
                }
                return true;
            }
            return false;
        }

        private static double Dist3(double x0, double y0, double z0, double x1, double y1, double z1)
        {
            double dx = x0 - x1;
            double dy = y0 - y1;
            double dz = z0 - z1;
            return Math.Sqrt(dx * dx + dy * dy + dz * dz);
        }

        private static bool TryReadPositiveLong(Dictionary<string, object> dict, string key, out long value)
        {
            value = 0;
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw == null || raw is bool)
                return false;
            try
            {
                if (raw is long l && l > 0) { value = l; return true; }
                if (raw is int i && i > 0) { value = i; return true; }
                if (raw is double d && !double.IsNaN(d) && !double.IsInfinity(d) && d > 0 && Math.Abs(d - Math.Truncate(d)) < 1e-9)
                {
                    value = (long)Math.Truncate(d);
                    return value > 0;
                }
                if (long.TryParse(Convert.ToString(raw, CultureInfo.InvariantCulture)?.Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out long parsed) && parsed > 0)
                {
                    value = parsed;
                    return true;
                }
            }
            catch { }
            return false;
        }

        private static bool TryReadFiniteDouble(Dictionary<string, object> dict, string key, out double value)
        {
            value = 0.0;
            if (dict == null || !dict.TryGetValue(key, out var raw))
                return false;
            return TryReadFiniteDoubleObject(raw, out value);
        }

        private static bool TryReadFiniteDoubleObject(object raw, out double value)
        {
            value = 0.0;
            if (raw == null || raw is bool)
                return false;
            if (raw is double d)
            {
                if (double.IsNaN(d) || double.IsInfinity(d)) return false;
                value = d;
                return true;
            }
            if (raw is float f)
            {
                if (float.IsNaN(f) || float.IsInfinity(f)) return false;
                value = f;
                return true;
            }
            if (raw is int i) { value = i; return true; }
            if (raw is long l) { value = l; return true; }
            if (raw is decimal dec) { value = (double)dec; return true; }
            if (raw is string s &&
                double.TryParse(s.Trim(), NumberStyles.Float, CultureInfo.InvariantCulture, out double parsed) &&
                !double.IsNaN(parsed) && !double.IsInfinity(parsed))
            {
                value = parsed;
                return true;
            }
            return false;
        }

        private static void AddIndex<TKey>(Dictionary<TKey, List<int>> map, TKey key, int index)
        {
            if (!map.TryGetValue(key, out var list))
            {
                list = new List<int>();
                map[key] = list;
            }
            list.Add(index);
        }

        private static int PickUnclaimed(List<int> candidates, bool[] claimed)
        {
            if (candidates == null) return -1;
            foreach (int idx in candidates)
            {
                if (idx >= 0 && idx < claimed.Length && !claimed[idx])
                    return idx;
            }
            return -1;
        }

        private static void AddUnique(List<string> list, string value)
        {
            if (!string.IsNullOrEmpty(value) && !list.Contains(value, StringComparer.Ordinal))
                list.Add(value);
        }

        private static Dictionary<string, object> DeepCloneDict(Dictionary<string, object> src)
        {
            if (src == null) return null;
            var clone = new Dictionary<string, object>(src.Count, StringComparer.Ordinal);
            foreach (var kv in src)
                clone[kv.Key] = DeepCloneValue(kv.Value);
            return clone;
        }

        private static object DeepCloneValue(object val)
        {
            if (val is Dictionary<string, object> dict)
                return DeepCloneDict(dict);
            if (val is IList<object> list)
            {
                var copy = new List<object>(list.Count);
                foreach (var item in list)
                    copy.Add(DeepCloneValue(item));
                return copy;
            }
            return val;
        }
    }
}
