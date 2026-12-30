using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Terraform-style plan / apply / pull engine backed by ExtensibleStorage Element Tracking.
    /// Supports Scene/BIM IR v0.1 and v0.2 (native MEP primitives and topological connectors).
    /// </summary>
    internal static partial class SyncEngine
    {
        private static readonly HashSet<string> SupportedSchemaVersions = new HashSet<string>(StringComparer.Ordinal)
        {
            "0.1",
            "0.2",
            "0.3",
            "0.4"
        };

        private static readonly HashSet<string> MepKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "pipe",
            "duct",
            "cable_tray",
            "conduit",
            "mep_equipment"
        };

        private static readonly Dictionary<string, int> KindOrder = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase)
        {
            ["level"] = 10,
            ["grid"] = 20,
            ["toposolid"] = 25,
            ["property_line"] = 26,
            ["wall"] = 30,
            ["floor"] = 35,
            ["roof"] = 35,
            ["ceiling"] = 35,
            ["column"] = 40,
            ["beam"] = 45,
            ["stair"] = 48,
            ["ramp"] = 48,
            ["direct_shape"] = 50,
            ["component_family"] = 52,
            ["railing"] = 55,
            ["opening"] = 60,
            ["family_instance"] = 70,
            ["pipe"] = 72,
            ["duct"] = 72,
            ["cable_tray"] = 72,
            ["conduit"] = 72,
            ["mep_equipment"] = 74,
            ["room_separator"] = 78,
            ["room"] = 80,
            ["area"] = 80
        };

        internal static int GetKindOrder(string kind)
        {
            if (string.IsNullOrWhiteSpace(kind)) return 90;
            return KindOrder.TryGetValue(kind.Trim(), out var o) ? o : 90;
        }

        internal static bool IsSupportedSchemaVersion(string version)
        {
            if (string.IsNullOrWhiteSpace(version)) return false;
            return SupportedSchemaVersions.Contains(version.Trim());
        }

        internal static bool IsMepKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && MepKinds.Contains(kind.Trim());
        }

        /// <summary>
        /// Stage 3 (ARC-68): Extracts an optional Revit UniqueId adoption hint from an IR element
        /// (`revit_unique_id` or `revit.unique_id`) carried across a lossless BIMCraft round-trip.
        /// </summary>
        internal static string ExtractAdoptionUniqueId(Dictionary<string, object> el)
        {
            if (el == null) return null;
            string direct = JsonCodec.GetString(el, "revit_unique_id")?.Trim();
            if (!string.IsNullOrEmpty(direct))
                return direct;
            var revitObj = JsonCodec.GetObject(el, "revit");
            string nested = JsonCodec.GetString(revitObj, "unique_id")?.Trim();
            return string.IsNullOrEmpty(nested) ? null : nested;
        }

        /// <summary>
        /// Pure-managed guard deciding whether an untracked IR element may safely adopt an existing
        /// Revit element by UniqueId (preventing duplicates after Revit -> BIMCraft -> Revit round-trip).
        /// </summary>
        internal static bool CanAdoptElementByUniqueId(
            bool hasTrackedMatch,
            string candidateUniqueId,
            bool uniqueIdExistsInDoc,
            bool alreadyTrackedUnderDifferentKey,
            bool categoryMatches)
        {
            if (hasTrackedMatch) return false;
            if (string.IsNullOrWhiteSpace(candidateUniqueId)) return false;
            if (!uniqueIdExistsInDoc) return false;
            if (alreadyTrackedUnderDifferentKey) return false;
            return categoryMatches;
        }

        internal static bool IsRoomSeparatorCompatible(bool isModelCurve, bool isRoomSeparationLinesCategory)
        {
            return isModelCurve && isRoomSeparationLinesCategory;
        }

        private static bool IsRevitElementCompatibleWithIrKind(Element candidate, string irKind)
        {
            if (candidate == null || string.IsNullOrWhiteSpace(irKind)) return false;
            switch (irKind.Trim().ToLowerInvariant())
            {
                case "level": return candidate is Level;
                case "grid": return candidate is Grid;
                case "wall": return candidate is Wall;
                case "floor": return candidate is Floor;
                case "roof": return candidate is RoofBase;
                case "ceiling": return candidate is Ceiling;
                case "toposolid": return candidate is Toposolid;
                case "pipe": return candidate is Pipe;
                case "duct": return candidate is Duct;
                case "cable_tray": return candidate is CableTray;
                case "conduit": return candidate is Conduit;
                case "room_separator":
                    return IsRoomSeparatorCompatible(
                        candidate is ModelCurve,
                        candidate.Category != null && candidate.Category.Id.Value == (long)BuiltInCategory.OST_RoomSeparationLines);
                case "room": return candidate is Room;
                case "area": return candidate is Area;
                case "direct_shape": return candidate is DirectShape;
                case "property_line": return BimBuilder.IsPropertyLine(candidate);
                case "opening": return candidate is Opening;
                case "stair": return candidate is Stairs || candidate is DirectShape;
                case "ramp":
                    return candidate is Floor
                        || candidate is DirectShape
                        || (candidate.Category != null && candidate.Category.Id.Value == (long)BuiltInCategory.OST_Ramps);
                case "railing": return candidate is Railing;
                case "column":
                case "beam":
                case "family_instance":
                case "component_family":
                case "mep_equipment":
                    return candidate is FamilyInstance;
                default:
                    return false;
            }
        }

        private static TrackRecord TryAdoptByUniqueId(
            Document doc,
            Dictionary<string, object> el,
            string syncKey,
            string kind,
            Dictionary<string, TrackRecord> tracked,
            HashSet<string> trackedUniqueIds)
        {
            string uid = ExtractAdoptionUniqueId(el);
            if (string.IsNullOrWhiteSpace(uid))
                return null;

            Element candidate = null;
            try { candidate = doc.GetElement(uid); } catch { }
            bool exists = candidate != null && IsElementAlive(doc, candidate);
            bool alreadyClaimed = exists && trackedUniqueIds.Contains(candidate.UniqueId);
            bool catOk = exists && IsRevitElementCompatibleWithIrKind(candidate, kind);

            if (!CanAdoptElementByUniqueId(false, uid, exists, alreadyClaimed, catOk))
                return null;

            bool hadPriorTrack = ElementTracker.TryRead(candidate) != null;
            string existingOwner = ElementTracker.TryReadOriginOwner(candidate);
            string originOwner = hadPriorTrack
                ? existingOwner
                : ElementTracker.ResolveEffectiveOriginOwner(existingOwner, ElementTracker.OriginOwnerAdoptedNative);

            return new TrackRecord
            {
                SyncKey = syncKey,
                SourceId = string.Empty,
                ContentHash = string.Empty,
                OriginOwner = originOwner,
                ElementId = candidate.Id.Value,
                UniqueId = candidate.UniqueId,
                Element = candidate
            };
        }

        /// <summary>
        /// Pre-scans the full IR element list against the unmutated document before <see cref="Apply"/> starts
        /// mutating hosts so any <c>adopted_native</c> element (already tracked or about to be adopted by UniqueId)
        /// retains its <c>adopted_native</c> ownership even if its host is recreated first and cascade-deletes it,
        /// including across batched apply parts via <see cref="ApplyBatch.PreservedAdoptedNativeKeys"/>.
        /// </summary>
        private static void PrescanAdoptedNativeKeys(
            Document doc,
            IList<Dictionary<string, object>> elements,
            Dictionary<string, TrackRecord> tracked,
            HashSet<string> trackedUniqueIds,
            ApplyBatch batch)
        {
            if (doc == null || elements == null || batch == null)
                return;

            var prescanClaimedUids = new HashSet<string>(trackedUniqueIds, StringComparer.Ordinal);
            foreach (var el in elements)
            {
                string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                if (string.IsNullOrEmpty(syncKey))
                    continue;

                if (tracked != null && tracked.TryGetValue(syncKey, out var tr))
                {
                    if (ElementTracker.IsAdoptedNativeOwner(tr?.OriginOwner))
                        batch.PreserveAdoptedNativeKey(syncKey);
                    continue;
                }

                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                var adoptedRec = TryAdoptByUniqueId(doc, el, syncKey, kind, tracked, prescanClaimedUids);
                if (adoptedRec != null)
                {
                    prescanClaimedUids.Add(adoptedRec.UniqueId);
                    if (ElementTracker.IsAdoptedNativeOwner(adoptedRec.OriginOwner))
                        batch.PreserveAdoptedNativeKey(syncKey);
                }
            }
        }

        /// <summary>
        /// Pure-managed resolver combining live, cascade-invalidated, batch-prescanned, and target-stored
        /// ownership markers so <c>adopted_native</c> always survives host recreation and batched resume.
        /// </summary>
        internal static string ResolvePriorOriginOwnerForElement(
            string liveElementOwner,
            string invalidatedTrackedOwner,
            bool preservedInBatchAsAdoptedNative,
            string targetElementStoredOwner = null)
        {
            if (ElementTracker.IsAdoptedNativeOwner(liveElementOwner))
                return ElementTracker.OriginOwnerAdoptedNative;
            if (ElementTracker.IsAdoptedNativeOwner(invalidatedTrackedOwner))
                return ElementTracker.OriginOwnerAdoptedNative;
            if (preservedInBatchAsAdoptedNative)
                return ElementTracker.OriginOwnerAdoptedNative;
            if (ElementTracker.IsAdoptedNativeOwner(targetElementStoredOwner))
                return ElementTracker.OriginOwnerAdoptedNative;
            if (!string.IsNullOrWhiteSpace(liveElementOwner))
                return liveElementOwner.Trim();
            if (!string.IsNullOrWhiteSpace(invalidatedTrackedOwner))
                return invalidatedTrackedOwner.Trim();
            return string.IsNullOrWhiteSpace(targetElementStoredOwner) ? null : targetElementStoredOwner.Trim();
        }

        internal static void ValidateSchemaVersion(Dictionary<string, object> ir)
        {
            var ver = JsonCodec.GetString(ir, "schema_version")?.Trim();
            if (!string.IsNullOrWhiteSpace(ver) && !IsSupportedSchemaVersion(ver))
            {
                throw new BimmuxException(
                    "INVALID_SCHEMA_VERSION",
                    $"Unsupported schema_version '{ver}'; supported versions are '0.1', '0.2', '0.3', and '0.4'.",
                    hint: "Set top-level \"schema_version\": \"0.1\", \"0.2\", \"0.3\", or \"0.4\".",
                    retryable: false,
                    field: "schema_version",
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["got"] = ver,
                        ["supported"] = new List<object> { "0.1", "0.2", "0.3", "0.4" }
                    });
            }

            bool hasDrawings = ir != null && ir.TryGetValue("drawings", out var drwVal) && drwVal != null;
            bool hasAnnotationTypes = ir != null && ir.TryGetValue("annotation_types", out var atVal) && atVal != null;
            if ((hasDrawings || hasAnnotationTypes) && !string.Equals(ver, "0.4", StringComparison.Ordinal))
            {
                throw new BimmuxException(
                    "DRAWING_REQUIRES_V04",
                    $"Top-level 'drawings' and 'annotation_types' require schema_version '0.4' (got '{ver ?? string.Empty}').",
                    hint: "Set top-level \"schema_version\": \"0.4\" when sending drawings or annotation_types.",
                    retryable: false,
                    field: "schema_version",
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["got"] = ver ?? string.Empty,
                        ["required"] = "0.4"
                    });
            }
        }

        private static List<Dictionary<string, object>> ExtractElements(Dictionary<string, object> ir)
        {
            var list = new List<Dictionary<string, object>>();
            if (ir != null && ir.TryGetValue("elements", out var elObj) && elObj is IList<object> rawList)
            {
                foreach (var item in rawList)
                {
                    if (item is Dictionary<string, object> dict)
                        list.Add(dict);
                }
            }
            return list;
        }

        private static bool IsElementAlive(Document doc, Element elem)
        {
            if (elem == null || !elem.IsValidObject)
                return false;
            try
            {
                return doc != null && doc.GetElement(elem.Id) != null;
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Action <c>plan</c> reports for a tracked element, decided the same way as in <c>apply</c>, so
        /// <c>plan --no-annotations</c> shows no drift right after <c>apply --no-annotations</c>.
        /// </summary>
        internal static string PlanActionForTracked(
            string storedHashEncoded,
            Dictionary<string, object> el,
            ElementHashes currentHashes,
            bool applyAnnotations)
        {
            switch (ClassifyTrackedAction(
                hasLiveElement: true,
                storedHashEncoded: storedHashEncoded,
                currentHashes: currentHashes,
                applyAnnotations: applyAnnotations,
                hasWriteParams: ElementTracker.HasWriteParameters(el),
                colorsRequested: false))
            {
                case "noop": return "noop";
                case "updated_params_only": return "update_params";
                default: return "update";
            }
        }

        /// <summary>
        /// Pure-managed decision helper classifying how an IR element should be synced.
        /// Explicitly requires <paramref name="hasLiveElement"/> to be true before returning
        /// "noop" or "updated_params_only", preventing ghost no-ops when a host recreation
        /// cascade-deletes hosted elements earlier in the same apply batch.
        /// </summary>
        internal static string ClassifyTrackedAction(
            bool hasLiveElement,
            string storedHashEncoded,
            ElementHashes currentHashes,
            bool applyAnnotations,
            bool hasWriteParams,
            bool colorsRequested)
        {
            if (!hasLiveElement || string.IsNullOrWhiteSpace(storedHashEncoded) || currentHashes == null)
                return "upsert";

            var stored = ElementTracker.ParseStoredHash(storedHashEncoded);
            if (stored == null)
                return "upsert";

            bool isNoop;
            if (stored.IsV2)
            {
                isNoop = string.Equals(stored.GeometryHash, currentHashes.GeometryHash, StringComparison.OrdinalIgnoreCase)
                    && string.Equals(stored.MetaHash, currentHashes.MetaHash, StringComparison.OrdinalIgnoreCase)
                    && !colorsRequested;
            }
            else
            {
                isNoop = string.Equals(stored.FullHash, currentHashes.FullHash, StringComparison.OrdinalIgnoreCase)
                    && !(applyAnnotations && hasWriteParams)
                    && !colorsRequested;
            }

            if (isNoop)
                return "noop";

            bool isParamsOnly = (stored.IsV2 && string.Equals(stored.GeometryHash, currentHashes.GeometryHash, StringComparison.OrdinalIgnoreCase))
                || (!stored.IsV2 && string.Equals(stored.FullHash, currentHashes.FullHash, StringComparison.OrdinalIgnoreCase));

            return isParamsOnly ? "updated_params_only" : "upsert";
        }

        internal const double BasePointShiftTolMm = 0.5;
        internal const double BasePointAngleTolDeg = 0.01;
        internal const double ConstantLevelShiftTolMm = 1.0;

        /// <summary>
        /// ARC-146: Emits a structured warning when the document's Project Base Point is shifted or rotated
        /// away from the Revit internal origin, naming the input IR's <c>coord_system.origin</c>.
        /// Returns <c>null</c> at zero shift so normal workflows get no extra messages.
        /// </summary>
        internal static Dictionary<string, object> BuildBasePointShiftWarning(
            Dictionary<string, object> basePointInfo,
            string irOrigin)
        {
            if (basePointInfo == null)
                return null;

            double xMm = basePointInfo.TryGetValue("x_mm", out var xv) && xv != null ? Convert.ToDouble(xv) : 0.0;
            double yMm = basePointInfo.TryGetValue("y_mm", out var yv) && yv != null ? Convert.ToDouble(yv) : 0.0;
            double zMm = basePointInfo.TryGetValue("z_mm", out var zv) && zv != null ? Convert.ToDouble(zv) : 0.0;
            double angleDeg = basePointInfo.TryGetValue("angle_deg", out var av) && av != null ? Convert.ToDouble(av) : 0.0;

            bool shifted = Math.Abs(xMm) > BasePointShiftTolMm
                || Math.Abs(yMm) > BasePointShiftTolMm
                || Math.Abs(zMm) > BasePointShiftTolMm
                || Math.Abs(angleDeg) > BasePointAngleTolDeg;
            if (!shifted)
                return null;

            string origin = string.IsNullOrWhiteSpace(irOrigin) ? "project_base" : irOrigin.Trim().ToLowerInvariant();
            string hint = origin == "internal"
                ? "Input IR uses origin='internal' (Revit internal origin), where Z=0 differs from project elevation 0.000. Verify level heights or export with --origin project_base."
                : (origin == "project_base"
                    ? "Input IR uses origin='project_base'; coordinates are offset by the Project Base Point shift relative to Revit internal origin."
                    : $"Input IR uses origin='{origin}'; verify coordinates against the document Project Base Point.");

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "coord_system",
                ["severity"] = "warning",
                ["code"] = "PROJECT_BASE_POINT_SHIFTED",
                ["origin"] = origin,
                ["project_base_point"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["x_mm"] = Math.Round(xMm, 2),
                    ["y_mm"] = Math.Round(yMm, 2),
                    ["z_mm"] = Math.Round(zMm, 2),
                    ["angle_deg"] = Math.Round(angleDeg, 4)
                },
                ["message"] = $"Project Base Point is shifted (X={xMm:F1} mm, Y={yMm:F1} mm, Z={zMm:F1} mm, rotation={angleDeg:F2} deg); input IR uses origin='{origin}'.",
                ["hint"] = hint
            };
        }

        /// <summary>
        /// ARC-146: Detects when IR level elevations differ from same-named Revit levels by a constant non-zero shift
        /// (typical sign of an internal vs project_base origin mismatch). Returns <c>null</c> when shift is zero
        /// or deltas are not constant.
        /// </summary>
        internal static Dictionary<string, object> DetectConstantLevelElevationShiftWarning(
            IReadOnlyList<(string Name, double TargetInternalZMm)> irLevels,
            IReadOnlyDictionary<string, double> revitLevelsInternalZMm,
            string irOrigin,
            double pbpZMm = 0.0)
        {
            if (irLevels == null || irLevels.Count == 0 || revitLevelsInternalZMm == null || revitLevelsInternalZMm.Count == 0)
                return null;

            var matched = new List<(string Name, double DeltaMm)>();
            var seenNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var (name, targetZMm) in irLevels)
            {
                if (string.IsNullOrWhiteSpace(name) || !seenNames.Add(name))
                    continue;
                if (revitLevelsInternalZMm.TryGetValue(name, out double revitZMm))
                {
                    matched.Add((name, targetZMm - revitZMm));
                }
            }

            if (matched.Count == 0)
                return null;

            double minD = matched.Min(m => m.DeltaMm);
            double maxD = matched.Max(m => m.DeltaMm);
            double avgD = matched.Average(m => m.DeltaMm);

            if (Math.Abs(avgD) <= ConstantLevelShiftTolMm)
                return null;

            if (matched.Count == 1)
            {
                // For a single matching level, warn only if its shift matches a non-zero Project Base Point Z shift.
                if (Math.Abs(pbpZMm) <= BasePointShiftTolMm ||
                    Math.Abs(Math.Abs(avgD) - Math.Abs(pbpZMm)) > ConstantLevelShiftTolMm)
                {
                    return null;
                }
            }
            else if ((maxD - minD) > ConstantLevelShiftTolMm)
            {
                return null;
            }

            string origin = string.IsNullOrWhiteSpace(irOrigin) ? "project_base" : irOrigin.Trim().ToLowerInvariant();
            double shiftRounded = Math.Round(avgD, 1);
            var levelNames = matched.Select(m => m.Name).ToList();

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "coord_system",
                ["severity"] = "warning",
                ["code"] = "LEVEL_ELEVATION_CONSTANT_SHIFT",
                ["origin"] = origin,
                ["shift_mm"] = shiftRounded,
                ["matched_levels"] = levelNames.Cast<object>().ToList(),
                ["message"] = $"IR levels (origin='{origin}') differ from same-named Revit levels by a constant {shiftRounded:+0.0;-0.0;0.0} mm across {levelNames.Count} level(s) ({string.Join(", ", levelNames)}).",
                ["hint"] = "Verify coord_system.origin (internal vs project_base) and Project Base Point Z before running apply."
            };
        }

        internal static bool MatchesSyncKeyGlob(string value, string pattern)
        {
            if (string.IsNullOrEmpty(pattern))
                return false;
            value ??= string.Empty;
            string v = value.ToLowerInvariant();
            string p = pattern.Trim().ToLowerInvariant();
            int vi = 0, pi = 0, starIdx = -1, matchIdx = 0;
            while (vi < v.Length)
            {
                if (pi < p.Length && (p[pi] == '?' || p[pi] == v[vi]))
                {
                    vi++;
                    pi++;
                }
                else if (pi < p.Length && p[pi] == '*')
                {
                    starIdx = pi;
                    matchIdx = vi;
                    pi++;
                }
                else if (starIdx != -1)
                {
                    pi = starIdx + 1;
                    matchIdx++;
                    vi = matchIdx;
                }
                else
                {
                    return false;
                }
            }
            while (pi < p.Length && p[pi] == '*')
                pi++;
            return pi == p.Length;
        }

        internal static bool MatchesAnySyncKeyGlob(string value, IList<string> patterns)
        {
            if (patterns == null || patterns.Count == 0)
                return true;
            foreach (var pat in patterns)
            {
                if (MatchesSyncKeyGlob(value, pat))
                    return true;
            }
            return false;
        }

        private static void ValidateOnlyPatternsAgainstTracked(
            IList<string> unmatchedIrOnlyPatterns,
            Dictionary<string, TrackRecord> tracked,
            string sourceId)
        {
            if (unmatchedIrOnlyPatterns == null || unmatchedIrOnlyPatterns.Count == 0)
                return;
            string drawingsSourceId = ElementTracker.GetDrawingsSourceId(sourceId);
            var stillUnmatched = new List<string>();
            foreach (var pat in unmatchedIrOnlyPatterns)
            {
                bool matchedTracked = !string.IsNullOrEmpty(sourceId) && tracked.Any(kv =>
                    (string.Equals(kv.Value.SourceId, sourceId, StringComparison.Ordinal) ||
                     string.Equals(kv.Value.SourceId, drawingsSourceId, StringComparison.Ordinal)) &&
                    !kv.Key.StartsWith(BimBuilder.FamilyTrackKeyPrefix, StringComparison.Ordinal) &&
                    MatchesSyncKeyGlob(ViewCoordProjector.GetBaseSyncKey(kv.Key), pat));
                if (!matchedTracked)
                    stillUnmatched.Add(pat);
            }
            if (stillUnmatched.Count > 0)
            {
                throw new BimmuxException(
                    "ONLY_NO_MATCHES",
                    $"--only pattern(s) matched no elements in the IR or tracked in Revit: {string.Join(", ", stillUnmatched)}.",
                    hint: "Check sync_key spelling or wildcard mask (e.g. --only \"wall/*\").",
                    retryable: false,
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["unmatched_patterns"] = stillUnmatched.Cast<object>().ToList()
                    });
            }
        }

        /// <summary>
        /// Prune removes elements that left the IR. Loaded families carry a track record too, but deleting a family takes
        /// every instance with it, including those just applied and those the user placed by hand, so families always stay.
        /// Pre-existing native Revit elements adopted into bimmux (<c>origin_owner == "adopted_native"</c>) are never pruned.
        /// Defense-in-depth (ARC-214): any View, Viewport, or ViewSpecific element is ALWAYS skipped by 3D element pruning,
        /// regardless of <paramref name="trackedSourceId"/>.
        /// </summary>
        internal static bool IsPrunable(
            string trackedKey,
            string trackedSourceId,
            string sourceId,
            ICollection<string> seenKeys,
            IList<string> onlyPatterns = null,
            long trackedElementId = -1,
            ICollection<long> protectedElementIds = null,
            string trackedOriginOwner = null,
            bool isViewOrViewSpecific = false)
        {
            if (isViewOrViewSpecific)
                return false;
            if (ElementTracker.IsAdoptedNativeOwner(trackedOriginOwner))
                return false;
            if (!string.Equals(trackedSourceId, sourceId, StringComparison.Ordinal))
                return false;
            if (seenKeys.Contains(trackedKey))
                return false;
            if (protectedElementIds != null && trackedElementId > 0 && protectedElementIds.Contains(trackedElementId))
                return false;
            if (trackedKey.StartsWith(BimBuilder.FamilyTrackKeyPrefix, StringComparison.Ordinal))
                return false;
            if (onlyPatterns != null && onlyPatterns.Count > 0 && !MatchesAnySyncKeyGlob(trackedKey, onlyPatterns))
                return false;
            return true;
        }

        /// <summary>
        /// Pure-managed prune safety gate for IR v0.4 tracked drawing views and drawing items.
        /// Returns true ONLY when every safety condition holds. When a view would otherwise be pruned
        /// but is adopted or still contains untracked view-specific elements, returns false and sets
        /// <paramref name="keepReasonCode"/> to <c>"DRAWING_VIEW_KEPT"</c>.
        /// </summary>
        internal static bool IsDrawingPrunable(
            bool prune,
            bool drawingsPresent,
            bool drawingsComplete,
            string sourceId,
            string trackedSourceId,
            string trackedKey,
            ICollection<string> allPresentBaseKeys,
            IList<string> onlyPatterns,
            bool batchComplete,
            int drawingFailedCount,
            bool isView,
            bool isAdoptedView,
            bool hasUntrackedViewSpecificElements,
            out string keepReasonCode)
        {
            keepReasonCode = null;

            if (!prune)
                return false;
            if (!drawingsPresent || !drawingsComplete)
                return false;
            if (string.IsNullOrWhiteSpace(sourceId))
                return false;

            string expectedDrawingSource = ElementTracker.GetDrawingsSourceId(sourceId);
            if (!string.Equals(trackedSourceId, expectedDrawingSource, StringComparison.Ordinal))
                return false;

            if (!batchComplete || drawingFailedCount > 0)
                return false;

            string baseKey = ViewCoordProjector.GetBaseSyncKey(trackedKey);
            if (string.IsNullOrEmpty(baseKey))
                return false;
            if (allPresentBaseKeys != null && allPresentBaseKeys.Contains(baseKey))
                return false;

            if (onlyPatterns != null && onlyPatterns.Count > 0 && !MatchesAnySyncKeyGlob(baseKey, onlyPatterns))
                return false;

            if (isView && (isAdoptedView || hasUntrackedViewSpecificElements))
            {
                keepReasonCode = "DRAWING_VIEW_KEPT";
                return false;
            }

            return true;
        }

        /// <summary>
        /// Returns true when an element would have been pruned except that its <c>origin_owner</c> is
        /// <see cref="ElementTracker.OriginOwnerAdoptedNative"/>, so callers can emit <c>PRUNE_SKIPPED_ADOPTED_NATIVE</c>.
        /// </summary>
        internal static bool IsPruneSkippedAdoptedNative(
            string trackedKey,
            string trackedSourceId,
            string sourceId,
            ICollection<string> seenKeys,
            IList<string> onlyPatterns = null,
            long trackedElementId = -1,
            ICollection<long> protectedElementIds = null,
            string trackedOriginOwner = null,
            bool isViewOrViewSpecific = false)
        {
            if (isViewOrViewSpecific)
                return false;
            if (!ElementTracker.IsAdoptedNativeOwner(trackedOriginOwner))
                return false;
            return IsPrunable(
                trackedKey,
                trackedSourceId,
                sourceId,
                seenKeys,
                onlyPatterns,
                trackedElementId,
                protectedElementIds,
                trackedOriginOwner: null,
                isViewOrViewSpecific: false);
        }

        internal static Dictionary<string, object> BuildPruneSkippedAdoptedNativeWarning(
            string syncKey,
            long elementId,
            string kind)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "prune",
                ["severity"] = "warning",
                ["code"] = "PRUNE_SKIPPED_ADOPTED_NATIVE",
                ["sync_key"] = syncKey ?? string.Empty,
                ["kind"] = string.IsNullOrWhiteSpace(kind) ? "tracked" : kind,
                ["element_id"] = elementId,
                ["origin_owner"] = ElementTracker.OriginOwnerAdoptedNative,
                ["message"] = $"Skipped pruning '{syncKey}' (element_id={elementId}) because it was originally a native Revit element adopted into bimmux (origin_owner='{ElementTracker.OriginOwnerAdoptedNative}'). Delete it manually in Revit if removal is intended."
            };
        }

        /// <summary>
        /// Pure-managed failure handler for <see cref="Apply"/>. When an earlier <c>TransactionGroup</c> was
        /// already assimilated (for example before <c>StairsEditScope</c>), marks progress as
        /// <c>partially_applied</c> with the real committed count, records a structured warning, and returns an
        /// enriched <see cref="BimmuxException"/> instead of falsely claiming full rollback (<c>committed=0</c>).
        /// Returns <c>null</c> when nothing was assimilated yet so the caller can rethrow directly.
        /// </summary>
        internal static BimmuxException RecordApplyFailure(
            Exception ex,
            ApplyProgressTracker progress,
            BatchCommitTracker commitTracker,
            List<Dictionary<string, object>> warnings)
        {
            if (commitTracker == null || !commitTracker.HasCommittedBeforeCurrentGroup)
            {
                progress?.MarkRolledBack();
                return null;
            }

            int committed = commitTracker.CommittedElementsBeforeCurrentGroup;
            int groups = commitTracker.AssimilatedCount;
            progress?.MarkPartiallyApplied(committed, groups);

            string notice = $"Partial commit: {committed} element(s) across {groups} earlier assimilated TransactionGroup(s) remain permanently committed in Revit; only changes after the last assimilation were rolled back.";

            warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "sync_engine",
                ["severity"] = "warning",
                ["code"] = "PARTIAL_COMMIT_AFTER_EARLY_ASSIMILATION",
                ["phase"] = "partially_applied",
                ["committed_elements"] = committed,
                ["assimilated_groups"] = groups,
                ["rolled_back"] = false,
                ["current_group_rolled_back"] = true,
                ["message"] = notice
            });

            var classified = BimmuxException.Classify(ex);
            var ctx = classified.Context != null
                ? new Dictionary<string, object>(classified.Context, StringComparer.Ordinal)
                : new Dictionary<string, object>(StringComparer.Ordinal);
            ctx["phase"] = "partially_applied";
            ctx["partially_applied"] = true;
            ctx["rolled_back"] = false;
            ctx["current_group_rolled_back"] = true;
            ctx["committed_elements"] = committed;
            ctx["assimilated_groups"] = groups;
            ctx["rollback_notice"] = notice;

            string baseMsg = classified.Message ?? string.Empty;
            string fullMsg = string.IsNullOrWhiteSpace(baseMsg)
                ? notice
                : $"{baseMsg} ({notice})";

            return new BimmuxException(
                classified.ErrorCode,
                fullMsg,
                hint: classified.Hint,
                retryable: classified.Retryable,
                syncKey: classified.SyncKey,
                field: classified.Field,
                context: ctx,
                inner: ex);
        }

        /// <summary>
        /// Orders IR elements by <see cref="KindOrder"/> AND explicit dependency references
        /// (<c>host_sync_key</c>, <c>parent_sync_key</c>, <c>depends_on</c>) using a stable
        /// topological sort. Cycles fall back deterministically to <see cref="KindOrder"/> + input index.
        /// </summary>
        internal static List<Dictionary<string, object>> SortElementsTopologically(List<Dictionary<string, object>> elements)
        {
            if (elements == null || elements.Count <= 1)
                return elements != null ? new List<Dictionary<string, object>>(elements) : new List<Dictionary<string, object>>();

            int n = elements.Count;
            var orders = new int[n];
            var keyToIndex = new Dictionary<string, int>(StringComparer.Ordinal);

            for (int i = 0; i < n; i++)
            {
                var el = elements[i];
                var kind = JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty;
                orders[i] = KindOrder.TryGetValue(kind, out var o) ? o : 90;

                var sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk) && !keyToIndex.ContainsKey(sk))
                    keyToIndex[sk] = i;
            }

            var adj = new List<int>[n];
            var inDegree = new int[n];
            for (int i = 0; i < n; i++)
                adj[i] = new List<int>();

            void AddDep(int nodeIdx, string depKey)
            {
                if (string.IsNullOrWhiteSpace(depKey))
                    return;
                if (keyToIndex.TryGetValue(depKey.Trim(), out int depIdx) && depIdx != nodeIdx)
                {
                    if (!adj[depIdx].Contains(nodeIdx))
                    {
                        adj[depIdx].Add(nodeIdx);
                        inDegree[nodeIdx]++;
                    }
                }
            }

            for (int i = 0; i < n; i++)
            {
                var el = elements[i];
                AddDep(i, JsonCodec.GetString(el, "host_sync_key"));
                AddDep(i, JsonCodec.GetString(el, "parent_sync_key"));
                if (el != null && el.TryGetValue("depends_on", out var depsObj) && depsObj is IList<object> depsList)
                {
                    foreach (var d in depsList)
                        AddDep(i, Convert.ToString(d));
                }
            }

            // Stable priority queue using (KindOrder, originalIndex)
            var ready = new SortedSet<(int Order, int Index)>();
            for (int i = 0; i < n; i++)
            {
                if (inDegree[i] == 0)
                    ready.Add((orders[i], i));
            }

            var result = new List<Dictionary<string, object>>(n);
            var emitted = new bool[n];

            while (ready.Count > 0)
            {
                var next = ready.Min;
                ready.Remove(next);
                int idx = next.Index;
                emitted[idx] = true;
                result.Add(elements[idx]);

                foreach (int dependent in adj[idx])
                {
                    inDegree[dependent]--;
                    if (inDegree[dependent] == 0)
                        ready.Add((orders[dependent], dependent));
                }
            }

            // Append any remaining cyclic nodes deterministically by (KindOrder, Index)
            if (result.Count < n)
            {
                var remaining = Enumerable.Range(0, n)
                    .Where(i => !emitted[i])
                    .OrderBy(i => orders[i])
                    .ThenBy(i => i);
                foreach (int idx in remaining)
                    result.Add(elements[idx]);
            }

            return result;
        }

        internal static Dictionary<string, object> BuildMonitoredElementWarning(
            string syncKey,
            string kind,
            long elementId,
            string elementName,
            IList<long> monitoredLinkIds)
        {
            var w = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "copy_monitor_check",
                ["severity"] = "warning",
                ["code"] = "MONITORED_LINK_ELEMENT",
                ["sync_key"] = syncKey ?? string.Empty,
                ["kind"] = kind ?? string.Empty,
                ["element_id"] = elementId,
                ["message"] = $"{kind} '{elementName}' (id={elementId}) is Copy/Monitored from a linked model (IsMonitoringLinkElement=true); modifying it may trigger Revit Copy/Monitor alerts or transaction rollback."
            };
            if (monitoredLinkIds != null && monitoredLinkIds.Count > 0)
                w["monitored_link_ids"] = monitoredLinkIds.Cast<object>().ToList();
            return w;
        }

        private static void WarnOnMonitoredLevelsAndGrids(
            Document doc,
            List<Dictionary<string, object>> elements,
            Dictionary<string, TrackRecord> tracked,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null || elements == null || warnings == null)
                return;

            Dictionary<string, Level> levelsByName = null;
            Dictionary<string, Grid> gridsByName = null;

            foreach (var el in elements)
            {
                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                if (kind != "level" && kind != "grid")
                    continue;

                string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                string name = JsonCodec.GetString(el, "name");
                Element target = null;

                if (tracked != null && tracked.TryGetValue(syncKey, out var tr) && tr?.Element != null && tr.Element.IsValidObject)
                {
                    target = tr.Element;
                }
                else if (!string.IsNullOrEmpty(name))
                {
                    if (kind == "level")
                    {
                        if (levelsByName == null)
                        {
                            levelsByName = new Dictionary<string, Level>(StringComparer.OrdinalIgnoreCase);
                            foreach (Level l in new FilteredElementCollector(doc).OfClass(typeof(Level)))
                                if (!string.IsNullOrEmpty(l.Name) && !levelsByName.ContainsKey(l.Name))
                                    levelsByName[l.Name] = l;
                        }
                        if (levelsByName.TryGetValue(name, out var lvl))
                            target = lvl;
                    }
                    else
                    {
                        if (gridsByName == null)
                        {
                            gridsByName = new Dictionary<string, Grid>(StringComparer.OrdinalIgnoreCase);
                            foreach (Grid g in new FilteredElementCollector(doc).OfClass(typeof(Grid)))
                                if (!string.IsNullOrEmpty(g.Name) && !gridsByName.ContainsKey(g.Name))
                                    gridsByName[g.Name] = g;
                        }
                        if (gridsByName.TryGetValue(name, out var grd))
                            target = grd;
                    }
                }

                if (target == null)
                    continue;

                try
                {
                    if (target.IsMonitoringLinkElement())
                    {
                        var linkIds = new List<long>();
                        try
                        {
                            foreach (var lid in target.GetMonitoredLinkElementIds())
                                linkIds.Add(lid.Value);
                        }
                        catch { }
                        warnings.Add(BuildMonitoredElementWarning(syncKey, kind, target.Id.Value, target.Name ?? name, linkIds));
                    }
                }
                catch { }
            }
        }
    }

    internal sealed class BisectProbeResult
    {
        public bool RolledBack { get; set; }
        public string ErrorMessage { get; set; } = string.Empty;
        public List<Dictionary<string, object>> Failures { get; set; } = new List<Dictionary<string, object>>();

        public static BisectProbeResult Pass() => new BisectProbeResult { RolledBack = false };

        public static BisectProbeResult Fail(
            string errorMessage = null,
            List<Dictionary<string, object>> failures = null) =>
            new BisectProbeResult
            {
                RolledBack = true,
                ErrorMessage = errorMessage ?? string.Empty,
                Failures = failures ?? new List<Dictionary<string, object>>()
            };
    }

    internal sealed class BisectCandidate
    {
        public string SyncKey { get; set; }
        public string Kind { get; set; }
        public int Index { get; set; }
    }

    internal sealed class BisectCulprit
    {
        public string SyncKey { get; set; }
        public string Kind { get; set; }
        public int Index { get; set; }
        public string ErrorMessage { get; set; }
        public List<Dictionary<string, object>> Failures { get; set; } = new List<Dictionary<string, object>>();

        public Dictionary<string, object> ToDictionary()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = SyncKey ?? string.Empty,
                ["kind"] = Kind ?? string.Empty,
                ["index"] = Index,
                ["error_message"] = ErrorMessage ?? string.Empty,
                ["failures"] = Failures ?? new List<Dictionary<string, object>>()
            };
        }
    }

    internal sealed class BisectReport
    {
        public List<BisectCulprit> Culprits { get; } = new List<BisectCulprit>();
        public int ProbeCount { get; set; }
        public bool InteractionOnly { get; set; }
        public bool TruncatedByProbeLimit { get; set; }

        public List<string> CulpritSyncKeys =>
            Culprits
                .Select(c => c.SyncKey)
                .Where(k => !string.IsNullOrEmpty(k))
                .Distinct(StringComparer.Ordinal)
                .ToList();
    }

    /// <summary>
    /// Pure-managed binary-search bisection planner isolating minimal failing element(s) in a
    /// rolled-back batch in O(k log N) probes (including 2-element cross-half interaction conflicts).
    /// </summary>
    internal static class RollbackBisector
    {
        public const int DefaultMaxProbes = 64;

        public static BisectReport FindCulprits(
            IReadOnlyList<BisectCandidate> candidates,
            Func<IReadOnlyList<BisectCandidate>, BisectProbeResult> probe,
            BisectProbeResult knownBatchFailure = null,
            int maxProbes = DefaultMaxProbes,
            Func<bool> isCancelled = null,
            Func<IReadOnlyList<BisectCandidate>, IReadOnlyList<BisectCandidate>> expandDependencies = null)
        {
            var report = new BisectReport();
            if (candidates == null || candidates.Count == 0 || probe == null)
                return report;

            int budget = Math.Max(1, maxProbes);
            var recordedIndices = new HashSet<int>();
            var candidateByIndex = new Dictionary<int, BisectCandidate>();
            foreach (var c in candidates)
            {
                if (c != null && !candidateByIndex.ContainsKey(c.Index))
                    candidateByIndex[c.Index] = c;
            }

            var probeCache = new Dictionary<string, BisectProbeResult>(StringComparer.Ordinal);
            var searchedExtDepKeys = new HashSet<string>(StringComparer.Ordinal);

            List<BisectCandidate> ExpandSubset(IReadOnlyList<BisectCandidate> subset)
            {
                if (subset == null || subset.Count == 0)
                    return new List<BisectCandidate>();

                var byIdx = new SortedDictionary<int, BisectCandidate>();
                foreach (var c in subset)
                {
                    if (c != null && !byIdx.ContainsKey(c.Index))
                        byIdx[c.Index] = c;
                }

                if (expandDependencies != null)
                {
                    var expanded = expandDependencies(subset);
                    if (expanded != null)
                    {
                        foreach (var dep in expanded)
                        {
                            if (dep != null && !byIdx.ContainsKey(dep.Index))
                                byIdx[dep.Index] = dep;
                        }
                    }
                }

                return byIdx.Values.ToList();
            }

            List<BisectCandidate> GetExternalDependencies(IReadOnlyList<BisectCandidate> subset)
            {
                if (expandDependencies == null || subset == null || subset.Count == 0)
                    return new List<BisectCandidate>();

                var subsetIdxSet = new HashSet<int>(subset.Where(c => c != null).Select(c => c.Index));
                var expanded = ExpandSubset(subset);
                return expanded.Where(c => !subsetIdxSet.Contains(c.Index)).ToList();
            }

            string BuildCanonicalKey(IReadOnlyList<BisectCandidate> list)
            {
                if (list == null || list.Count == 0)
                    return string.Empty;
                return string.Join(",", list.Select(c => c.Index).Distinct().OrderBy(i => i));
            }

            bool DependsOnRecordedCulprit(BisectCandidate candidate)
            {
                if (candidate == null || recordedIndices.Count == 0)
                    return false;
                if (recordedIndices.Contains(candidate.Index))
                    return true;
                if (expandDependencies == null)
                    return false;
                var expanded = ExpandSubset(new[] { candidate });
                return expanded.Any(dep => recordedIndices.Contains(dep.Index));
            }

            List<BisectCandidate> FilterOutDependentsOfRecordedCulprits(IReadOnlyList<BisectCandidate> slice)
            {
                if (slice == null || slice.Count == 0 || recordedIndices.Count == 0)
                    return slice != null ? new List<BisectCandidate>(slice) : new List<BisectCandidate>();
                return slice.Where(c => !DependsOnRecordedCulprit(c)).ToList();
            }

            BisectProbeResult ExecuteProbe(IReadOnlyList<BisectCandidate> subset, out bool budgetReached)
            {
                budgetReached = false;
                if (subset == null || subset.Count == 0)
                    return BisectProbeResult.Pass();

                var expanded = ExpandSubset(subset);
                string cacheKey = BuildCanonicalKey(expanded);
                if (probeCache.TryGetValue(cacheKey, out var cached))
                    return cached;

                if (isCancelled?.Invoke() == true)
                {
                    budgetReached = true;
                    return BisectProbeResult.Pass();
                }
                if (report.ProbeCount >= budget)
                {
                    report.TruncatedByProbeLimit = true;
                    budgetReached = true;
                    return BisectProbeResult.Pass();
                }

                report.ProbeCount++;
                var res = probe(subset) ?? BisectProbeResult.Pass();
                probeCache[cacheKey] = res;
                return res;
            }

            void RecordCulprit(BisectCandidate candidate, BisectProbeResult failure)
            {
                if (candidate == null || !recordedIndices.Add(candidate.Index))
                    return;
                report.Culprits.Add(new BisectCulprit
                {
                    SyncKey = candidate.SyncKey ?? string.Empty,
                    Kind = candidate.Kind ?? string.Empty,
                    Index = candidate.Index,
                    ErrorMessage = failure?.ErrorMessage ?? string.Empty,
                    Failures = failure?.Failures != null
                        ? new List<Dictionary<string, object>>(failure.Failures)
                        : new List<Dictionary<string, object>>()
                });
            }

            BisectProbeResult rootFailure = knownBatchFailure;
            bool rootConfirmedByProbe = false;
            if (rootFailure == null)
            {
                rootFailure = ExecuteProbe(candidates, out bool hitLimit);
                if (hitLimit || !rootFailure.RolledBack)
                    return report;
                rootConfirmedByProbe = true;
            }
            else if (!rootFailure.RolledBack)
            {
                return report;
            }

            // Narrow down a 2-element cross-half conflict where neither half fails alone,
            // holding one side fixed and binary-searching the other in O(log N) probes.
            void NarrowCrossHalfInteraction(
                List<BisectCandidate> left,
                List<BisectCandidate> right,
                BisectProbeResult combinedFailure)
            {
                report.InteractionOnly = true;

                // 1. Find minimal element in right that fails when combined with left
                var rightPool = new List<BisectCandidate>(right);
                BisectProbeResult latestFailure = combinedFailure;
                while (rightPool.Count > 1)
                {
                    int mid = rightPool.Count / 2;
                    var r1 = rightPool.GetRange(0, mid);
                    var r2 = rightPool.GetRange(mid, rightPool.Count - mid);

                    var test1 = new List<BisectCandidate>(left.Count + r1.Count);
                    test1.AddRange(left);
                    test1.AddRange(r1);
                    var res1 = ExecuteProbe(test1, out bool hit1);
                    if (hit1) return;

                    if (res1.RolledBack)
                    {
                        rightPool = r1;
                        latestFailure = res1;
                        continue;
                    }

                    var test2 = new List<BisectCandidate>(left.Count + r2.Count);
                    test2.AddRange(left);
                    test2.AddRange(r2);
                    var res2 = ExecuteProbe(test2, out bool hit2);
                    if (hit2) return;

                    if (res2.RolledBack)
                    {
                        rightPool = r2;
                        latestFailure = res2;
                        continue;
                    }

                    // >= 3-element interaction; cannot narrow further with binary pair split.
                    return;
                }

                if (rightPool.Count != 1)
                    return;
                var rightCulprit = rightPool[0];

                // 2. Find minimal element in left that fails when combined with rightCulprit
                var leftPool = new List<BisectCandidate>(left);
                while (leftPool.Count > 1)
                {
                    int mid = leftPool.Count / 2;
                    var l1 = leftPool.GetRange(0, mid);
                    var l2 = leftPool.GetRange(mid, leftPool.Count - mid);

                    var test1 = new List<BisectCandidate>(l1.Count + 1);
                    test1.AddRange(l1);
                    test1.Add(rightCulprit);
                    var res1 = ExecuteProbe(test1, out bool hit1);
                    if (hit1) return;

                    if (res1.RolledBack)
                    {
                        leftPool = l1;
                        latestFailure = res1;
                        continue;
                    }

                    var test2 = new List<BisectCandidate>(l2.Count + 1);
                    test2.AddRange(l2);
                    test2.Add(rightCulprit);
                    var res2 = ExecuteProbe(test2, out bool hit2);
                    if (hit2) return;

                    if (res2.RolledBack)
                    {
                        leftPool = l2;
                        latestFailure = res2;
                        continue;
                    }

                    return;
                }

                if (leftPool.Count == 1)
                {
                    RecordCulprit(leftPool[0], latestFailure);
                    RecordCulprit(rightCulprit, latestFailure);
                }
            }

            void Search(List<BisectCandidate> slice, BisectProbeResult sliceFailure, bool sliceConfirmedByProbe)
            {
                if (slice.Count == 0 || isCancelled?.Invoke() == true)
                    return;

                if (slice.Count == 1)
                {
                    var single = slice[0];
                    if (DependsOnRecordedCulprit(single))
                        return;

                    BisectProbeResult confirmedFailure = sliceFailure;
                    if (!sliceConfirmedByProbe)
                    {
                        confirmedFailure = ExecuteProbe(slice, out bool singleLimit);
                        if (singleLimit || !confirmedFailure.RolledBack)
                            return;
                    }

                    // Before attributing a single candidate, verify its external dependency closure
                    // does not already fail on its own (or contain an already-identified culprit).
                    var extDeps = GetExternalDependencies(slice);
                    if (extDeps.Count > 0)
                    {
                        if (extDeps.Any(d => recordedIndices.Contains(d.Index)))
                            return;

                        var extRes = ExecuteProbe(extDeps, out bool extLimit);
                        if (extLimit)
                            return;

                        if (extRes.RolledBack)
                        {
                            // The failure originates in the dependency closure, not in `single`.
                            var depCandidates = extDeps
                                .Where(d => candidateByIndex.ContainsKey(d.Index) && !DependsOnRecordedCulprit(d))
                                .ToList();
                            string depKey = BuildCanonicalKey(depCandidates);
                            if (depCandidates.Count > 0 && searchedExtDepKeys.Add(depKey))
                                Search(depCandidates, extRes, sliceConfirmedByProbe: true);
                            return;
                        }
                    }

                    RecordCulprit(single, confirmedFailure);
                    return;
                }

                int mid = slice.Count / 2;
                var left = slice.GetRange(0, mid);
                var right = slice.GetRange(mid, slice.Count - mid);

                var leftRes = ExecuteProbe(left, out bool leftLimit);
                if (leftLimit) return;

                if (leftRes.RolledBack)
                {
                    // Search left first (topological dependencies live earlier), so any culprit found
                    // in left filters out its innocent downstream dependents in right with zero extra probes.
                    Search(left, leftRes, sliceConfirmedByProbe: true);

                    var filteredRight = FilterOutDependentsOfRecordedCulprits(right);
                    if (filteredRight.Count == 0)
                        return;

                    var rightResAfterLeft = ExecuteProbe(filteredRight, out bool rightAfterLimit);
                    if (rightAfterLimit) return;

                    if (rightResAfterLeft.RolledBack)
                        Search(filteredRight, rightResAfterLeft, sliceConfirmedByProbe: true);
                    return;
                }

                var filteredRightOnly = FilterOutDependentsOfRecordedCulprits(right);
                if (filteredRightOnly.Count == 0)
                    return;

                var rightRes = ExecuteProbe(filteredRightOnly, out bool rightLimit);
                if (rightLimit) return;

                if (rightRes.RolledBack)
                {
                    Search(filteredRightOnly, rightRes, sliceConfirmedByProbe: true);
                    return;
                }

                // Neither half failed alone. Only treat as a cross-half interaction after confirming
                // that the combined element-only slice actually reproduces the rollback.
                BisectProbeResult combinedFailure = sliceFailure;
                if (!sliceConfirmedByProbe)
                {
                    combinedFailure = ExecuteProbe(slice, out bool combinedLimit);
                    if (combinedLimit || !combinedFailure.RolledBack)
                        return;
                }

                NarrowCrossHalfInteraction(left, filteredRightOnly, combinedFailure);
            }

            Search(new List<BisectCandidate>(candidates), rootFailure, rootConfirmedByProbe);
            report.Culprits.Sort((a, b) => a.Index.CompareTo(b.Index));
            return report;
        }

        /// <summary>
        /// Pure-managed helper expanding a subset of element indices with their transitive
        /// dependencies (<c>host_sync_key</c>, <c>parent_sync_key</c>, <c>depends_on</c>, and
        /// referenced <c>level</c>/<c>base_level</c>/<c>top_level</c>) so dry-run probes remain valid.
        /// </summary>
        public static List<int> ExpandWithDependencies(
            IReadOnlyList<Dictionary<string, object>> allElements,
            IReadOnlyList<int> subsetIndices)
        {
            if (allElements == null || allElements.Count == 0 || subsetIndices == null || subsetIndices.Count == 0)
                return new List<int>();

            var indexBySyncKey = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);
            var levelIndexByName = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);

            for (int i = 0; i < allElements.Count; i++)
            {
                var el = allElements[i];
                if (el == null) continue;
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty)?.Trim();
                if (!string.IsNullOrEmpty(sk) && !indexBySyncKey.ContainsKey(sk))
                    indexBySyncKey[sk] = i;

                string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim();
                if (string.Equals(kind, "level", StringComparison.OrdinalIgnoreCase))
                {
                    string name = JsonCodec.GetString(el, "name", string.Empty)?.Trim();
                    if (!string.IsNullOrEmpty(name) && !levelIndexByName.ContainsKey(name))
                        levelIndexByName[name] = i;
                    if (!string.IsNullOrEmpty(sk) && !levelIndexByName.ContainsKey(sk))
                        levelIndexByName[sk] = i;
                }
            }

            var included = new HashSet<int>();
            var queue = new Queue<int>();
            foreach (int idx in subsetIndices)
            {
                if (idx >= 0 && idx < allElements.Count && included.Add(idx))
                    queue.Enqueue(idx);
            }

            void EnqueueByKey(string key)
            {
                if (string.IsNullOrWhiteSpace(key)) return;
                if (indexBySyncKey.TryGetValue(key.Trim(), out int depIdx) && included.Add(depIdx))
                    queue.Enqueue(depIdx);
            }

            void EnqueueByLevel(string levelName)
            {
                if (string.IsNullOrWhiteSpace(levelName)) return;
                if (levelIndexByName.TryGetValue(levelName.Trim(), out int lvlIdx) && included.Add(lvlIdx))
                    queue.Enqueue(lvlIdx);
            }

            while (queue.Count > 0)
            {
                int idx = queue.Dequeue();
                var el = allElements[idx];
                if (el == null) continue;

                EnqueueByKey(JsonCodec.GetString(el, "host_sync_key"));
                EnqueueByKey(JsonCodec.GetString(el, "parent_sync_key"));
                if (el.TryGetValue("depends_on", out var depsObj) && depsObj is IList<object> depsList)
                {
                    foreach (var d in depsList)
                        EnqueueByKey(Convert.ToString(d));
                }

                EnqueueByLevel(JsonCodec.GetString(el, "level"));
                EnqueueByLevel(JsonCodec.GetString(el, "base_level"));
                EnqueueByLevel(JsonCodec.GetString(el, "top_level"));
            }

            var result = included.ToList();
            result.Sort();
            return result;
        }
    }
}
