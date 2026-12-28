using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed text override payload for a linear/aligned dimension or segment.
    /// </summary>
    internal readonly struct DimensionTextOverrides : IEquatable<DimensionTextOverrides>
    {
        public string Prefix { get; }
        public string Suffix { get; }
        public string Above { get; }
        public string Below { get; }
        public string ValueOverride { get; }

        public DimensionTextOverrides(
            string prefix,
            string suffix,
            string above,
            string below,
            string valueOverride)
        {
            Prefix = prefix ?? string.Empty;
            Suffix = suffix ?? string.Empty;
            Above = above ?? string.Empty;
            Below = below ?? string.Empty;
            ValueOverride = valueOverride ?? string.Empty;
        }

        public bool IsEmpty =>
            string.IsNullOrEmpty(Prefix) &&
            string.IsNullOrEmpty(Suffix) &&
            string.IsNullOrEmpty(Above) &&
            string.IsNullOrEmpty(Below) &&
            string.IsNullOrEmpty(ValueOverride);

        public bool Equals(DimensionTextOverrides other)
        {
            return string.Equals(Prefix ?? string.Empty, other.Prefix ?? string.Empty, StringComparison.Ordinal) &&
                   string.Equals(Suffix ?? string.Empty, other.Suffix ?? string.Empty, StringComparison.Ordinal) &&
                   string.Equals(Above ?? string.Empty, other.Above ?? string.Empty, StringComparison.Ordinal) &&
                   string.Equals(Below ?? string.Empty, other.Below ?? string.Empty, StringComparison.Ordinal) &&
                   string.Equals(ValueOverride ?? string.Empty, other.ValueOverride ?? string.Empty, StringComparison.Ordinal);
        }

        public override bool Equals(object obj)
        {
            return obj is DimensionTextOverrides other && Equals(other);
        }

        public override int GetHashCode()
        {
            unchecked
            {
                int hash = 17;
                hash = hash * 31 + StringComparer.Ordinal.GetHashCode(Prefix ?? string.Empty);
                hash = hash * 31 + StringComparer.Ordinal.GetHashCode(Suffix ?? string.Empty);
                hash = hash * 31 + StringComparer.Ordinal.GetHashCode(Above ?? string.Empty);
                hash = hash * 31 + StringComparer.Ordinal.GetHashCode(Below ?? string.Empty);
                hash = hash * 31 + StringComparer.Ordinal.GetHashCode(ValueOverride ?? string.Empty);
                return hash;
            }
        }
    }

    /// <summary>
    /// Per-segment text override overlay parsed from IR <c>extensions.segment_texts[]</c>.
    /// A <c>null</c> field means the key was absent in that segment entry (inherit top-level default);
    /// a non-null field (including <c>""</c>) overrides the top-level default for that segment.
    /// </summary>
    internal readonly struct DimensionSegmentTextPatch
    {
        public int Segment { get; }
        public string Prefix { get; }
        public string Suffix { get; }
        public string Above { get; }
        public string Below { get; }
        public string ValueOverride { get; }

        public DimensionSegmentTextPatch(
            int segment,
            string prefix,
            string suffix,
            string above,
            string below,
            string valueOverride)
        {
            Segment = segment;
            Prefix = prefix;
            Suffix = suffix;
            Above = above;
            Below = below;
            ValueOverride = valueOverride;
        }

        public DimensionSegmentTextPatch MergeWith(DimensionSegmentTextPatch overlay)
        {
            return new DimensionSegmentTextPatch(
                Segment,
                overlay.Prefix ?? Prefix,
                overlay.Suffix ?? Suffix,
                overlay.Above ?? Above,
                overlay.Below ?? Below,
                overlay.ValueOverride ?? ValueOverride);
        }
    }

    /// <summary>
    /// Pure-managed helpers for Phase 2a associative annotations (tags, spots, linear/aligned dimensions)
    /// with ZERO RevitAPI.dll dependency so all decision logic is directly unit-tested headlessly.
    /// </summary>
    internal static class AssociativeAnnotationHelpers
    {
        public const double DimensionDriftToleranceMm = 1.0;

        public static bool IsSupportedDimensionKind(string dimKind)
        {
            string norm = (dimKind ?? string.Empty).Trim().ToLowerInvariant();
            return norm == "aligned" || norm == "linear";
        }

        public static bool IsSpotCoordinateAllowedInViewKind(string viewKind)
        {
            string norm = (viewKind ?? string.Empty).Trim().ToLowerInvariant();
            return norm == "floor_plan" || norm == "ceiling_plan" || norm == "3d";
        }

        /// <summary>
        /// Decides whether a tracked associative annotation (<c>tag</c>, <c>spot</c>, or <c>dimension</c>)
        /// must bypass no-op skipping and be recreated because:
        /// (1) its Revit element is no longer alive,
        /// (2) any of its referenced host <c>target_key</c>s was recreated in this apply (including earlier batches), or
        /// (3) for a dimension, its live Revit <c>References.Size</c> no longer matches the expected IR reference count
        ///     (preventing silently shortened 3+ ref chains).
        /// </summary>
        public static bool ShouldForceAssociativeRecreate(
            string kind,
            bool isElementAlive,
            IReadOnlyCollection<string> referencedTargetKeys,
            ISet<string> recreatedSyncKeys,
            int? liveReferenceCount = null,
            int? expectedReferenceCount = null)
        {
            if (!isElementAlive)
                return true;

            if (referencedTargetKeys != null && recreatedSyncKeys != null && recreatedSyncKeys.Count > 0)
            {
                foreach (var tk in referencedTargetKeys)
                {
                    if (!string.IsNullOrEmpty(tk) && recreatedSyncKeys.Contains(tk))
                        return true;
                }
            }

            string normKind = (kind ?? string.Empty).Trim().ToLowerInvariant();
            if (normKind == "dimension" &&
                liveReferenceCount.HasValue &&
                expectedReferenceCount.HasValue &&
                liveReferenceCount.Value != expectedReferenceCount.Value)
            {
                return true;
            }

            return false;
        }

        /// <summary>
        /// Determines whether text overrides must be written directly to the single-segment <c>Dimension</c>
        /// (<c>numberOfSegments == 0</c>) or iterated over <c>Dimension.Segments</c> (<c>numberOfSegments &gt;= 2</c>).
        /// Never returns direct parent writing when <paramref name="numberOfSegments"/> &gt;= 2 (Revit throws on
        /// writing <c>Dimension.ValueOverride</c> on a multi-segment dimension).
        /// </summary>
        public static bool ShouldWriteTextOverridesPerSegment(int numberOfSegments)
        {
            return numberOfSegments >= 2;
        }

        public static bool ShouldReadAreSegmentsEqual(int numberOfSegments)
        {
            return numberOfSegments >= 2;
        }

        /// <summary>
        /// Safely resolves a <c>Dimension</c>'s origin point without ever accessing <c>Dimension.Origin</c>
        /// on multi-segment dimensions (<paramref name="numberOfSegments"/> &gt; 0), where Revit's
        /// <c>Dimension.Origin</c> throws <c>InvalidOperationException</c>.
        /// </summary>
        public static T ResolveDimensionOrigin<T>(
            int numberOfSegments,
            Func<T> getSingleOrigin,
            Func<T> getFirstSegmentOrigin,
            Func<T> getCurveOrigin) where T : class
        {
            if (numberOfSegments > 0)
            {
                T segOrigin = getFirstSegmentOrigin != null ? getFirstSegmentOrigin() : null;
                if (segOrigin != null)
                    return segOrigin;
                return getCurveOrigin != null ? getCurveOrigin() : null;
            }

            T singleOrigin = getSingleOrigin != null ? getSingleOrigin() : null;
            if (singleOrigin != null)
                return singleOrigin;
            return getCurveOrigin != null ? getCurveOrigin() : null;
        }

        /// <summary>
        /// Parses top-level dimension text overrides (<c>prefix</c>, <c>suffix</c>, <c>above</c>, <c>below</c>,
        /// <c>replace</c>) and optional per-segment overlays from <c>extensions.segment_texts[]</c>.
        /// </summary>
        public static (DimensionTextOverrides Defaults, Dictionary<int, DimensionSegmentTextPatch> SegmentOverrides) ParseDimensionTextOverrides(
            Dictionary<string, object> itemObj)
        {
            var defaults = new DimensionTextOverrides(
                prefix: JsonCodec.GetString(itemObj, "prefix", string.Empty),
                suffix: JsonCodec.GetString(itemObj, "suffix", string.Empty),
                above: JsonCodec.GetString(itemObj, "above", string.Empty),
                below: JsonCodec.GetString(itemObj, "below", string.Empty),
                valueOverride: JsonCodec.GetString(itemObj, "replace", string.Empty));

            var segmentOverrides = new Dictionary<int, DimensionSegmentTextPatch>();
            var extObj = JsonCodec.FindObject(itemObj, "extensions");
            if (extObj == null || !extObj.TryGetValue("segment_texts", out var rawSegTexts) || !(rawSegTexts is IList<object> segList))
                return (defaults, segmentOverrides);

            foreach (var entry in segList)
            {
                if (!(entry is Dictionary<string, object> segDict))
                    continue;
                if (!TryReadNonNegativeSegmentIndex(segDict, out int segIdx))
                    continue;

                var patch = new DimensionSegmentTextPatch(
                    segment: segIdx,
                    prefix: ReadOptionalOverrideString(segDict, "prefix"),
                    suffix: ReadOptionalOverrideString(segDict, "suffix"),
                    above: ReadOptionalOverrideString(segDict, "above"),
                    below: ReadOptionalOverrideString(segDict, "below"),
                    valueOverride: ReadOptionalOverrideString(segDict, "replace"));

                if (segmentOverrides.TryGetValue(segIdx, out var existing))
                    segmentOverrides[segIdx] = existing.MergeWith(patch);
                else
                    segmentOverrides[segIdx] = patch;
            }

            return (defaults, segmentOverrides);
        }

        private static bool TryReadNonNegativeSegmentIndex(Dictionary<string, object> dict, out int segmentIndex)
        {
            segmentIndex = -1;
            if (dict == null || !dict.TryGetValue("segment", out var raw) || raw == null || raw is bool)
                return false;

            if (raw is int i)
            {
                if (i < 0) return false;
                segmentIndex = i;
                return true;
            }
            if (raw is long l)
            {
                if (l < 0 || l > int.MaxValue) return false;
                segmentIndex = (int)l;
                return true;
            }
            if (raw is double d)
            {
                if (double.IsNaN(d) || double.IsInfinity(d) || d < 0 || d > int.MaxValue || Math.Abs(d - Math.Truncate(d)) > 1e-9)
                    return false;
                segmentIndex = (int)Math.Truncate(d);
                return true;
            }
            if (raw is float f)
            {
                if (float.IsNaN(f) || float.IsInfinity(f) || f < 0 || f > int.MaxValue || Math.Abs(f - Math.Truncate(f)) > 1e-6)
                    return false;
                segmentIndex = (int)Math.Truncate(f);
                return true;
            }
            if (raw is decimal dec)
            {
                if (dec < 0 || dec > int.MaxValue || dec != Math.Truncate(dec))
                    return false;
                segmentIndex = (int)dec;
                return true;
            }

            return false;
        }

        private static string ReadOptionalOverrideString(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw == null)
                return null;
            return raw is string s ? s : Convert.ToString(raw, CultureInfo.InvariantCulture);
        }

        /// <summary>
        /// Resolves the effective <see cref="DimensionTextOverrides"/> for segment <paramref name="segmentIndex"/>
        /// by starting from <paramref name="defaultOverrides"/> and overlaying any keys present in
        /// <paramref name="segmentOverrides"/> for that segment index.
        /// </summary>
        public static DimensionTextOverrides ResolveDimensionSegmentOverrides(
            DimensionTextOverrides defaultOverrides,
            IReadOnlyDictionary<int, DimensionSegmentTextPatch> segmentOverrides,
            int segmentIndex)
        {
            if (segmentOverrides == null || !segmentOverrides.TryGetValue(segmentIndex, out var patch))
                return defaultOverrides;

            return new DimensionTextOverrides(
                prefix: patch.Prefix ?? defaultOverrides.Prefix,
                suffix: patch.Suffix ?? defaultOverrides.Suffix,
                above: patch.Above ?? defaultOverrides.Above,
                below: patch.Below ?? defaultOverrides.Below,
                valueOverride: patch.ValueOverride ?? defaultOverrides.ValueOverride);
        }

        /// <summary>
        /// Pure-managed dispatcher invoking either <paramref name="writeSingleDimension"/> (when
        /// <paramref name="numberOfSegments"/> == 0) or <paramref name="writeSegment"/> for each segment
        /// index <c>0..numberOfSegments-1</c> (when <paramref name="numberOfSegments"/> &gt;= 2).
        /// </summary>
        public static void DispatchDimensionTextOverrides(
            int numberOfSegments,
            DimensionTextOverrides overrides,
            Action<DimensionTextOverrides> writeSingleDimension,
            Action<int, DimensionTextOverrides> writeSegment)
        {
            DispatchDimensionTextOverrides(
                numberOfSegments,
                overrides,
                segmentOverrides: null,
                writeSingleDimension: writeSingleDimension,
                writeSegment: writeSegment);
        }

        /// <summary>
        /// Pure-managed dispatcher resolving per-segment text overrides from <paramref name="defaultOverrides"/>
        /// overlaid with optional <paramref name="segmentOverrides"/> (<c>extensions.segment_texts</c>).
        /// Out-of-range segment indices are safely ignored; missing/empty fields resolve to <c>""</c> so stale
        /// Revit overrides are cleared on update. Never invokes <paramref name="writeSingleDimension"/> when
        /// <paramref name="numberOfSegments"/> &gt;= 2.
        /// </summary>
        public static void DispatchDimensionTextOverrides(
            int numberOfSegments,
            DimensionTextOverrides defaultOverrides,
            IReadOnlyDictionary<int, DimensionSegmentTextPatch> segmentOverrides,
            Action<DimensionTextOverrides> writeSingleDimension,
            Action<int, DimensionTextOverrides> writeSegment)
        {
            if (ShouldWriteTextOverridesPerSegment(numberOfSegments))
            {
                for (int i = 0; i < numberOfSegments; i++)
                {
                    var effective = ResolveDimensionSegmentOverrides(defaultOverrides, segmentOverrides, i);
                    writeSegment?.Invoke(i, effective);
                }
            }
            else
            {
                var effective = ResolveDimensionSegmentOverrides(defaultOverrides, segmentOverrides, 0);
                writeSingleDimension?.Invoke(effective);
            }
        }

        /// <summary>
        /// Returns <c>true</c> when the live Revit dimension's text overrides differ from the resolved IR
        /// defaults + <c>extensions.segment_texts</c> (used because <c>extensions</c> is excluded from canonical
        /// <c>content_hash</c>).
        /// </summary>
        public static bool DimensionTextOverridesDiffer(
            int numberOfSegments,
            DimensionTextOverrides defaultOverrides,
            IReadOnlyDictionary<int, DimensionSegmentTextPatch> segmentOverrides,
            DimensionTextOverrides? liveSingleOverrides,
            IReadOnlyList<DimensionTextOverrides> liveSegmentOverrides)
        {
            if (ShouldWriteTextOverridesPerSegment(numberOfSegments))
            {
                if (liveSegmentOverrides == null || liveSegmentOverrides.Count != numberOfSegments)
                    return true;
                for (int i = 0; i < numberOfSegments; i++)
                {
                    var expected = ResolveDimensionSegmentOverrides(defaultOverrides, segmentOverrides, i);
                    if (!expected.Equals(liveSegmentOverrides[i]))
                        return true;
                }
                return false;
            }

            if (!liveSingleOverrides.HasValue)
                return false;
            var expectedSingle = ResolveDimensionSegmentOverrides(defaultOverrides, segmentOverrides, 0);
            return !expectedSingle.Equals(liveSingleOverrides.Value);
        }

        /// <summary>
        /// Formats pulled multi-segment Revit <see cref="DimensionTextOverrides"/> into IR top-level fields
        /// and optional <c>extensions.segment_texts</c> entries:
        /// <list type="bullet">
        /// <item><description>When all segments share identical values, returns those values in <c>TopLevel</c>
        /// and <c>null</c> for <c>SegmentTexts</c>.</description></item>
        /// <item><description>When segments differ, keeps <c>TopLevel</c> as all <c>""</c> and returns a
        /// <c>SegmentTexts</c> list with one entry per non-empty segment containing <c>segment</c> plus only
        /// its non-empty override fields (lossless round-trip with <c>bimmux-bimcraft</c>).</description></item>
        /// </list>
        /// </summary>
        public static (DimensionTextOverrides TopLevel, List<Dictionary<string, object>> SegmentTexts) FormatPulledDimensionTextOverrides(
            IReadOnlyList<DimensionTextOverrides> segmentOverrides)
        {
            var empty = new DimensionTextOverrides(string.Empty, string.Empty, string.Empty, string.Empty, string.Empty);
            if (segmentOverrides == null || segmentOverrides.Count == 0)
                return (empty, null);

            var first = segmentOverrides[0];
            bool allIdentical = true;
            for (int i = 1; i < segmentOverrides.Count; i++)
            {
                if (!first.Equals(segmentOverrides[i]))
                {
                    allIdentical = false;
                    break;
                }
            }

            if (allIdentical)
                return (first, null);

            var segmentTexts = new List<Dictionary<string, object>>();
            for (int i = 0; i < segmentOverrides.Count; i++)
            {
                var ov = segmentOverrides[i];
                if (ov.IsEmpty)
                    continue;

                var entry = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["segment"] = i
                };
                if (!string.IsNullOrEmpty(ov.Prefix)) entry["prefix"] = ov.Prefix;
                if (!string.IsNullOrEmpty(ov.Suffix)) entry["suffix"] = ov.Suffix;
                if (!string.IsNullOrEmpty(ov.Above)) entry["above"] = ov.Above;
                if (!string.IsNullOrEmpty(ov.Below)) entry["below"] = ov.Below;
                if (!string.IsNullOrEmpty(ov.ValueOverride)) entry["replace"] = ov.ValueOverride;
                segmentTexts.Add(entry);
            }

            return (empty, segmentTexts.Count > 0 ? segmentTexts : null);
        }

        /// <summary>
        /// Compares Revit's post-apply measured dimension segment values (in IR units) against IR
        /// <c>measured[]</c> and returns structured <c>DRAWING_DIMENSION_DRIFT</c> warnings for any
        /// segment whose absolute difference exceeds <paramref name="toleranceMm"/> (default 1.0 mm)
        /// or when segment counts diverge.
        /// </summary>
        public static List<Dictionary<string, object>> CheckDimensionMeasuredDrift(
            string syncKey,
            IReadOnlyList<double> expectedMeasuredIr,
            IReadOnlyList<double> actualMeasuredIr,
            double irUnitToMm,
            double toleranceMm = DimensionDriftToleranceMm)
        {
            var warnings = new List<Dictionary<string, object>>();
            if (expectedMeasuredIr == null || expectedMeasuredIr.Count == 0)
                return warnings;

            if (actualMeasuredIr == null || actualMeasuredIr.Count == 0)
            {
                warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_DIMENSION_DRIFT",
                    ["sync_key"] = syncKey ?? string.Empty,
                    ["expected_segments"] = expectedMeasuredIr.Count,
                    ["actual_segments"] = 0,
                    ["message"] = $"Dimension '{syncKey}' expected {expectedMeasuredIr.Count} measured segment(s), but Revit reported 0 measured values."
                });
                return warnings;
            }

            if (expectedMeasuredIr.Count != actualMeasuredIr.Count)
            {
                warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_DIMENSION_DRIFT",
                    ["sync_key"] = syncKey ?? string.Empty,
                    ["expected_segments"] = expectedMeasuredIr.Count,
                    ["actual_segments"] = actualMeasuredIr.Count,
                    ["message"] = $"Dimension '{syncKey}' segment count mismatch: IR measured has {expectedMeasuredIr.Count} segment(s) vs Revit {actualMeasuredIr.Count}."
                });
            }

            int count = Math.Min(expectedMeasuredIr.Count, actualMeasuredIr.Count);
            for (int i = 0; i < count; i++)
            {
                double expectedMm = expectedMeasuredIr[i] * irUnitToMm;
                double actualMm = actualMeasuredIr[i] * irUnitToMm;
                double driftMm = Math.Abs(actualMm - expectedMm);
                if (driftMm > toleranceMm)
                {
                    warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_DIMENSION_DRIFT",
                        ["sync_key"] = syncKey ?? string.Empty,
                        ["segment_index"] = i,
                        ["expected_mm"] = Math.Round(expectedMm, 3),
                        ["actual_mm"] = Math.Round(actualMm, 3),
                        ["drift_mm"] = Math.Round(driftMm, 3),
                        ["message"] = $"Dimension '{syncKey}' segment {i} drifted by {driftMm:F2} mm (expected {expectedMm:F2} mm, Revit measured {actualMm:F2} mm)."
                    });
                }
            }

            return warnings;
        }

        /// <summary>
        /// Projects optional spot leader <paramref name="bendFt"/> and <paramref name="endFt"/> onto the plane
        /// passing through <paramref name="originFt"/> perpendicular to <paramref name="viewNormal"/>, and guarantees
        /// Revit's non-coincidence invariant (<c>origin != bend</c>, <c>bend != end</c>, <c>origin != end</c>)
        /// even when <c>hasLeader == false</c> so <c>NewSpotElevation</c>/<c>NewSpotCoordinate</c> never throws.
        /// </summary>
        public static (bool HasLeader, Vec3 BendFt, Vec3 EndFt) ComputeSpotLeaderGeometry(
            Vec3 originFt,
            Vec3? bendFt,
            Vec3? endFt,
            Vec3 viewRight,
            Vec3 viewUp,
            Vec3 viewNormal,
            double minStepFt)
        {
            Vec3 n = viewNormal.Normalize();
            Vec3 r = viewRight.Normalize();
            Vec3 u = viewUp.Normalize();
            double step = Math.Max(minStepFt, 0.25); // >= ~76 mm default synthetic shoulder

            Vec3 ProjectToOriginPlane(Vec3 p)
            {
                double d = p.Sub(originFt).Dot(n);
                return p.Sub(n.Scale(d));
            }

            bool hasExplicitLeader = false;
            Vec3 rawBend = originFt;
            Vec3 rawEnd = originFt;

            if (endFt.HasValue)
            {
                rawEnd = ProjectToOriginPlane(endFt.Value);
                if (rawEnd.DistanceTo(originFt) > minStepFt)
                    hasExplicitLeader = true;
            }

            if (bendFt.HasValue)
            {
                rawBend = ProjectToOriginPlane(bendFt.Value);
                if (rawBend.DistanceTo(originFt) > minStepFt)
                    hasExplicitLeader = true;
            }

            if (!hasExplicitLeader)
            {
                Vec3 synthBend = originFt.Add(r.Scale(step)).Add(u.Scale(step));
                Vec3 synthEnd = synthBend.Add(r.Scale(step));
                return (false, synthBend, synthEnd);
            }

            // Ensure distinct bend and end points when leader is enabled (and guarantee origin != end even if bend == origin - r*step)
            Vec3 finalEnd;
            if (endFt.HasValue && rawEnd.DistanceTo(originFt) > minStepFt)
            {
                finalEnd = rawEnd;
            }
            else
            {
                finalEnd = rawBend.Add(r.Scale(step));
                if (finalEnd.DistanceTo(originFt) <= minStepFt)
                    finalEnd = rawBend.Sub(r.Scale(step));
                if (finalEnd.DistanceTo(originFt) <= minStepFt || finalEnd.DistanceTo(rawBend) <= minStepFt)
                    finalEnd = rawBend.Add(u.Scale(step));
            }

            Vec3 finalBend;
            if (bendFt.HasValue && rawBend.DistanceTo(originFt) > minStepFt && rawBend.DistanceTo(finalEnd) > minStepFt)
            {
                finalBend = rawBend;
            }
            else
            {
                // Place elbow halfway along origin -> end, slightly shifted if needed
                finalBend = originFt.Add(finalEnd.Sub(originFt).Scale(0.5));
                if (finalBend.DistanceTo(originFt) <= minStepFt || finalBend.DistanceTo(finalEnd) <= minStepFt)
                {
                    finalBend = originFt.Add(r.Scale(step)).Add(u.Scale(step));
                    if (finalEnd.DistanceTo(finalBend) <= minStepFt || finalEnd.DistanceTo(originFt) <= minStepFt)
                        finalEnd = finalBend.Add(r.Scale(step));
                }
            }

            return (true, finalBend, finalEnd);
        }

        /// <summary>
        /// Compares expected IR tag text (<c>measured_text</c>) against Revit's live <c>TagText</c>.
        /// Returns <c>true</c> when <paramref name="expectedText"/> is non-empty and differs from
        /// <paramref name="actualText"/> after trimming whitespace.
        /// </summary>
        public static bool CheckTagTextDrift(string expectedText, string actualText)
        {
            if (string.IsNullOrWhiteSpace(expectedText))
                return false;
            string exp = expectedText.Trim();
            string act = (actualText ?? string.Empty).Trim();
            return !string.Equals(exp, act, StringComparison.Ordinal);
        }

        /// <summary>
        /// Builds a structured <c>DRAWING_TAG_TEXT_DRIFT</c> warning dictionary when
        /// <see cref="CheckTagTextDrift"/> reports drift; otherwise returns <c>null</c>.
        /// </summary>
        public static Dictionary<string, object> BuildTagTextDriftWarning(
            string syncKey,
            string expectedText,
            string actualText,
            string field,
            string tagFamily)
        {
            if (!CheckTagTextDrift(expectedText, actualText))
                return null;

            string exp = expectedText.Trim();
            string act = (actualText ?? string.Empty).Trim();
            string trimmedField = string.IsNullOrWhiteSpace(field) ? null : field.Trim();
            string trimmedFamily = string.IsNullOrWhiteSpace(tagFamily) ? null : tagFamily.Trim();
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "drawings",
                ["severity"] = "warning",
                ["code"] = "DRAWING_TAG_TEXT_DRIFT",
                ["sync_key"] = syncKey ?? string.Empty,
                ["expected"] = exp,
                ["actual"] = act,
                ["field"] = trimmedField,
                ["tag_family"] = trimmedFamily,
                ["message"] = $"Tag '{syncKey}' displays '{act}' in Revit (family '{trimmedFamily ?? "unknown"}') instead of expected '{exp}'" +
                              (trimmedField != null ? $" for field '{trimmedField}'." : ".")
            };
        }

        /// <summary>
        /// Builds a deterministic signature string capturing a dimension's view, kind, orientation, and refs[]
        /// so subsequent applies can distinguish refs changes (recreate) from witness-line / text-only updates (in-place).
        /// </summary>
        public static string BuildDimensionRefsSignature(
            string viewKey,
            string dimKind,
            string orient,
            IList<object> refsList)
        {
            var payload = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["view_key"] = viewKey ?? string.Empty,
                ["dim_kind"] = (dimKind ?? string.Empty).Trim().ToLowerInvariant(),
                ["orient"] = (orient ?? string.Empty).Trim().ToLowerInvariant(),
                ["refs"] = refsList ?? new List<object>()
            };
            return "dim:" + JsonCodec.Serialize(payload);
        }
    }

    internal static partial class BimBuilder
    {
        internal static readonly HashSet<string> AssociativeItemKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "tag",
            "spot",
            "dimension"
        };

        internal static bool IsAssociativeItemKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && AssociativeItemKinds.Contains(kind.Trim());
        }

        private static Element ResolveDrawingTargetElement(
            BimBuildContext b,
            Dictionary<string, TrackRecord> tracked,
            string targetKey)
        {
            if (string.IsNullOrWhiteSpace(targetKey))
                return null;

            string key = targetKey.Trim();
            if (b.ElementsBySyncKey.TryGetValue(key, out var elem) && elem != null && elem.IsValidObject && b.Doc.GetElement(elem.Id) != null)
                return elem;

            if (tracked != null)
            {
                if (tracked.TryGetValue(key, out var rec) && rec?.Element != null && rec.Element.IsValidObject && b.Doc.GetElement(rec.Element.Id) != null)
                    return rec.Element;

                // Multi-segment detail_line stored as <key>#0
                if (tracked.TryGetValue(ViewCoordProjector.BuildSubKey(key, 0), out var subRec) &&
                    subRec?.Element != null && subRec.Element.IsValidObject && b.Doc.GetElement(subRec.Element.Id) != null)
                {
                    return subRec.Element;
                }
            }

            return null;
        }

        // ------------------------------------------------------------------
        // Tags (kind: "tag") -> RoomTag, AreaTag, IndependentTag
        // ------------------------------------------------------------------

        internal static DrawingItemApplyResult UpsertTagItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash,
            bool forceRecreate)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string targetKey = JsonCodec.GetString(itemObj, "target_key", string.Empty)?.Trim() ?? string.Empty;

            if (!itemObj.TryGetValue("at", out var atRaw) || !TryReadPoint2(atRaw, out double atU, out double atV))
                throw new BimmuxException("INVALID_DRAWING", $"tag '{syncKey}' requires valid 'at' [x, y].", syncKey: syncKey, field: "at");

            var hostElem = ResolveDrawingTargetElement(b, tracked, targetKey);
            if (hostElem == null)
            {
                throw new BimmuxException(
                    "DRAWING_REF_UNRESOLVED",
                    $"tag '{syncKey}' could not resolve target_key '{targetKey}' to a live Revit element.",
                    hint: "Ensure the tagged host element exists in elements[] or drawings.items[] and succeeded before associative annotations.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "target_key");
            }

            bool hasLeader = JsonCodec.GetBool(itemObj, "leader", false);
            XYZ headXyz = frame.ProjectPoint(atU, atV, b.Ctx);
            XYZ hostCenterXyz = null;
            if (itemObj.TryGetValue("host_center", out var hcRaw) && hcRaw != null && TryReadPoint2(hcRaw, out double hcU, out double hcV))
                hostCenterXyz = frame.ProjectPoint(hcU, hcV, b.Ctx);

            var tagTypeObj = JsonCodec.FindObject(itemObj, "tag_type");
            string reqFamilyName = JsonCodec.GetString(tagTypeObj, "family_name")?.Trim();
            string reqTypeName = JsonCodec.GetString(tagTypeObj, "type_name")?.Trim();

            tracked.TryGetValue(syncKey, out var existingRec);
            Element existingElem = existingRec?.Element != null && existingRec.Element.IsValidObject && doc.GetElement(existingRec.Element.Id) != null
                ? existingRec.Element
                : null;

            bool canUpdateInPlace = !forceRecreate &&
                existingElem != null &&
                existingElem.OwnerViewId == frame.View.Id &&
                DoesExistingTagMatchHost(existingElem, hostElem);

            Element finalTag;
            string action;

            if (hostElem is Room room)
            {
                RoomTag rt;
                if (canUpdateInPlace && existingElem is RoomTag liveRt)
                {
                    rt = liveRt;
                    action = "updated_in_place";
                }
                else
                {
                    bool hadExisting = existingElem != null;
                    if (hadExisting)
                        doc.Delete(existingElem.Id);
                    rt = doc.Create.NewRoomTag(new LinkElementId(room.Id), new UV(headXyz.X, headXyz.Y), frame.View.Id);
                    action = hadExisting ? "recreated" : "created";
                }

                ApplySpatialTagTypeIfRequested(b, rt, BuiltInCategory.OST_RoomTags, reqFamilyName, reqTypeName, syncKey);
                ApplySpatialTagPositionAndLeader(doc, rt, headXyz, hostCenterXyz, hasLeader);
                finalTag = rt;
            }
            else if (hostElem is Area area)
            {
                if (!(frame.View is ViewPlan vp))
                {
                    throw new BimmuxException(
                        "DRAWING_INVALID_VIEW",
                        $"Area tag '{syncKey}' requires a plan view (got view kind '{frame.Kind}').",
                        syncKey: syncKey,
                        field: "view_key");
                }

                AreaTag atag;
                if (canUpdateInPlace && existingElem is AreaTag liveAt)
                {
                    atag = liveAt;
                    action = "updated_in_place";
                }
                else
                {
                    bool hadExisting = existingElem != null;
                    if (hadExisting)
                        doc.Delete(existingElem.Id);
                    atag = doc.Create.NewAreaTag(vp, area, new UV(headXyz.X, headXyz.Y));
                    action = hadExisting ? "recreated" : "created";
                }

                ApplySpatialTagTypeIfRequested(b, atag, BuiltInCategory.OST_AreaTags, reqFamilyName, reqTypeName, syncKey);
                ApplySpatialTagPositionAndLeader(doc, atag, headXyz, hostCenterXyz, hasLeader);
                finalTag = atag;
            }
            else
            {
                ElementId tagSymbolId = ResolveIndependentTagSymbolId(b, hostElem, reqFamilyName, reqTypeName, syncKey);
                var refToTag = new Reference(hostElem);

                IndependentTag tag;
                if (canUpdateInPlace && existingElem is IndependentTag liveTag)
                {
                    tag = liveTag;
                    if (tagSymbolId != ElementId.InvalidElementId && tag.GetTypeId() != tagSymbolId)
                        tag.ChangeTypeId(tagSymbolId);
                    action = "updated_in_place";
                }
                else
                {
                    bool hadExisting = existingElem != null;
                    if (hadExisting)
                        doc.Delete(existingElem.Id);
                    tag = IndependentTag.Create(
                        doc,
                        tagSymbolId,
                        frame.View.Id,
                        refToTag,
                        hasLeader,
                        TagOrientation.Horizontal,
                        headXyz);
                    action = hadExisting ? "recreated" : "created";
                }

                ApplyIndependentTagPositionAndLeader(doc, tag, refToTag, headXyz, hostCenterXyz, hasLeader);
                finalTag = tag;
            }

            // Post-apply TagText drift verification (P3) + persist expected_text/field metadata for R6 QA
            string expectedTagText = JsonCodec.GetString(itemObj, "measured_text");
            string tagFieldName = JsonCodec.GetString(itemObj, "field");
            if (!string.IsNullOrWhiteSpace(expectedTagText))
            {
                doc.Regenerate();
                string actualTagText = null;
                string actualTagFamily = null;

                if (finalTag is IndependentTag finalIndTag)
                {
                    try { actualTagText = finalIndTag.TagText; }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException) { actualTagText = null; }
                    actualTagFamily = (doc.GetElement(finalIndTag.GetTypeId()) as FamilySymbol)?.FamilyName;
                }
                else if (finalTag is RoomTag finalRoomTag)
                {
                    try { actualTagText = finalRoomTag.TagText; }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException) { actualTagText = null; }
                    actualTagFamily = finalRoomTag.RoomTagType?.FamilyName;
                }
                else if (finalTag is AreaTag finalAreaTag)
                {
                    try { actualTagText = finalAreaTag.TagText; }
                    catch (Autodesk.Revit.Exceptions.InvalidOperationException) { actualTagText = null; }
                    actualTagFamily = finalAreaTag.AreaTagType?.FamilyName;
                }

                var tagDriftWarn = AssociativeAnnotationHelpers.BuildTagTextDriftWarning(
                    syncKey, expectedTagText, actualTagText, tagFieldName, actualTagFamily);
                if (tagDriftWarn != null)
                    b.Warnings.Add(tagDriftWarn);
            }

            string tagFrameJson = string.Empty;
            if (!string.IsNullOrWhiteSpace(expectedTagText) || !string.IsNullOrWhiteSpace(tagFieldName))
            {
                var metaDict = new Dictionary<string, object>(StringComparer.Ordinal);
                if (!string.IsNullOrWhiteSpace(expectedTagText))
                    metaDict["expected_text"] = expectedTagText.Trim();
                if (!string.IsNullOrWhiteSpace(tagFieldName))
                    metaDict["field"] = tagFieldName.Trim();
                tagFrameJson = JsonCodec.Serialize(metaDict);
            }

            ElementTracker.Write(finalTag, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(finalTag, adopted: false, frameJson: tagFrameJson);

            var res = new DrawingItemApplyResult { Action = action };
            res.Elements.Add(finalTag);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        private static bool DoesExistingTagMatchHost(Element existingTag, Element hostElem)
        {
            if (existingTag is RoomTag rt && hostElem is Room r)
                return rt.Room != null && rt.Room.Id == r.Id;
            if (existingTag is AreaTag atag && hostElem is Area a)
                return atag.Area != null && atag.Area.Id == a.Id;
            if (existingTag is IndependentTag itag)
            {
                var taggedIds = itag.GetTaggedLocalElementIds();
                return taggedIds != null && taggedIds.Any(id => id == hostElem.Id);
            }
            return false;
        }

        private static void ApplySpatialTagTypeIfRequested(
            BimBuildContext b,
            SpatialElementTag tag,
            BuiltInCategory tagCat,
            string reqFamilyName,
            string reqTypeName,
            string syncKey)
        {
            if (string.IsNullOrEmpty(reqFamilyName) && string.IsNullOrEmpty(reqTypeName))
                return;

            var match = new FilteredElementCollector(b.Doc)
                .OfCategory(tagCat)
                .WhereElementIsElementType()
                .OfType<FamilySymbol>()
                .FirstOrDefault(fs =>
                    (string.IsNullOrEmpty(reqFamilyName) || string.Equals(fs.FamilyName, reqFamilyName, StringComparison.OrdinalIgnoreCase)) &&
                    (string.IsNullOrEmpty(reqTypeName) || string.Equals(fs.Name, reqTypeName, StringComparison.OrdinalIgnoreCase)));

            if (match != null)
            {
                if (!match.IsActive) match.Activate();
                if (tag.GetTypeId() != match.Id)
                    tag.ChangeTypeId(match.Id);
            }
            else
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_TAG_TYPE_MISSING",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Requested tag type '{reqFamilyName}:{reqTypeName}' is not loaded; using default category tag symbol."
                });
            }
        }

        private static void ApplySpatialTagPositionAndLeader(
            Document doc,
            SpatialElementTag tag,
            XYZ headXyz,
            XYZ hostCenterXyz,
            bool hasLeader)
        {
            tag.HasLeader = hasLeader;
            doc.Regenerate();
            tag.TagHeadPosition = headXyz;
            if (hasLeader && hostCenterXyz != null)
            {
                doc.Regenerate();
                bool canAssignEnd = true;
                if (tag is RoomTag rt && rt.Room != null)
                    canAssignEnd = rt.Room.IsPointInRoom(hostCenterXyz);

                if (canAssignEnd)
                {
                    try
                    {
                        tag.LeaderEnd = hostCenterXyz;
                    }
                    catch (Autodesk.Revit.Exceptions.ArgumentException)
                    {
                        // Point fell outside room/area boundary (e.g. L-shaped room or base offset); keep Revit's default in-boundary leader end
                    }
                }

                XYZ effectiveEnd = tag.LeaderEnd ?? hostCenterXyz;
                if (headXyz.DistanceTo(effectiveEnd) > 1e-4)
                {
                    tag.LeaderElbow = new XYZ(
                        0.5 * (headXyz.X + effectiveEnd.X),
                        0.5 * (headXyz.Y + effectiveEnd.Y),
                        0.5 * (headXyz.Z + effectiveEnd.Z));
                }
            }
        }

        private static void ApplyIndependentTagPositionAndLeader(
            Document doc,
            IndependentTag tag,
            Reference fallbackRef,
            XYZ headXyz,
            XYZ hostCenterXyz,
            bool hasLeader)
        {
            tag.HasLeader = hasLeader;
            if (hasLeader)
            {
                tag.LeaderEndCondition = hostCenterXyz != null ? LeaderEndCondition.Free : LeaderEndCondition.Attached;
            }
            doc.Regenerate();
            tag.TagHeadPosition = headXyz;

            if (hasLeader && hostCenterXyz != null && tag.LeaderEndCondition == LeaderEndCondition.Free)
            {
                var taggedRefs = tag.GetTaggedReferences();
                var liveRef = taggedRefs != null && taggedRefs.Count > 0 ? taggedRefs[0] : fallbackRef;
                if (liveRef != null)
                {
                    doc.Regenerate();
                    tag.SetLeaderEnd(liveRef, hostCenterXyz);
                    if (headXyz.DistanceTo(hostCenterXyz) > 1e-4)
                    {
                        var elbow = new XYZ(
                            0.5 * (headXyz.X + hostCenterXyz.X),
                            0.5 * (headXyz.Y + hostCenterXyz.Y),
                            0.5 * (headXyz.Z + hostCenterXyz.Z));
                        tag.SetLeaderElbow(liveRef, elbow);
                    }
                }
            }
        }

        private static BuiltInCategory MapHostCategoryToTagCategory(Element hostElem)
        {
            if (hostElem?.Category == null)
                return BuiltInCategory.OST_MultiCategoryTags;

            long catVal = hostElem.Category.Id.Value;
            if (catVal == (long)BuiltInCategory.OST_Walls) return BuiltInCategory.OST_WallTags;
            if (catVal == (long)BuiltInCategory.OST_Doors) return BuiltInCategory.OST_DoorTags;
            if (catVal == (long)BuiltInCategory.OST_Windows) return BuiltInCategory.OST_WindowTags;
            if (catVal == (long)BuiltInCategory.OST_Floors) return BuiltInCategory.OST_FloorTags;
            if (catVal == (long)BuiltInCategory.OST_Roofs) return BuiltInCategory.OST_RoofTags;
            if (catVal == (long)BuiltInCategory.OST_Ceilings) return BuiltInCategory.OST_CeilingTags;
            if (catVal == (long)BuiltInCategory.OST_StructuralColumns) return BuiltInCategory.OST_StructuralColumnTags;
            if (catVal == (long)BuiltInCategory.OST_Columns) return BuiltInCategory.OST_StructuralColumnTags;
            if (catVal == (long)BuiltInCategory.OST_StructuralFraming) return BuiltInCategory.OST_StructuralFramingTags;
            if (catVal == (long)BuiltInCategory.OST_Furniture) return BuiltInCategory.OST_FurnitureTags;
            if (catVal == (long)BuiltInCategory.OST_GenericModel) return BuiltInCategory.OST_GenericModelTags;
            if (catVal == (long)BuiltInCategory.OST_Casework) return BuiltInCategory.OST_CaseworkTags;
            if (catVal == (long)BuiltInCategory.OST_PlumbingFixtures) return BuiltInCategory.OST_PlumbingFixtureTags;
            if (catVal == (long)BuiltInCategory.OST_MechanicalEquipment) return BuiltInCategory.OST_MechanicalEquipmentTags;
            if (catVal == (long)BuiltInCategory.OST_ElectricalEquipment) return BuiltInCategory.OST_ElectricalEquipmentTags;
            if (catVal == (long)BuiltInCategory.OST_ElectricalFixtures) return BuiltInCategory.OST_ElectricalFixtureTags;
            if (catVal == (long)BuiltInCategory.OST_LightingFixtures) return BuiltInCategory.OST_LightingFixtureTags;
            if (catVal == (long)BuiltInCategory.OST_SpecialityEquipment) return BuiltInCategory.OST_SpecialityEquipmentTags;
            if (catVal == (long)BuiltInCategory.OST_PipeCurves) return BuiltInCategory.OST_PipeTags;
            if (catVal == (long)BuiltInCategory.OST_DuctCurves) return BuiltInCategory.OST_DuctTags;
            if (catVal == (long)BuiltInCategory.OST_CableTray) return BuiltInCategory.OST_CableTrayTags;
            if (catVal == (long)BuiltInCategory.OST_Conduit) return BuiltInCategory.OST_ConduitTags;
            if (catVal == (long)BuiltInCategory.OST_Stairs) return BuiltInCategory.OST_StairsTags;
            if (catVal == (long)BuiltInCategory.OST_StairsRailing) return BuiltInCategory.OST_StairsRailingTags;
            if (catVal == (long)BuiltInCategory.OST_CurtainWallPanels) return BuiltInCategory.OST_CurtainWallPanelTags;
            if (catVal == (long)BuiltInCategory.OST_CurtainWallMullions) return BuiltInCategory.OST_CurtainWallMullionTags;
            return BuiltInCategory.OST_MultiCategoryTags;
        }

        private static ElementId ResolveIndependentTagSymbolId(
            BimBuildContext b,
            Element hostElem,
            string reqFamilyName,
            string reqTypeName,
            string syncKey)
        {
            var doc = b.Doc;
            var tagBic = MapHostCategoryToTagCategory(hostElem);

            // 1. Try explicit tag_type match in category tags, then multi-category tags
            if (!string.IsNullOrEmpty(reqFamilyName) || !string.IsNullOrEmpty(reqTypeName))
            {
                var explicitMatch = FindLoadedTagSymbol(doc, tagBic, reqFamilyName, reqTypeName)
                    ?? (tagBic != BuiltInCategory.OST_MultiCategoryTags
                        ? FindLoadedTagSymbol(doc, BuiltInCategory.OST_MultiCategoryTags, reqFamilyName, reqTypeName)
                        : null);
                if (explicitMatch != null)
                {
                    if (!explicitMatch.IsActive) explicitMatch.Activate();
                    return explicitMatch.Id;
                }

                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_TAG_TYPE_MISSING",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Requested tag family/type '{reqFamilyName}:{reqTypeName}' is not loaded; falling back to default category tag symbol."
                });
            }

            // 2. Category default tag family symbol
            var defaultId = doc.GetDefaultFamilyTypeId(new ElementId(tagBic));
            if (defaultId != null && defaultId != ElementId.InvalidElementId && doc.GetElement(defaultId) is FamilySymbol defSym)
            {
                if (!defSym.IsActive) defSym.Activate();
                return defSym.Id;
            }

            var anyCatTag = FindLoadedTagSymbol(doc, tagBic, null, null);
            if (anyCatTag != null)
            {
                if (!anyCatTag.IsActive) anyCatTag.Activate();
                return anyCatTag.Id;
            }

            // 3. Multi-category tag fallback
            if (tagBic != BuiltInCategory.OST_MultiCategoryTags)
            {
                var mcDefaultId = doc.GetDefaultFamilyTypeId(new ElementId(BuiltInCategory.OST_MultiCategoryTags));
                if (mcDefaultId != null && mcDefaultId != ElementId.InvalidElementId && doc.GetElement(mcDefaultId) is FamilySymbol mcSym)
                {
                    if (!mcSym.IsActive) mcSym.Activate();
                    return mcSym.Id;
                }

                var anyMultiTag = FindLoadedTagSymbol(doc, BuiltInCategory.OST_MultiCategoryTags, null, null);
                if (anyMultiTag != null)
                {
                    if (!anyMultiTag.IsActive) anyMultiTag.Activate();
                    return anyMultiTag.Id;
                }
            }

            throw new BimmuxException(
                "MISSING_TYPE",
                $"No loaded tag symbol found for tag '{syncKey}' (host category '{hostElem?.Category?.Name ?? "unknown"}', tag category '{tagBic}').",
                hint: "Load a tag family for this category (or a Multi-Category Tag family) into the Revit project.",
                retryable: false,
                syncKey: syncKey,
                field: "tag_type");
        }

        private static FamilySymbol FindLoadedTagSymbol(
            Document doc,
            BuiltInCategory tagBic,
            string familyName,
            string typeName)
        {
            return new FilteredElementCollector(doc)
                .OfCategory(tagBic)
                .OfClass(typeof(FamilySymbol))
                .Cast<FamilySymbol>()
                .FirstOrDefault(fs =>
                    (string.IsNullOrEmpty(familyName) || string.Equals(fs.FamilyName, familyName, StringComparison.OrdinalIgnoreCase)) &&
                    (string.IsNullOrEmpty(typeName) || string.Equals(fs.Name, typeName, StringComparison.OrdinalIgnoreCase)));
        }

        // ------------------------------------------------------------------
        // Spots (kind: "spot") -> SpotDimension (elevation, coordinate, slope)
        // ------------------------------------------------------------------

        internal static DrawingItemApplyResult UpsertSpotItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash,
            bool forceRecreate)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string spotKind = (JsonCodec.GetString(itemObj, "spot_kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();

            if (!itemObj.TryGetValue("at", out var atRaw) || !TryReadPoint2(atRaw, out double atU, out double atV))
                throw new BimmuxException("INVALID_DRAWING", $"spot '{syncKey}' requires valid 'at' [x, y].", syncKey: syncKey, field: "at");

            if (spotKind == "slope")
            {
                throw new BimmuxException(
                    "DRAWING_UNSUPPORTED",
                    $"Spot slope '{syncKey}' cannot be created via the Revit API (Autodesk Revit does not expose NewSpotSlope; spot elevation and spot coordinate are supported).",
                    hint: "Create spot slopes manually in Revit or pull existing spot slopes via 'bimmux pull --drawings'.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "spot_kind");
            }

            if (spotKind != "elevation" && spotKind != "coordinate")
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"spot '{syncKey}' has invalid spot_kind '{spotKind}' (expected elevation, coordinate, or slope).",
                    syncKey: syncKey,
                    field: "spot_kind");
            }

            if (spotKind == "coordinate" && !AssociativeAnnotationHelpers.IsSpotCoordinateAllowedInViewKind(frame.Kind))
            {
                throw new BimmuxException(
                    "DRAWING_SPOT_INVALID_VIEW",
                    $"Spot coordinate '{syncKey}' cannot be placed in view kind '{frame.Kind}' (Revit allows Spot Coordinates only in plan and 3D views).",
                    hint: "Place coordinate spots in a floor_plan or ceiling_plan view rather than a section or elevation.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "view_key");
            }

            string targetKey = JsonCodec.GetString(itemObj, "target_key")?.Trim();
            Element hostElem = null;
            if (!string.IsNullOrEmpty(targetKey))
            {
                hostElem = ResolveDrawingTargetElement(b, tracked, targetKey);
                if (hostElem == null)
                {
                    throw new BimmuxException(
                        "DRAWING_REF_UNRESOLVED",
                        $"spot '{syncKey}' could not resolve target_key '{targetKey}' to a live Revit element.",
                        syncKey: syncKey,
                        field: "target_key");
                }
            }

            Reference faceRef = DimensionReferenceResolver.FindHostFaceReferenceAtPoint(
                doc, frame, b.Ctx, hostElem, (atU, atV), out XYZ originFt);
            if (faceRef == null)
            {
                throw new BimmuxException(
                    "DRAWING_REF_UNRESOLVED",
                    $"spot '{syncKey}' could not find a host face reference at [{atU}, {atV}] in view '{frame.View.Name}'.",
                    hint: "Verify that target_key points to a visible host element covering the spot point.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "at");
            }

            Vec3? bendVec = null;
            if (itemObj.TryGetValue("bend", out var bendRaw) && bendRaw != null && TryReadPoint2(bendRaw, out double bU, out double bV))
            {
                XYZ bPt = frame.ProjectPoint(bU, bV, b.Ctx);
                bendVec = new Vec3(bPt.X, bPt.Y, bPt.Z);
            }

            Vec3? endVec = null;
            if (itemObj.TryGetValue("end", out var endRaw) && endRaw != null && TryReadPoint2(endRaw, out double eU, out double eV))
            {
                XYZ ePt = frame.ProjectPoint(eU, eV, b.Ctx);
                endVec = new Vec3(ePt.X, ePt.Y, ePt.Z);
            }

            var vRight = frame.GetPlaneRight(b.Ctx);
            var vUp = frame.GetPlaneUp(b.Ctx);
            var vNorm = frame.GetPlaneNormal();

            var (hasLeader, bendRes, endRes) = AssociativeAnnotationHelpers.ComputeSpotLeaderGeometry(
                new Vec3(originFt.X, originFt.Y, originFt.Z),
                bendVec,
                endVec,
                new Vec3(vRight.X, vRight.Y, vRight.Z),
                new Vec3(vUp.X, vUp.Y, vUp.Z),
                new Vec3(vNorm.X, vNorm.Y, vNorm.Z),
                Math.Max(b.ShortCurveTol * 2.0, 10.0 * ViewCoordProjector.FeetPerMm));

            XYZ bendFt = new XYZ(bendRes.X, bendRes.Y, bendRes.Z);
            XYZ endFt = new XYZ(endRes.X, endRes.Y, endRes.Z);

            tracked.TryGetValue(syncKey, out var existingRec);
            bool hadExisting = existingRec?.Element != null && existingRec.Element.IsValidObject && doc.GetElement(existingRec.Element.Id) != null;
            if (hadExisting)
                doc.Delete(existingRec.Element.Id);

            SpotDimension spot;
            if (spotKind == "coordinate")
            {
                spot = doc.Create.NewSpotCoordinate(frame.View, faceRef, originFt, bendFt, endFt, originFt, hasLeader);
            }
            else
            {
                try
                {
                    spot = doc.Create.NewSpotElevation(frame.View, faceRef, originFt, bendFt, endFt, originFt, hasLeader);
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException) when (frame.IsSectionLike)
                {
                    // Vertical section/elevation fallback: retry on nearest horizontal/cut Edge.Reference
                    Reference edgeRef = DimensionReferenceResolver.FindHostFaceReferenceAtPoint(
                        doc, frame, b.Ctx, hostElem, (atU, atV), out XYZ edgeOriginFt, edgesOnly: true);
                    if (edgeRef == null)
                        throw;

                    var (edgeHasLeader, edgeBendRes, edgeEndRes) = AssociativeAnnotationHelpers.ComputeSpotLeaderGeometry(
                        new Vec3(edgeOriginFt.X, edgeOriginFt.Y, edgeOriginFt.Z),
                        bendVec,
                        endVec,
                        new Vec3(vRight.X, vRight.Y, vRight.Z),
                        new Vec3(vUp.X, vUp.Y, vUp.Z),
                        new Vec3(vNorm.X, vNorm.Y, vNorm.Z),
                        Math.Max(b.ShortCurveTol * 2.0, 10.0 * ViewCoordProjector.FeetPerMm));

                    spot = doc.Create.NewSpotElevation(
                        frame.View,
                        edgeRef,
                        edgeOriginFt,
                        new XYZ(edgeBendRes.X, edgeBendRes.Y, edgeBendRes.Z),
                        new XYZ(edgeEndRes.X, edgeEndRes.Y, edgeEndRes.Z),
                        edgeOriginFt,
                        edgeHasLeader);
                }
            }

            string reqTypeName = JsonCodec.GetString(itemObj, "type_name")?.Trim();
            if (!string.IsNullOrEmpty(reqTypeName))
            {
                var expectedStyle = spotKind == "coordinate"
                    ? DimensionStyleType.SpotCoordinate
                    : DimensionStyleType.SpotElevation;

                var spotType = new FilteredElementCollector(doc)
                    .OfClass(typeof(SpotDimensionType))
                    .Cast<SpotDimensionType>()
                    .FirstOrDefault(t =>
                        t.StyleType == expectedStyle &&
                        string.Equals(t.Name, reqTypeName, StringComparison.OrdinalIgnoreCase));

                if (spotType != null)
                {
                    if (spot.GetTypeId() != spotType.Id)
                        spot.ChangeTypeId(spotType.Id);
                }
                else
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_SPOT_TYPE_MISSING",
                        ["sync_key"] = syncKey,
                        ["message"] = $"SpotDimensionType '{reqTypeName}' for '{spotKind}' was not found; keeping default '{spot.DimensionType?.Name ?? string.Empty}'."
                    });
                }
            }

            ElementTracker.Write(spot, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(spot, adopted: false, frameJson: string.Empty);

            var res = new DrawingItemApplyResult { Action = hadExisting ? "recreated" : "created" };
            res.Elements.Add(spot);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        // ------------------------------------------------------------------
        // Linear & Aligned Dimensions (kind: "dimension")
        // ------------------------------------------------------------------

        internal static DrawingItemApplyResult UpsertDimensionItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash,
            bool forceRecreate)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string viewKey = JsonCodec.GetString(itemObj, "view_key", string.Empty)?.Trim() ?? string.Empty;
            string dimKind = (JsonCodec.GetString(itemObj, "dim_kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();

            if (!AssociativeAnnotationHelpers.IsSupportedDimensionKind(dimKind))
            {
                throw new BimmuxException(
                    "DRAWING_UNSUPPORTED",
                    $"Dimension kind '{dimKind}' is not supported in Phase 2a (supported: aligned, linear).",
                    hint: "Angular, radial, diameter, and arc_length dimensions are scheduled for Phase 3.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "dim_kind");
            }

            if (!itemObj.TryGetValue("line_at", out var laRaw) || !TryReadPoint2(laRaw, out double laU, out double laV))
                throw new BimmuxException("INVALID_DRAWING", $"dimension '{syncKey}' requires valid 'line_at' [x, y].", syncKey: syncKey, field: "line_at");

            var rawRefs = itemObj.TryGetValue("refs", out var rObj) ? rObj as IList<object> : null;
            if (rawRefs == null || rawRefs.Count < 2)
            {
                throw new BimmuxException(
                    "DRAWING_REF_UNRESOLVED",
                    $"dimension '{syncKey}' requires at least 2 references (got {rawRefs?.Count ?? 0}).",
                    syncKey: syncKey,
                    field: "refs");
            }

            string orient = JsonCodec.GetString(itemObj, "orient")?.Trim();
            var (overrides, segmentOverrides) = AssociativeAnnotationHelpers.ParseDimensionTextOverrides(itemObj);

            string reqTypeName = JsonCodec.GetString(itemObj, "type_name")?.Trim();
            DimensionType dimType = ResolveLinearDimensionType(b, reqTypeName, syncKey);
            XYZ lineAtXyz = frame.ProjectPoint(laU, laV, b.Ctx);
            string refsSig = AssociativeAnnotationHelpers.BuildDimensionRefsSignature(viewKey, dimKind, orient, rawRefs);

            // Check whether an existing tracked Dimension can be updated in-place (move witness line + text overrides)
            tracked.TryGetValue(syncKey, out var existingRec);
            Dimension existingDim = existingRec?.Element as Dimension;
            if (existingDim != null && (!existingDim.IsValidObject || doc.GetElement(existingDim.Id) == null))
                existingDim = null;

            bool canUpdateInPlace = false;
            if (!forceRecreate && existingDim != null && existingDim.OwnerViewId == frame.View.Id)
            {
                var priorMeta = ElementTracker.TryReadDrawingMeta(existingDim);
                if (existingDim.References != null &&
                    existingDim.References.Size == rawRefs.Count &&
                    string.Equals(priorMeta?.FrameJson, refsSig, StringComparison.Ordinal))
                {
                    canUpdateInPlace = true;
                }
            }

            Dimension dim;
            string action;

            if (canUpdateInPlace)
            {
                dim = existingDim;
                if (dimType != null && dim.GetTypeId() != dimType.Id)
                    dim.ChangeTypeId(dimType.Id);

                // Move dimension witness line in-place when only line_at shifted
                // Never read dim.Origin on multi-segment dimensions (NumberOfSegments > 0 throws InvalidOperationException)
                if (dim.Curve is Line existingLine)
                {
                    XYZ curOrigin = AssociativeAnnotationHelpers.ResolveDimensionOrigin(
                        dim.NumberOfSegments,
                        getSingleOrigin: () => dim.Origin,
                        getFirstSegmentOrigin: () => dim.Segments?.get_Item(0)?.Origin,
                        getCurveOrigin: () => existingLine.Origin);
                    XYZ dir = existingLine.Direction.Normalize();
                    XYZ delta = lineAtXyz - curOrigin;
                    // Remove component along the dimension line and along view normal
                    XYZ viewNorm = frame.GetPlaneNormal().Normalize();
                    delta -= dir * delta.DotProduct(dir);
                    delta -= viewNorm * delta.DotProduct(viewNorm);
                    if (delta.GetLength() > b.ShortCurveTol)
                        ElementTransformUtils.MoveElement(doc, dim.Id, delta);
                }

                ApplyDimensionTextOverrides(dim, overrides, segmentOverrides);
                action = "updated_in_place";
            }
            else
            {
                // Compute dimension line direction from orient + hints
                var parsedHints = new List<(bool IsLine, (double U, double V) A, (double U, double V) B)>();
                foreach (var item in rawRefs)
                {
                    if (item is Dictionary<string, object> rd &&
                        DimensionReferenceResolver.TryParseDimRefHint(rd, out bool isLine, out var p0, out var p1))
                    {
                        parsedHints.Add((isLine, p0, p1));
                    }
                }

                var (du, dv) = DimensionReferenceScoring.ComputeDimensionDirection2D(dimKind, orient, parsedHints);
                XYZ planeRight = frame.GetPlaneRight(b.Ctx);
                XYZ planeUp = frame.GetPlaneUp(b.Ctx);
                XYZ dimDir = (planeRight * du + planeUp * dv).Normalize();

                var refArray = new ReferenceArray();
                for (int i = 0; i < rawRefs.Count; i++)
                {
                    if (!(rawRefs[i] is Dictionary<string, object> refDict))
                    {
                        throw new BimmuxException(
                            "DRAWING_REF_UNRESOLVED",
                            $"dimension '{syncKey}' refs[{i}] is not a valid object.",
                            syncKey: syncKey,
                            field: $"refs[{i}]");
                    }

                    string targetKey = JsonCodec.GetString(refDict, "target_key", string.Empty)?.Trim() ?? string.Empty;
                    Element targetEl = ResolveDrawingTargetElement(b, tracked, targetKey);
                    if (targetEl == null)
                    {
                        throw new BimmuxException(
                            "DRAWING_REF_UNRESOLVED",
                            $"dimension '{syncKey}' refs[{i}] could not resolve target_key '{targetKey}' to a live Revit element.",
                            hint: "Ensure all dimensioned elements exist in elements[] or drawings.items[] and succeeded before dimensions run.",
                            retryable: false,
                            syncKey: syncKey,
                            field: $"refs[{i}].target_key");
                    }

                    Reference resolvedRef = DimensionReferenceResolver.ResolveDimRef(
                        doc, frame, b.Ctx, targetEl, refDict, dimDir);
                    if (resolvedRef == null)
                    {
                        string anchorFace = JsonCodec.GetString(JsonCodec.FindObject(refDict, "anchor"), "face", "centre");
                        throw new BimmuxException(
                            "DRAWING_REF_UNRESOLVED",
                            $"dimension '{syncKey}' refs[{i}] could not resolve anchor '{anchorFace}' on target '{targetKey}'.",
                            hint: "Verify the element is visible in this view and has planar/curve geometry for the requested anchor face.",
                            retryable: false,
                            syncKey: syncKey,
                            field: $"refs[{i}].anchor");
                    }

                    refArray.Append(resolvedRef);
                }

                if (refArray.Size < 2)
                {
                    throw new BimmuxException(
                        "DRAWING_REF_UNRESOLVED",
                        $"dimension '{syncKey}' resolved fewer than 2 valid references ({refArray.Size}).",
                        syncKey: syncKey,
                        field: "refs");
                }

                bool hadExisting = existingDim != null;
                if (hadExisting)
                    doc.Delete(existingDim.Id);

                double halfSpanFt = 10.0; // bound line >= 20 ft for Revit NewDimension
                Line dimLine = Line.CreateBound(lineAtXyz - dimDir * halfSpanFt, lineAtXyz + dimDir * halfSpanFt);

                try
                {
                    dim = dimType != null
                        ? doc.Create.NewDimension(frame.View, dimLine, refArray, dimType)
                        : doc.Create.NewDimension(frame.View, dimLine, refArray);
                }
                catch (Autodesk.Revit.Exceptions.InvalidOperationException ioEx)
                {
                    throw new BimmuxException(
                        "DRAWING_REF_UNRESOLVED",
                        $"dimension '{syncKey}' could not be created from resolved references: {ioEx.Message}",
                        hint: "Ensure all dimension references are parallel and visible in the target view.",
                        retryable: false,
                        syncKey: syncKey,
                        field: "refs",
                        inner: ioEx);
                }
                catch (Autodesk.Revit.Exceptions.ArgumentException argEx)
                {
                    throw new BimmuxException(
                        "DRAWING_REF_UNRESOLVED",
                        $"dimension '{syncKey}' received invalid or non-parallel references: {argEx.Message}",
                        hint: "Ensure all dimension references are parallel and non-coincident in the target view.",
                        retryable: false,
                        syncKey: syncKey,
                        field: "refs",
                        inner: argEx);
                }

                if (dim == null)
                {
                    throw new BimmuxException(
                        "DRAWING_REF_UNRESOLVED",
                        $"Revit returned null creating dimension '{syncKey}'.",
                        syncKey: syncKey,
                        field: "refs");
                }

                // Never set dim.IsLocked or dim.AreSegmentsEqual (explicit non-goal — avoids fighting model solver)
                ApplyDimensionTextOverrides(dim, overrides, segmentOverrides);
                action = hadExisting ? "recreated" : "created";
            }

            // Post-apply measured[] verification against Revit's live values (> 1.0 mm emits DRAWING_DIMENSION_DRIFT)
            doc.Regenerate();
            VerifyDimensionMeasuredDrift(b, dim, itemObj, syncKey);

            ElementTracker.Write(dim, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(dim, adopted: false, frameJson: refsSig);

            var res = new DrawingItemApplyResult { Action = action };
            res.Elements.Add(dim);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        private static DimensionType ResolveLinearDimensionType(BimBuildContext b, string reqTypeName, string syncKey)
        {
            if (string.IsNullOrEmpty(reqTypeName))
                return null;

            var match = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(DimensionType))
                .Cast<DimensionType>()
                .FirstOrDefault(dt =>
                    dt.StyleType == DimensionStyleType.Linear &&
                    string.Equals(dt.Name, reqTypeName, StringComparison.OrdinalIgnoreCase));

            if (match != null)
                return match;

            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "drawings",
                ["severity"] = "warning",
                ["code"] = "DRAWING_DIM_TYPE_MISSING",
                ["sync_key"] = syncKey,
                ["message"] = $"Linear DimensionType '{reqTypeName}' was not found; using document default."
            });
            return null;
        }

        internal static bool NeedsDimensionTextOverrideUpdate(Dimension dim, Dictionary<string, object> itemObj)
        {
            if (dim == null || !dim.IsValidObject || itemObj == null)
                return false;

            var (defaults, segmentOverrides) = AssociativeAnnotationHelpers.ParseDimensionTextOverrides(itemObj);
            int numSegments = dim.NumberOfSegments;
            if (AssociativeAnnotationHelpers.ShouldWriteTextOverridesPerSegment(numSegments))
            {
                var segments = dim.Segments;
                var liveSegments = new List<DimensionTextOverrides>(numSegments);
                for (int i = 0; i < numSegments; i++)
                {
                    DimensionSegment seg = (segments != null && i < segments.Size) ? segments.get_Item(i) : null;
                    liveSegments.Add(seg != null
                        ? new DimensionTextOverrides(seg.Prefix, seg.Suffix, seg.Above, seg.Below, seg.ValueOverride)
                        : default);
                }
                return AssociativeAnnotationHelpers.DimensionTextOverridesDiffer(
                    numSegments, defaults, segmentOverrides, liveSingleOverrides: null, liveSegmentOverrides: liveSegments);
            }

            var liveSingle = new DimensionTextOverrides(dim.Prefix, dim.Suffix, dim.Above, dim.Below, dim.ValueOverride);
            return AssociativeAnnotationHelpers.DimensionTextOverridesDiffer(
                numSegments, defaults, segmentOverrides, liveSingleOverrides: liveSingle, liveSegmentOverrides: null);
        }

        private static void ApplyDimensionTextOverrides(
            Dimension dim,
            DimensionTextOverrides defaultOverrides,
            IReadOnlyDictionary<int, DimensionSegmentTextPatch> segmentOverrides = null)
        {
            if (dim == null)
                return;

            // Never write ValueOverride directly on a multi-segment Dimension!
            AssociativeAnnotationHelpers.DispatchDimensionTextOverrides(
                dim.NumberOfSegments,
                defaultOverrides,
                segmentOverrides,
                writeSingleDimension: o =>
                {
                    if ((dim.Prefix ?? string.Empty) != o.Prefix) dim.Prefix = o.Prefix;
                    if ((dim.Suffix ?? string.Empty) != o.Suffix) dim.Suffix = o.Suffix;
                    if ((dim.Above ?? string.Empty) != o.Above) dim.Above = o.Above;
                    if ((dim.Below ?? string.Empty) != o.Below) dim.Below = o.Below;
                    if ((dim.ValueOverride ?? string.Empty) != o.ValueOverride) dim.ValueOverride = o.ValueOverride;
                },
                writeSegment: (idx, o) =>
                {
                    var segments = dim.Segments;
                    if (segments == null || idx < 0 || idx >= segments.Size) return;
                    DimensionSegment seg = segments.get_Item(idx);
                    if (seg == null) return;
                    if ((seg.Prefix ?? string.Empty) != o.Prefix) seg.Prefix = o.Prefix;
                    if ((seg.Suffix ?? string.Empty) != o.Suffix) seg.Suffix = o.Suffix;
                    if ((seg.Above ?? string.Empty) != o.Above) seg.Above = o.Above;
                    if ((seg.Below ?? string.Empty) != o.Below) seg.Below = o.Below;
                    if ((seg.ValueOverride ?? string.Empty) != o.ValueOverride) seg.ValueOverride = o.ValueOverride;
                });
        }

        private static void VerifyDimensionMeasuredDrift(
            BimBuildContext b,
            Dimension dim,
            Dictionary<string, object> itemObj,
            string syncKey)
        {
            if (itemObj == null || !itemObj.TryGetValue("measured", out var mObj) || !(mObj is IList<object> rawMeasured) || rawMeasured.Count == 0)
                return;

            var expectedIr = new List<double>(rawMeasured.Count);
            foreach (var v in rawMeasured)
            {
                if (v != null)
                    expectedIr.Add(Convert.ToDouble(v, CultureInfo.InvariantCulture));
            }
            if (expectedIr.Count == 0)
                return;

            var actualIr = new List<double>();
            if (dim.NumberOfSegments == 0)
            {
                if (dim.Value.HasValue)
                    actualIr.Add(dim.Value.Value / b.Ctx.ToFeetFactor);
            }
            else
            {
                foreach (DimensionSegment seg in dim.Segments)
                {
                    if (seg.Value.HasValue)
                        actualIr.Add(seg.Value.Value / b.Ctx.ToFeetFactor);
                }
            }

            double irUnitToMm = b.Ctx.ToFeetFactor * ViewCoordProjector.MmPerFoot;
            var driftWarnings = AssociativeAnnotationHelpers.CheckDimensionMeasuredDrift(
                syncKey, expectedIr, actualIr, irUnitToMm, AssociativeAnnotationHelpers.DimensionDriftToleranceMm);
            if (driftWarnings.Count > 0)
                b.Warnings.AddRange(driftWarnings);
        }
    }
}
