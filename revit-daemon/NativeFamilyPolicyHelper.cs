using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Family local-space bounding box in millimeters.
    /// </summary>
    internal sealed class FamilyBoundsMm
    {
        public double MinX { get; }
        public double MinY { get; }
        public double MinZ { get; }
        public double MaxX { get; }
        public double MaxY { get; }
        public double MaxZ { get; }

        public double SizeX => Math.Max(0.0, MaxX - MinX);
        public double SizeY => Math.Max(0.0, MaxY - MinY);
        public double SizeZ => Math.Max(0.0, MaxZ - MinZ);

        public double CenterX => 0.5 * (MinX + MaxX);
        public double CenterY => 0.5 * (MinY + MaxY);
        public double CenterZ => 0.5 * (MinZ + MaxZ);

        public FamilyBoundsMm(double minX, double minY, double minZ, double maxX, double maxY, double maxZ)
        {
            MinX = Math.Min(minX, maxX);
            MaxX = Math.Max(minX, maxX);
            MinY = Math.Min(minY, maxY);
            MaxY = Math.Max(minY, maxY);
            MinZ = Math.Min(minZ, maxZ);
            MaxZ = Math.Max(minZ, maxZ);
        }
    }

    /// <summary>
    /// Geometric delta between an existing native Revit family and an incoming IR family definition.
    /// </summary>
    internal sealed class FamilyGeometryDiff
    {
        public double DxMm { get; set; }
        public double DyMm { get; set; }
        public double DzMm { get; set; }
        public double OriginDeltaMm { get; set; }
        public double MaxDeltaMm { get; set; }
        public bool OrientationSwapped { get; set; }
        public bool ExceedsTolerance { get; set; }
        public double[] ExistingSizeMm { get; set; }
        public double[] IncomingSizeMm { get; set; }
        public double[] ExistingOriginMm { get; set; }
        public double[] IncomingOriginMm { get; set; }

        public Dictionary<string, object> ToDictionary()
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["dx_mm"] = DxMm,
                ["dy_mm"] = DyMm,
                ["dz_mm"] = DzMm,
                ["origin_delta_mm"] = OriginDeltaMm,
                ["max_delta_mm"] = MaxDeltaMm,
                ["orientation_swapped"] = OrientationSwapped,
                ["exceeds_tolerance"] = ExceedsTolerance
            };
            if (ExistingSizeMm != null)
                dict["existing_size_mm"] = ExistingSizeMm.Cast<object>().ToList();
            if (IncomingSizeMm != null)
                dict["incoming_size_mm"] = IncomingSizeMm.Cast<object>().ToList();
            if (ExistingOriginMm != null)
                dict["existing_origin_mm"] = ExistingOriginMm.Cast<object>().ToList();
            if (IncomingOriginMm != null)
                dict["incoming_origin_mm"] = IncomingOriginMm.Cast<object>().ToList();
            return dict;
        }
    }

    /// <summary>
    /// Policy decision for a single IR <c>family_definition</c> against the target Revit document.
    /// </summary>
    internal sealed class FamilyPolicyDecision
    {
        public string Policy { get; set; }
        public string Action { get; set; }
        public bool AllowCompileAndLoad { get; set; }
        public bool ReuseExisting { get; set; }
        public bool BlockAndSkip { get; set; }
        public bool WarnOnReplace { get; set; }
        public string WarningCode { get; set; }
        public string Reason { get; set; }
    }

    /// <summary>
    /// Normalized lossy simplification metadata for one IR element.
    /// </summary>
    internal sealed class LossyElementInfo
    {
        public List<string> Reasons { get; } = new List<string>();
        public string Summary { get; set; }
    }

    /// <summary>
    /// Aggregated lossy simplification summary across an IR plan or apply target set.
    /// </summary>
    internal sealed class LossySummaryInfo
    {
        public int Count { get; set; }
        public int TargetedCount { get; set; }
        public Dictionary<string, int> ByReason { get; } = new Dictionary<string, int>(StringComparer.Ordinal);
        public List<string> SyncKeys { get; } = new List<string>();

        public List<KeyValuePair<string, int>> SortedReasons()
        {
            return ByReason
                .Where(kv => kv.Value > 0)
                .OrderByDescending(kv => kv.Value)
                .ThenBy(kv => kv.Key, StringComparer.Ordinal)
                .ToList();
        }

        public string FormatReasonBreakdown(int limit = int.MaxValue)
        {
            var sorted = SortedReasons();
            if (sorted.Count == 0)
                return string.Empty;
            var shown = sorted.Take(limit).Select(kv => $"{kv.Value} {kv.Key}").ToList();
            if (sorted.Count > limit)
                return $"{string.Join(", ", shown)}, +{sorted.Count - limit} more";
            return string.Join(", ", shown);
        }

        public string FormatSummaryLine()
        {
            if (Count <= 0)
                return null;
            string breakdown = FormatReasonBreakdown();
            return string.IsNullOrEmpty(breakdown)
                ? $"Lossy: {Count} element(s) simplified"
                : $"Lossy: {Count} element(s) simplified ({breakdown})";
        }

        public string FormatBlockedMessage()
        {
            string breakdown = FormatReasonBreakdown(5);
            return string.IsNullOrEmpty(breakdown)
                ? $"Refused to apply: {Count} targeted element(s) are marked lossy/simplified; fix the source geometry or re-run with --allow-lossy."
                : $"Refused to apply: {Count} targeted element(s) are marked lossy/simplified ({breakdown}); fix the source geometry or re-run with --allow-lossy.";
        }

        public Dictionary<string, object> ToDictionary(bool includeTargetedCount = false)
        {
            var byReasonDict = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (var kv in SortedReasons())
                byReasonDict[kv.Key] = kv.Value;

            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["count"] = Count,
                ["by_reason"] = byReasonDict,
                ["sync_keys"] = SyncKeys.Cast<object>().ToList()
            };
            if (includeTargetedCount)
                dict["targeted_count"] = TargetedCount;
            return dict;
        }
    }

    /// <summary>
    /// Pure-managed native Revit family protection policy (ARC-241) and lossy simplification gate (ARC-244).
    /// Zero RevitAPI runtime dependencies so every rule executes directly in headless xUnit tests.
    /// </summary>
    internal static class NativeFamilyPolicyHelper
    {
        internal const string PolicyExisting = "existing";
        internal const string PolicyNew = "new";
        internal const string PolicyReplace = "replace";

        internal const string ActionReuseNative = "reuse_native";
        internal const string ActionCreateNew = "create_new";
        internal const string ActionUpdateOwned = "update_owned";
        internal const string ActionReplaceNative = "replace_native";
        internal const string ActionBlockedNative = "blocked_native";

        internal const string CodeNativeFamilyGeometryDiff = "NATIVE_FAMILY_GEOMETRY_DIFF";
        internal const string CodeNativeFamilyCollision = "NATIVE_FAMILY_COLLISION";
        internal const string CodeNativeFamilyReplaced = "NATIVE_FAMILY_REPLACED";
        internal const string CodeProvenanceGuardPreserved = "PROVENANCE_GUARD_PRESERVED";
        internal const string CodeRevitLossyBlocked = "REVIT_LOSSY_BLOCKED";

        internal const double DefaultGeometryDiffToleranceMm = 5.0;

        // ------------------------------------------------------------------
        // Policy parsing & ownership detection (ARC-241)
        // ------------------------------------------------------------------

        internal static bool TryNormalizePolicy(string raw, out string normalized)
        {
            if (string.IsNullOrWhiteSpace(raw))
            {
                normalized = PolicyExisting;
                return true;
            }
            string lower = raw.Trim().ToLowerInvariant();
            if (lower == PolicyExisting || lower == PolicyNew || lower == PolicyReplace)
            {
                normalized = lower;
                return true;
            }
            normalized = null;
            return false;
        }

        internal static string NormalizePolicyOrThrow(string raw)
        {
            if (TryNormalizePolicy(raw, out string normalized))
                return normalized;
            throw new BimmuxException(
                "INVALID_FAMILY_POLICY",
                $"Unsupported family_policy '{raw}'; expected 'existing', 'new', or 'replace'.",
                hint: "Pass --families existing (default), --families new, or --families replace.");
        }

        /// <summary>
        /// Returns true ONLY when the existing Revit family carries explicit bimmux ownership provenance:
        /// <list type="bullet">
        /// <item><see cref="ElementTracker.OriginOwnerBimmuxCreated"/> in BimmuxOwnershipSchema on the family or its symbols,</item>
        /// <item>legacy <c>[bimmux:owned]</c> / <see cref="BimBuilder.OwnTypeMark"/> in symbol Type Comments, or</item>
        /// <item>legacy <c>BimmuxTrackSchema</c> sync key starting with <see cref="BimBuilder.FamilyTrackKeyPrefix"/> (<c>family_def:</c>) written by pre-ownership bimmux releases.</item>
        /// </list>
        /// Always returns false when <see cref="ElementTracker.OriginOwnerAdoptedNative"/> is recorded on the family or any symbol,
        /// or when no bimmux ownership marker is present (untracked native/studio family).
        /// </summary>
        internal static bool IsBimmuxOwnedFamily(
            string familyOriginOwner,
            IEnumerable<string> symbolOriginOwners = null,
            IEnumerable<string> symbolTypeComments = null,
            string familyTrackedSyncKey = null)
        {
            if (ElementTracker.IsAdoptedNativeOwner(familyOriginOwner))
                return false;

            bool anySymbolOwned = false;
            if (symbolOriginOwners != null)
            {
                foreach (var symOwner in symbolOriginOwners)
                {
                    if (ElementTracker.IsAdoptedNativeOwner(symOwner))
                        return false;
                    if (CurtainTypeDiffHelper.IsBimmuxOwnedType(symOwner))
                        anySymbolOwned = true;
                }
            }

            if (CurtainTypeDiffHelper.IsBimmuxOwnedType(familyOriginOwner))
                return true;

            if (anySymbolOwned)
                return true;

            if (symbolTypeComments != null)
            {
                foreach (var comment in symbolTypeComments)
                {
                    if (CurtainTypeDiffHelper.IsBimmuxOwnedType(null, comment))
                        return true;
                }
            }

            if (!string.IsNullOrWhiteSpace(familyTrackedSyncKey) &&
                familyTrackedSyncKey.Trim().StartsWith(BimBuilder.FamilyTrackKeyPrefix, StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }

            return false;
        }

        /// <summary>
        /// Collects deduplicated candidate Revit family names (explicit target_family, sanitized name,
        /// raw name, and .rfa file stem) so lookup is consistent across Precompile, Apply, Plan, and component_family.
        /// </summary>
        internal static List<string> CollectCandidateFamilyNames(
            string rawName,
            string sanitizedName,
            string targetFamily = null,
            string libraryPath = null)
        {
            var names = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddName(string candidate)
            {
                if (string.IsNullOrWhiteSpace(candidate))
                    return;
                string trimmed = candidate.Trim();
                if (seen.Add(trimmed))
                    names.Add(trimmed);
            }

            AddName(targetFamily);
            AddName(sanitizedName);
            AddName(rawName);
            if (!string.IsNullOrWhiteSpace(libraryPath))
            {
                try
                {
                    string stem = System.IO.Path.GetFileNameWithoutExtension(libraryPath.Trim());
                    AddName(stem);
                }
                catch { }
            }
            return names;
        }

        /// <summary>
        /// Returns true when an element's <c>family_ref</c> or <c>family_name</c> matches a family that was
        /// blocked under <c>--families new</c> due to an unowned native collision.
        /// </summary>
        internal static bool IsBlockedFamilyReference(
            string familyRef,
            string familyName,
            ISet<string> blockedRefs,
            ISet<string> blockedNames,
            out string matchedName)
        {
            matchedName = null;
            if (!string.IsNullOrWhiteSpace(familyRef) && blockedRefs != null && blockedRefs.Contains(familyRef.Trim()))
            {
                matchedName = !string.IsNullOrWhiteSpace(familyName) ? familyName.Trim() : familyRef.Trim();
                return true;
            }
            if (!string.IsNullOrWhiteSpace(familyName) && blockedNames != null)
            {
                string trimmed = familyName.Trim();
                string sanitized = BimBuilder.SanitizeFamilyName(trimmed);
                if (blockedNames.Contains(trimmed) || (!string.IsNullOrEmpty(sanitized) && blockedNames.Contains(sanitized)))
                {
                    matchedName = trimmed;
                    return true;
                }
            }
            return false;
        }

        internal static BimmuxException BuildBlockedFamilyCollisionException(string syncKey, string familyNameOrRef)
        {
            string label = string.IsNullOrWhiteSpace(familyNameOrRef) ? "unknown" : familyNameOrRef.Trim();
            return new BimmuxException(
                CodeNativeFamilyCollision,
                $"Element '{syncKey}' references native Revit family '{label}', which is blocked under --families new to avoid overwriting or reusing an unowned native family.",
                hint: "Rename the incoming family, use --families existing (default) to reuse the native family as-is, or pass --families replace to explicitly overwrite it.",
                retryable: false,
                syncKey: syncKey,
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["family"] = label,
                    ["policy"] = PolicyNew
                });
        }

        /// <summary>
        /// Evaluates how a <c>family_definition</c> should be handled under <paramref name="policy"/>
        /// (<c>existing</c> | <c>new</c> | <c>replace</c>).
        /// An unowned native family is NEVER overwritten under <c>existing</c> or <c>new</c>, even when
        /// the incoming definition has <c>HasParametricForms == true</c> or <c>HasAdaptiveSpec == true</c>.
        /// </summary>
        internal static FamilyPolicyDecision EvaluateFamilyPolicy(
            string policy,
            bool existingFamilyLoaded,
            bool existingIsBimmuxOwned,
            Dictionary<string, object> def = null,
            string existingTrackedHash = null)
        {
            string normPolicy = NormalizePolicyOrThrow(policy);

            if (!existingFamilyLoaded)
            {
                return new FamilyPolicyDecision
                {
                    Policy = normPolicy,
                    Action = ActionCreateNew,
                    AllowCompileAndLoad = true,
                    ReuseExisting = false,
                    BlockAndSkip = false,
                    Reason = "Family does not yet exist in the target Revit document."
                };
            }

            if (!existingIsBimmuxOwned)
            {
                if (normPolicy == PolicyExisting)
                {
                    return new FamilyPolicyDecision
                    {
                        Policy = normPolicy,
                        Action = ActionReuseNative,
                        AllowCompileAndLoad = false,
                        ReuseExisting = true,
                        BlockAndSkip = false,
                        Reason = "Existing native Revit family has no bimmux ownership provenance; reusing as-is under --families existing."
                    };
                }

                if (normPolicy == PolicyNew)
                {
                    return new FamilyPolicyDecision
                    {
                        Policy = normPolicy,
                        Action = ActionBlockedNative,
                        AllowCompileAndLoad = false,
                        ReuseExisting = false,
                        BlockAndSkip = true,
                        WarningCode = CodeNativeFamilyCollision,
                        Reason = "Existing native Revit family shares this name and is not bimmux-owned; blocked under --families new."
                    };
                }

                // Explicit --families replace
                return new FamilyPolicyDecision
                {
                    Policy = normPolicy,
                    Action = ActionReplaceNative,
                    AllowCompileAndLoad = true,
                    ReuseExisting = false,
                    BlockAndSkip = false,
                    WarnOnReplace = true,
                    WarningCode = CodeNativeFamilyReplaced,
                    Reason = "Replacing unowned native Revit family because --families replace was explicitly requested."
                };
            }

            // Existing family IS bimmux-owned: still enforce provenance downgrade guard (mesh-only over tier2 parametric)
            if (def != null &&
                BimBuilder.ShouldBlockProvenanceOverwrite(def, existingFamilyLoaded: true, existingTrackedHash, out string provReason))
            {
                return new FamilyPolicyDecision
                {
                    Policy = normPolicy,
                    Action = ActionReuseNative,
                    AllowCompileAndLoad = false,
                    ReuseExisting = true,
                    BlockAndSkip = false,
                    WarningCode = CodeProvenanceGuardPreserved,
                    Reason = provReason
                };
            }

            return new FamilyPolicyDecision
            {
                Policy = normPolicy,
                Action = ActionUpdateOwned,
                AllowCompileAndLoad = true,
                ReuseExisting = false,
                BlockAndSkip = false,
                Reason = "Existing family is owned by bimmux; normal update allowed."
            };
        }

        // ------------------------------------------------------------------
        // Bounding box / origin / orientation comparison (ARC-241)
        // ------------------------------------------------------------------

        internal static FamilyGeometryDiff CompareFamilyBounds(
            FamilyBoundsMm existing,
            FamilyBoundsMm incoming,
            double toleranceMm = DefaultGeometryDiffToleranceMm)
        {
            if (existing == null || incoming == null)
                return null;

            double dx = Math.Round(Math.Abs(incoming.SizeX - existing.SizeX), 2);
            double dy = Math.Round(Math.Abs(incoming.SizeY - existing.SizeY), 2);
            double dz = Math.Round(Math.Abs(incoming.SizeZ - existing.SizeZ), 2);

            double ocx = incoming.CenterX - existing.CenterX;
            double ocy = incoming.CenterY - existing.CenterY;
            double ocz = incoming.CenterZ - existing.CenterZ;
            double originDelta = Math.Round(Math.Sqrt(ocx * ocx + ocy * ocy + ocz * ocz), 2);

            bool orientationSwapped =
                Math.Abs(incoming.SizeX - existing.SizeX) > toleranceMm &&
                Math.Abs(incoming.SizeY - existing.SizeY) > toleranceMm &&
                Math.Abs(incoming.SizeX - existing.SizeY) <= toleranceMm &&
                Math.Abs(incoming.SizeY - existing.SizeX) <= toleranceMm;

            double maxDelta = Math.Max(Math.Max(dx, dy), Math.Max(dz, originDelta));
            bool exceeds = maxDelta > toleranceMm || orientationSwapped;

            return new FamilyGeometryDiff
            {
                DxMm = dx,
                DyMm = dy,
                DzMm = dz,
                OriginDeltaMm = originDelta,
                MaxDeltaMm = Math.Round(maxDelta, 2),
                OrientationSwapped = orientationSwapped,
                ExceedsTolerance = exceeds,
                ExistingSizeMm = new[] { Math.Round(existing.SizeX, 1), Math.Round(existing.SizeY, 1), Math.Round(existing.SizeZ, 1) },
                IncomingSizeMm = new[] { Math.Round(incoming.SizeX, 1), Math.Round(incoming.SizeY, 1), Math.Round(incoming.SizeZ, 1) },
                ExistingOriginMm = new[] { Math.Round(existing.CenterX, 1), Math.Round(existing.CenterY, 1), Math.Round(existing.CenterZ, 1) },
                IncomingOriginMm = new[] { Math.Round(incoming.CenterX, 1), Math.Round(incoming.CenterY, 1), Math.Round(incoming.CenterZ, 1) }
            };
        }

        /// <summary>
        /// Pure-managed extraction of incoming local-space family bounds in millimeters from
        /// <c>baked</c> mesh vertices, <c>parametric.forms</c>, or explicit <c>bbox</c>/<c>bounds</c>.
        /// </summary>
        internal static FamilyBoundsMm TryExtractIncomingFamilyBoundsMm(
            Dictionary<string, object> def,
            double docUnitsToMm = 1.0)
        {
            if (def == null)
                return null;
            if (docUnitsToMm <= 0.0)
                docUnitsToMm = 1.0;

            // 1. Explicit bbox / bounds object ({ min: [x,y,z], max: [x,y,z] })
            var explicitBox = JsonCodec.GetObject(def, "bbox") ?? JsonCodec.GetObject(def, "bounds");
            if (explicitBox != null &&
                TryReadPoint3(explicitBox, "min", out double bMinX, out double bMinY, out double bMinZ) &&
                TryReadPoint3(explicitBox, "max", out double bMaxX, out double bMaxY, out double bMaxZ))
            {
                return new FamilyBoundsMm(
                    bMinX * docUnitsToMm, bMinY * docUnitsToMm, bMinZ * docUnitsToMm,
                    bMaxX * docUnitsToMm, bMaxY * docUnitsToMm, bMaxZ * docUnitsToMm);
            }

            // 2. Baked mesh vertices (first variant or union across baked payloads)
            var bakedBounds = TryExtractBakedBoundsMm(def, docUnitsToMm);
            if (bakedBounds != null)
                return bakedBounds;

            // 3. Parametric forms evaluated with parameter defaults + first type values
            return TryExtractParametricBoundsMm(def);
        }

        /// <summary>
        /// Pure-managed extraction of local-space bounds in millimeters for an inline <c>component_family</c>
        /// element containing <c>mesh.vertices</c> or explicit <c>bbox</c>/<c>bounds</c>.
        /// </summary>
        internal static FamilyBoundsMm TryExtractElementBoundsMm(
            Dictionary<string, object> el,
            double docUnitsToMm = 1.0)
        {
            if (el == null)
                return null;
            if (docUnitsToMm <= 0.0)
                docUnitsToMm = 1.0;

            var explicitBox = JsonCodec.GetObject(el, "bbox") ?? JsonCodec.GetObject(el, "bounds");
            if (explicitBox != null &&
                TryReadPoint3(explicitBox, "min", out double bMinX, out double bMinY, out double bMinZ) &&
                TryReadPoint3(explicitBox, "max", out double bMaxX, out double bMaxY, out double bMaxZ))
            {
                return new FamilyBoundsMm(
                    bMinX * docUnitsToMm, bMinY * docUnitsToMm, bMinZ * docUnitsToMm,
                    bMaxX * docUnitsToMm, bMaxY * docUnitsToMm, bMaxZ * docUnitsToMm);
            }

            var mesh = JsonCodec.GetObject(el, "mesh");
            if (mesh == null || !mesh.TryGetValue("vertices", out var vertsObj) || !(vertsObj is IList<object> verts))
                return null;

            double minX = double.MaxValue, minY = double.MaxValue, minZ = double.MaxValue;
            double maxX = double.MinValue, maxY = double.MinValue, maxZ = double.MinValue;
            int vertexCount = 0;
            foreach (var v in verts)
            {
                if (TryReadPoint3Value(v, out double vx, out double vy, out double vz))
                {
                    double x = vx * docUnitsToMm;
                    double y = vy * docUnitsToMm;
                    double z = vz * docUnitsToMm;
                    if (x < minX) minX = x;
                    if (y < minY) minY = y;
                    if (z < minZ) minZ = z;
                    if (x > maxX) maxX = x;
                    if (y > maxY) maxY = y;
                    if (z > maxZ) maxZ = z;
                    vertexCount++;
                }
            }
            return vertexCount > 0 ? new FamilyBoundsMm(minX, minY, minZ, maxX, maxY, maxZ) : null;
        }

        private static FamilyBoundsMm TryExtractBakedBoundsMm(Dictionary<string, object> def, double docUnitsToMm)
        {
            var bakedMap = JsonCodec.GetObject(def, "baked");
            if (bakedMap == null || bakedMap.Count == 0)
                return null;

            // Prefer the first matching variant (or "default") so multi-variant baked dictionaries compare one type
            object selectedVariant = null;
            if (bakedMap.TryGetValue("default", out var defaultVar) && defaultVar != null)
                selectedVariant = defaultVar;
            else
                selectedVariant = bakedMap.Values.FirstOrDefault(v => v != null);

            if (selectedVariant == null)
                return null;

            var payloads = new List<Dictionary<string, object>>();
            if (selectedVariant is Dictionary<string, object> single)
                payloads.Add(single);
            else if (selectedVariant is IList<object> list)
                payloads.AddRange(list.OfType<Dictionary<string, object>>());

            double minX = double.MaxValue, minY = double.MaxValue, minZ = double.MaxValue;
            double maxX = double.MinValue, maxY = double.MinValue, maxZ = double.MinValue;
            int vertexCount = 0;

            foreach (var payload in payloads)
            {
                var mesh = JsonCodec.GetObject(payload, "mesh") ?? payload;
                if (mesh == null || !mesh.TryGetValue("vertices", out var vertsObj) || !(vertsObj is IList<object> verts))
                    continue;
                foreach (var v in verts)
                {
                    if (TryReadPoint3Value(v, out double vx, out double vy, out double vz))
                    {
                        double x = vx * docUnitsToMm;
                        double y = vy * docUnitsToMm;
                        double z = vz * docUnitsToMm;
                        if (x < minX) minX = x;
                        if (y < minY) minY = y;
                        if (z < minZ) minZ = z;
                        if (x > maxX) maxX = x;
                        if (y > maxY) maxY = y;
                        if (z > maxZ) maxZ = z;
                        vertexCount++;
                    }
                }
            }

            return vertexCount > 0 ? new FamilyBoundsMm(minX, minY, minZ, maxX, maxY, maxZ) : null;
        }

        private static FamilyBoundsMm TryExtractParametricBoundsMm(Dictionary<string, object> def)
        {
            var paramSpec = JsonCodec.GetObject(def, "parametric");
            if (paramSpec == null || !paramSpec.TryGetValue("forms", out var formsObj) || !(formsObj is IList<object> rawForms))
                return null;

            var formDefs = rawForms.OfType<Dictionary<string, object>>().ToList();
            if (formDefs.Count == 0)
                return null;

            var varsMm = CollectDefaultParamValuesMm(def);
            var known = varsMm.Keys.ToList();

            double minX = double.MaxValue, minY = double.MaxValue, minZ = double.MaxValue;
            double maxX = double.MinValue, maxY = double.MinValue, maxZ = double.MinValue;
            int solidCount = 0;

            void Accumulate(double x0, double x1, double y0, double y1, double z0, double z1)
            {
                minX = Math.Min(minX, Math.Min(x0, x1));
                maxX = Math.Max(maxX, Math.Max(x0, x1));
                minY = Math.Min(minY, Math.Min(y0, y1));
                maxY = Math.Max(maxY, Math.Max(y0, y1));
                minZ = Math.Min(minZ, Math.Min(z0, z1));
                maxZ = Math.Max(maxZ, Math.Max(z0, z1));
                solidCount++;
            }

            foreach (var fd in formDefs)
            {
                if (fd == null || JsonCodec.GetBool(fd, "is_void", false))
                    continue;
                string kind = (JsonCodec.GetString(fd, "kind", "box_extrusion") ?? "box_extrusion").Trim().ToLowerInvariant();
                if (kind == "box_extrusion" ||
                    (kind == "extrusion" && (fd.ContainsKey("x0") || fd.ContainsKey("x1") || fd.ContainsKey("z0") || fd.ContainsKey("z1"))))
                {
                    try
                    {
                        double x0 = EvalParamField(fd, "x0", known, varsMm, 0.0);
                        double x1 = EvalParamField(fd, "x1", known, varsMm, 0.0);
                        double y0 = EvalParamField(fd, "y0", known, varsMm, 0.0);
                        double y1 = EvalParamField(fd, "y1", known, varsMm, 0.0);
                        double z0 = EvalParamField(fd, "z0", known, varsMm, 0.0);
                        double z1 = EvalParamField(fd, "z1", known, varsMm, 0.0);
                        Accumulate(x0, x1, y0, y1, z0, z1);
                    }
                    catch { }
                }
                else if ((kind == "polygon_extrusion" || kind == "extrusion") &&
                         ParametricFormulaEngine.TryEvaluatePolygonExtrusion(fd, varsMm, out var ep))
                {
                    Accumulate(ep.MinXMm, ep.MaxXMm, ep.MinYMm, ep.MaxYMm, ep.MinZMm, ep.MaxZMm);
                }
                else if (kind == "blend" &&
                         ParametricFormulaEngine.TryEvaluateBlend(fd, varsMm, out var eb, out _))
                {
                    Accumulate(eb.MinXMm, eb.MaxXMm, eb.MinYMm, eb.MaxYMm, eb.MinZMm, eb.MaxZMm);
                }
                else if ((kind == "revolve" || kind == "revolution") &&
                         ParametricFormulaEngine.TryEvaluateRevolveBoundsMm(
                             fd, varsMm,
                             out double rMinX, out double rMaxX,
                             out double rMinY, out double rMaxY,
                             out double rMinZ, out double rMaxZ))
                {
                    Accumulate(rMinX, rMaxX, rMinY, rMaxY, rMinZ, rMaxZ);
                }
                else if ((kind == "sweep" || kind == "swept_blend") &&
                         ParametricFormulaEngine.TryEvaluateSweepBoundsMm(
                             fd, varsMm,
                             out double sMinX, out double sMaxX,
                             out double sMinY, out double sMaxY,
                             out double sMinZ, out double sMaxZ))
                {
                    Accumulate(sMinX, sMaxX, sMinY, sMaxY, sMinZ, sMaxZ);
                }
            }

            return solidCount > 0 ? new FamilyBoundsMm(minX, minY, minZ, maxX, maxY, maxZ) : null;
        }

        private static Dictionary<string, double> CollectDefaultParamValuesMm(Dictionary<string, object> def)
        {
            var vars = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
            if (def.TryGetValue("parameters", out var pObj) && pObj is IList<object> pList)
            {
                foreach (var pd in pList.OfType<Dictionary<string, object>>())
                {
                    string name = JsonCodec.GetString(pd, "name")?.Trim();
                    if (!string.IsNullOrEmpty(name) && pd.TryGetValue("default", out var dv) && TryReadFiniteDouble(dv, out double num))
                        vars[name] = num;
                }
            }
            if (def.TryGetValue("types", out var tObj) && tObj is IList<object> tList)
            {
                var firstType = tList.OfType<Dictionary<string, object>>().FirstOrDefault();
                var vals = JsonCodec.GetObject(firstType, "values");
                if (vals != null)
                {
                    foreach (var kv in vals)
                    {
                        if (TryReadFiniteDouble(kv.Value, out double num))
                            vars[kv.Key] = num;
                    }
                }
            }
            return vars;
        }

        private static double EvalParamField(
            Dictionary<string, object> fd,
            string key,
            List<string> known,
            Dictionary<string, double> varsMm,
            double fallback)
        {
            if (!fd.TryGetValue(key, out var raw) || raw == null)
                return fallback;
            if (TryReadFiniteDouble(raw, out double num))
                return num;
            string s = Convert.ToString(raw, CultureInfo.InvariantCulture)?.Trim();
            if (string.IsNullOrEmpty(s))
                return fallback;
            return ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(s, known), varsMm);
        }

        private static bool TryReadFiniteDouble(object val, out double num)
        {
            num = 0.0;
            if (val == null || val is bool)
                return false;
            if (val is Dictionary<string, object> dict && dict.TryGetValue("value", out var inner))
                return TryReadFiniteDouble(inner, out num);
            try
            {
                double d = Convert.ToDouble(val, CultureInfo.InvariantCulture);
                if (double.IsNaN(d) || double.IsInfinity(d))
                    return false;
                num = d;
                return true;
            }
            catch
            {
                return false;
            }
        }

        private static bool TryReadPoint3(Dictionary<string, object> dict, string key, out double x, out double y, out double z)
        {
            x = y = z = 0.0;
            if (dict == null || !dict.TryGetValue(key, out var val))
                return false;
            return TryReadPoint3Value(val, out x, out y, out z);
        }

        private static bool TryReadPoint3Value(object val, out double x, out double y, out double z)
        {
            x = y = z = 0.0;
            if (val is IList<object> arr && arr.Count >= 3 &&
                TryReadFiniteDouble(arr[0], out x) &&
                TryReadFiniteDouble(arr[1], out y) &&
                TryReadFiniteDouble(arr[2], out z))
            {
                return true;
            }
            return false;
        }

        // ------------------------------------------------------------------
        // Structured warnings & plan table entries (ARC-241)
        // ------------------------------------------------------------------

        internal static Dictionary<string, object> BuildGeometryDiffWarning(
            string familyKey,
            string familyName,
            FamilyGeometryDiff diff,
            double toleranceMm = DefaultGeometryDiffToleranceMm)
        {
            string rotNote = diff.OrientationSwapped ? " (X/Y orientation appears swapped)" : string.Empty;
            string msg = FormattableString.Invariant(
                $"Reusing existing native Revit family '{familyName}', but its geometry differs from incoming IR by dx={diff.DxMm:F1} mm, dy={diff.DyMm:F1} mm, dz={diff.DzMm:F1} mm, origin_delta={diff.OriginDeltaMm:F1} mm (tolerance {toleranceMm:F1} mm){rotNote}.");

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "native_family_policy",
                ["severity"] = "warning",
                ["code"] = CodeNativeFamilyGeometryDiff,
                ["sync_key"] = familyKey ?? string.Empty,
                ["family"] = familyName ?? string.Empty,
                ["dx_mm"] = diff.DxMm,
                ["dy_mm"] = diff.DyMm,
                ["dz_mm"] = diff.DzMm,
                ["origin_delta_mm"] = diff.OriginDeltaMm,
                ["max_delta_mm"] = diff.MaxDeltaMm,
                ["orientation_swapped"] = diff.OrientationSwapped,
                ["message"] = msg,
                ["hint"] = "Verify the native family dimensions/origin in Revit, update the source family to match, or pass --families replace to explicitly overwrite it."
            };
        }

        internal static Dictionary<string, object> BuildNativeCollisionWarning(string familyKey, string familyName)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "native_family_policy",
                ["severity"] = "warning",
                ["code"] = CodeNativeFamilyCollision,
                ["sync_key"] = familyKey ?? string.Empty,
                ["family"] = familyName ?? string.Empty,
                ["message"] = $"Native Revit family '{familyName}' already exists without bimmux ownership; skipped under --families new to avoid overwriting or silently reusing it.",
                ["hint"] = "Rename the incoming family, use --families existing (default) to reuse the native family as-is, or pass --families replace to explicitly overwrite it."
            };
        }

        internal static Dictionary<string, object> BuildNativeReplaceWarning(string familyKey, string familyName, bool isPlan)
        {
            string verb = isPlan ? "Will replace" : "Replacing";
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "native_family_policy",
                ["severity"] = "warning",
                ["code"] = CodeNativeFamilyReplaced,
                ["sync_key"] = familyKey ?? string.Empty,
                ["family"] = familyName ?? string.Empty,
                ["message"] = $"{verb} unowned native Revit family '{familyName}' because --families replace was explicitly requested.",
                ["hint"] = "Use --families existing (default) to keep existing native project families untouched."
            };
        }

        internal static int CountFamilyDefinitionInstances(
            IList<Dictionary<string, object>> elements,
            string defKey,
            string familyName,
            string targetFamily = null)
        {
            if (elements == null || elements.Count == 0)
                return 0;

            string normKey = (defKey ?? string.Empty).Trim();
            string normName = (familyName ?? string.Empty).Trim();
            string normSanitized = !string.IsNullOrEmpty(normName) ? BimBuilder.SanitizeFamilyName(normName) : string.Empty;
            string normTarget = (targetFamily ?? string.Empty).Trim();

            int count = 0;
            foreach (var el in elements)
            {
                if (el == null)
                    continue;
                string fref = (JsonCodec.GetString(el, "family_ref") ?? string.Empty).Trim();
                string fname = (JsonCodec.GetString(el, "family_name") ?? string.Empty).Trim();

                bool matchByRef = !string.IsNullOrEmpty(normKey) &&
                                  string.Equals(fref, normKey, StringComparison.OrdinalIgnoreCase);
                bool matchByName = !string.IsNullOrEmpty(fname) && (
                    (!string.IsNullOrEmpty(normName) && string.Equals(fname, normName, StringComparison.OrdinalIgnoreCase)) ||
                    (!string.IsNullOrEmpty(normSanitized) && string.Equals(fname, normSanitized, StringComparison.OrdinalIgnoreCase)) ||
                    (!string.IsNullOrEmpty(normTarget) && string.Equals(fname, normTarget, StringComparison.OrdinalIgnoreCase)));

                if (matchByRef || matchByName)
                    count++;
            }
            return count;
        }

        internal static Dictionary<string, object> BuildFamilyActionEntry(
            string familyName,
            string defKey,
            string action,
            int instanceCount,
            FamilyGeometryDiff diff = null,
            string policy = null,
            bool? unchanged = null)
        {
            var entry = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["family"] = familyName ?? string.Empty,
                ["key"] = defKey ?? string.Empty,
                ["action"] = action ?? string.Empty,
                ["instance_count"] = instanceCount
            };
            if (!string.IsNullOrEmpty(policy))
                entry["policy"] = policy;
            if (unchanged.HasValue)
                entry["unchanged"] = unchanged.Value;
            if (diff != null)
                entry["bbox_diff_mm"] = diff.ToDictionary();
            return entry;
        }

        // ------------------------------------------------------------------
        // Lossy simplification parsing & apply gate (ARC-244)
        // ------------------------------------------------------------------

        private static LossyElementInfo ParseSingleLossyValue(object raw)
        {
            if (raw == null)
                return null;

            if (raw is bool b)
            {
                if (!b) return null;
                var info = new LossyElementInfo();
                info.Reasons.Add("unspecified");
                return info;
            }

            if (raw is string s)
            {
                string trimmed = s.Trim();
                if (string.IsNullOrEmpty(trimmed))
                    return null;
                var info = new LossyElementInfo();
                info.Reasons.Add(trimmed);
                return info;
            }

            if (raw is Dictionary<string, object> dict)
            {
                if (dict.TryGetValue("lossy", out var lv) && lv is bool lb && !lb)
                    return null;
                if (dict.TryGetValue("simplified", out var sv) && sv is bool sb && !sb)
                    return null;

                var info = new LossyElementInfo();
                if (dict.TryGetValue("reasons", out var rObj) && rObj is IList<object> rList)
                {
                    foreach (var item in rList)
                    {
                        string r = Convert.ToString(item, CultureInfo.InvariantCulture)?.Trim();
                        if (!string.IsNullOrEmpty(r) && !info.Reasons.Contains(r, StringComparer.Ordinal))
                            info.Reasons.Add(r);
                    }
                }
                string singleReason = JsonCodec.GetString(dict, "reason")?.Trim();
                if (!string.IsNullOrEmpty(singleReason) && !info.Reasons.Contains(singleReason, StringComparer.Ordinal))
                    info.Reasons.Add(singleReason);

                string summary = JsonCodec.GetString(dict, "summary")?.Trim();
                if (!string.IsNullOrEmpty(summary))
                    info.Summary = summary;

                bool explicitlyTrue =
                    (dict.TryGetValue("simplified", out var st) && st is bool stb && stb) ||
                    (dict.TryGetValue("lossy", out var lt) && lt is bool ltb && ltb);

                if (info.Reasons.Count == 0 && string.IsNullOrEmpty(info.Summary) && !explicitlyTrue)
                    return null;

                if (info.Reasons.Count == 0)
                    info.Reasons.Add("unspecified");

                return info;
            }

            return null;
        }

        internal static LossyElementInfo TryExtractElementLossy(Dictionary<string, object> el)
        {
            if (el == null)
                return null;

            LossyElementInfo top = el.TryGetValue("lossy", out var topRaw) ? ParseSingleLossyValue(topRaw) : null;
            var ext = JsonCodec.GetObject(el, "extensions");
            LossyElementInfo fromExt = (ext != null && ext.TryGetValue("lossy", out var extRaw))
                ? ParseSingleLossyValue(extRaw)
                : null;

            if (top == null && fromExt == null)
                return null;
            if (top != null && fromExt == null)
                return top;
            if (top == null)
                return fromExt;

            var merged = new LossyElementInfo
            {
                Summary = !string.IsNullOrEmpty(top.Summary) ? top.Summary : fromExt.Summary
            };
            foreach (var r in top.Reasons.Concat(fromExt.Reasons))
            {
                if (!merged.Reasons.Contains(r, StringComparer.Ordinal))
                    merged.Reasons.Add(r);
            }
            if (merged.Reasons.Count > 1)
                merged.Reasons.RemoveAll(r => string.Equals(r, "unspecified", StringComparison.Ordinal));
            return merged;
        }

        internal static LossySummaryInfo SummarizeLossyElements(IEnumerable<Dictionary<string, object>> elements)
        {
            var summary = new LossySummaryInfo();
            if (elements == null)
                return summary;

            foreach (var el in elements)
            {
                var info = TryExtractElementLossy(el);
                if (info == null)
                    continue;
                summary.Count++;
                string sk = JsonCodec.GetString(el, "sync_key", string.Empty);
                if (!string.IsNullOrEmpty(sk))
                    summary.SyncKeys.Add(sk);
                foreach (var r in info.Reasons)
                {
                    if (summary.ByReason.TryGetValue(r, out int prev))
                        summary.ByReason[r] = prev + 1;
                    else
                        summary.ByReason[r] = 1;
                }
            }
            return summary;
        }

        internal static bool IsTargetedWriteAction(string plannedAction)
        {
            if (string.IsNullOrWhiteSpace(plannedAction))
                return false;
            string norm = plannedAction.Trim().ToLowerInvariant();
            return norm != "noop" && norm != "delete" && norm != "conflict";
        }

        internal static BimmuxException BuildLossyBlockedException(LossySummaryInfo summary)
        {
            return new BimmuxException(
                CodeRevitLossyBlocked,
                summary.FormatBlockedMessage(),
                hint: "Inspect the lossy elements via `bimmux plan`, fix the simplified geometry in the source model, or re-run `bimmux apply --allow-lossy`.",
                retryable: false,
                context: summary.ToDictionary());
        }

        /// <summary>
        /// Evaluates the ARC-244 apply gate over planned (element, action) pairs BEFORE any Revit write/transaction.
        /// Returns a <see cref="BimmuxException"/> with code <see cref="CodeRevitLossyBlocked"/> when
        /// <paramref name="allowLossy"/> is false and any targeted create/update/adopt element is marked lossy.
        /// </summary>
        internal static BimmuxException EvaluateLossyGate(
            IEnumerable<(Dictionary<string, object> Element, string PlannedAction)> plannedElements,
            bool allowLossy)
        {
            if (allowLossy || plannedElements == null)
                return null;

            var targetedLossy = new List<Dictionary<string, object>>();
            foreach (var (el, action) in plannedElements)
            {
                if (!IsTargetedWriteAction(action))
                    continue;
                if (TryExtractElementLossy(el) != null)
                    targetedLossy.Add(el);
            }

            if (targetedLossy.Count == 0)
                return null;

            var summary = SummarizeLossyElements(targetedLossy);
            summary.TargetedCount = summary.Count;
            return BuildLossyBlockedException(summary);
        }
    }
}
