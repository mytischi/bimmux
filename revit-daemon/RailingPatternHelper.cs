using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed helpers for Revit railing pattern synthesis, glass-only continuous rail conversion,
    /// strict Revit 2024 <c>BalusterPattern</c> assignment ordering, and realizability preflight checks (ARC-255).
    /// </summary>
    internal static class RailingPatternHelper
    {
        internal const string RailingTypeUnsupportedCode = "RAILING_TYPE_UNSUPPORTED";
        internal const string SynthesizedPanelRailName = "Panel";

        internal interface IBalusterSlotWriter
        {
            void SetBalusterFamilyId(long familySymbolId);
            void SetBaseReferenceName(string referenceName);
            void SetBaseOffsetFeet(double offsetFeet);
            void SetTopReferenceName(string referenceName);
            void SetTopOffsetFeet(double offsetFeet);
            void SetLateralOffsetFeet(double offsetFeet);
            void SetDistanceFromPreviousFeet(double distanceFeet);
            void SetName(string name);
        }

        internal interface IBalusterPatternWriter
        {
            int Count { get; }
            IBalusterSlotWriter GetSlot(int index);
            IBalusterSlotWriter DuplicateSlot(int index);
            void RemoveSlot(int index);
            void ClearFirstSlot();
        }

        /// <summary>
        /// Synthesizes a continuous <c>NonContinuousRailInfo</c> rail entry representing a glass or solid panel
        /// when the railing type has a panel without post bay spacing (e.g. frameless glass-only railing or
        /// glass panel under a top rail without intermediate posts).
        /// </summary>
        internal static bool TrySynthesizeContinuousPanelRail(
            BimBuilder.RailingTypeSpecModel spec,
            BimBuilder.RailingRevitPlan plan,
            Dictionary<string, BimBuilder.RailingRevitRailPlan> railBySourceName,
            HashSet<string> usedRailNames,
            Action<string> noteSimplification)
        {
            if (spec?.Panel == null || spec.Panel.ThicknessMm <= 0.1)
                return false;

            double bottomMm = spec.Panel.BottomMm;
            double topMm = plan.HeightMm - spec.Panel.TopGapMm;
            if (!string.IsNullOrWhiteSpace(spec.Panel.TopRail) &&
                railBySourceName.TryGetValue(spec.Panel.TopRail.Trim(), out var topRail))
            {
                topMm = topRail.TopHeightMm - topRail.DepthMm - spec.Panel.TopGapMm;
            }

            double panelHeightMm = topMm - bottomMm;
            if (panelHeightMm < 1.0)
            {
                noteSimplification?.Invoke(
                    $"infill panel height ({BimBuilder.FormatSizeMm(panelHeightMm)} mm) is too small to synthesize a continuous rail; panel not transferred");
                return false;
            }

            double centerHeightMm = bottomMm + panelHeightMm * 0.5;
            if (centerHeightMm < 0.5)
            {
                centerHeightMm = 0.5;
                noteSimplification?.Invoke("synthesized continuous panel rail height clamped above host");
            }
            if (centerHeightMm > plan.HeightMm)
                centerHeightMm = plan.HeightMm;

            string uniqueName = SynthesizedPanelRailName;
            for (int suffix = 2; usedRailNames.Contains(uniqueName); suffix++)
                uniqueName = $"{SynthesizedPanelRailName} {suffix}";
            usedRailNames.Add(uniqueName);

            var synthesized = new BimBuilder.RailingRevitRailPlan
            {
                Name = uniqueName,
                SourceName = SynthesizedPanelRailName,
                IsCircle = false,
                WidthMm = Math.Round(spec.Panel.ThicknessMm, 3),
                DepthMm = Math.Round(panelHeightMm, 3),
                CenterHeightMm = Math.Round(centerHeightMm, 3),
                TopHeightMm = Math.Round(topMm, 3),
                OffsetMm = Math.Round(spec.Panel.OffsetMm, 3),
                Material = (spec.Panel.Material ?? string.Empty).Trim(),
                IsSynthesizedPanel = true
            };
            plan.Rails.Add(synthesized);
            if (!railBySourceName.ContainsKey(uniqueName))
                railBySourceName[uniqueName] = synthesized;

            if (spec.Panel.SideGapMm > 0.1)
                noteSimplification?.Invoke("continuous glass panel ignores side_gap_mm in Revit non-continuous rail representation");

            return true;
        }

        /// <summary>
        /// Returns true iff the Revit railing plan contains at least one geometric member
        /// (continuous rail/synthesized panel, baluster pattern entry, start/corner/end post, or per-tread baluster).
        /// </summary>
        internal static bool IsRealizablePlan(BimBuilder.RailingRevitPlan plan, out string reason)
        {
            if (plan != null &&
                (plan.Rails.Count > 0 ||
                 plan.Pattern.Count > 0 ||
                 plan.StartPost != null ||
                 plan.CornerPost != null ||
                 plan.EndPost != null ||
                 (plan.UseBalusterPerTread && plan.PerTreadBaluster != null)))
            {
                reason = null;
                return true;
            }

            reason = "railing type produces zero rails, panels, posts, and balusters for Revit";
            return false;
        }

        /// <summary>
        /// Preflight check for <c>plan</c>: emits <c>RAILING_TYPE_UNSUPPORTED</c> warnings for any railing
        /// system type or inline <c>railing_type</c> that cannot be realized in Revit, and returns the set of
        /// unsupported system type names.
        /// </summary>
        internal static HashSet<string> CollectUnsupportedRailingTypeWarnings(
            Dictionary<string, object> ir,
            List<Dictionary<string, object>> warnings)
        {
            var unsupportedTypeNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (ir == null)
                return unsupportedTypeNames;

            if (ir.TryGetValue("system_types", out var sysObj) && sysObj is IList<object> sysList)
            {
                foreach (var st in sysList.OfType<Dictionary<string, object>>())
                {
                    string kind = (JsonCodec.GetString(st, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    if (kind != "railing")
                        continue;
                    string name = JsonCodec.GetString(st, "name")?.Trim();
                    if (string.IsNullOrEmpty(name))
                        continue;

                    if (!BimBuilder.TryParseRailingSystemTypeSpec(st, out var spec))
                    {
                        unsupportedTypeNames.Add(name);
                        warnings?.Add(BuildUnsupportedRailingWarning(
                            name,
                            $"Railing type '{name}' is empty or invalid and cannot be created in Revit."));
                        continue;
                    }

                    var plan = BimBuilder.BuildRailingRevitPlan(spec);
                    if (!IsRealizablePlan(plan, out var reason))
                    {
                        unsupportedTypeNames.Add(name);
                        warnings?.Add(BuildUnsupportedRailingWarning(
                            name,
                            $"Railing type '{name}' cannot be realized in Revit: {reason}."));
                    }
                }
            }

            if (ir.TryGetValue("elements", out var elsObj) && elsObj is IList<object> elsList)
            {
                foreach (var el in elsList.OfType<Dictionary<string, object>>())
                {
                    string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    if (kind != "railing")
                        continue;
                    string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                    if (!el.TryGetValue("railing_type", out var inlineObj) || !(inlineObj is Dictionary<string, object> inlineDict))
                        continue;

                    if (!BimBuilder.TryParseRailingSpec(inlineDict, out var inlineSpec))
                    {
                        warnings?.Add(BuildUnsupportedRailingWarning(
                            syncKey,
                            $"Railing '{syncKey}' inline railing_type is empty or invalid and cannot be created in Revit."));
                        continue;
                    }

                    var plan = BimBuilder.BuildRailingRevitPlan(inlineSpec);
                    if (!IsRealizablePlan(plan, out var reason))
                    {
                        warnings?.Add(BuildUnsupportedRailingWarning(
                            syncKey,
                            $"Railing '{syncKey}' inline railing_type cannot be realized in Revit: {reason}."));
                    }
                }
            }

            return unsupportedTypeNames;
        }

        internal static Dictionary<string, object> BuildUnsupportedRailingWarning(string syncKey, string message) =>
            new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "railing_types",
                ["code"] = RailingTypeUnsupportedCode,
                ["severity"] = "warning",
                ["sync_key"] = syncKey ?? string.Empty,
                ["message"] = message ?? string.Empty
            };

        private sealed class PatternGroup
        {
            public int GroupIndex;
            public bool IsPost;
            public BimBuilder.RailingPostSpec Spec;
            public BimBuilder.RailingRevitBalusterEntry Template;
            public double BottomMm;
            public double TopMm;
        }

        private sealed class PatternStation
        {
            public double X;
            public PatternGroup Group;
        }

        /// <summary>
        /// Combines all repeating post and baluster groups (<c>SpacingMm &gt; 1.0</c>) into a single periodic
        /// Revit <c>BalusterPattern</c>, preserving distinct vertical rail references, lateral offsets, and materials.
        /// </summary>
        internal static void BuildMultiGroupBalusterPattern(
            IReadOnlyList<BimBuilder.RailingPostSpec> repeatingPosts,
            IReadOnlyList<BimBuilder.RailingPostSpec> repeatingBalusters,
            Func<BimBuilder.RailingPostSpec, double, string, BimBuilder.RailingRevitBalusterEntry> makeEntry,
            Func<BimBuilder.RailingRevitBalusterEntry, (double BottomMm, double TopMm)> resolveVerticalSpanMm,
            int maxEntries,
            BimBuilder.RailingRevitPlan plan,
            Action<string> noteSimplification)
        {
            var groups = new List<PatternGroup>();
            int idx = 0;
            if (repeatingPosts != null)
            {
                foreach (var p in repeatingPosts)
                {
                    if (p == null || p.SpacingMm <= 1.0) continue;
                    var tmpl = makeEntry(p, p.SpacingMm, "Post");
                    var span = resolveVerticalSpanMm(tmpl);
                    groups.Add(new PatternGroup
                    {
                        GroupIndex = idx++,
                        IsPost = true,
                        Spec = p,
                        Template = tmpl,
                        BottomMm = span.BottomMm,
                        TopMm = span.TopMm
                    });
                }
            }
            if (repeatingBalusters != null)
            {
                foreach (var b in repeatingBalusters)
                {
                    if (b == null || b.SpacingMm <= 1.0) continue;
                    var tmpl = makeEntry(b, b.SpacingMm, "Baluster");
                    var span = resolveVerticalSpanMm(tmpl);
                    groups.Add(new PatternGroup
                    {
                        GroupIndex = idx++,
                        IsPost = false,
                        Spec = b,
                        Template = tmpl,
                        BottomMm = span.BottomMm,
                        TopMm = span.TopMm
                    });
                }
            }

            if (groups.Count == 0)
            {
                plan.PatternEndSpaceMm = 0.0;
                return;
            }

            if (groups.Count == 1)
            {
                var g = groups[0];
                plan.Pattern.Add(CloneEntry(g.Template, g.Spec.SpacingMm, g.Template.Name));
                plan.PatternEndSpaceMm = 0.0;
                return;
            }

            // Fast path preserving exact legacy behavior for 1 post + 1 baluster when bay >= baluster spacing.
            if (groups.Count == 2 && groups[0].IsPost && !groups[1].IsPost &&
                Math.Abs(groups[0].Spec.ShiftMm) < 0.1 && Math.Abs(groups[1].Spec.ShiftMm) < 0.1 &&
                groups[0].Spec.SpacingMm >= groups[1].Spec.SpacingMm - 1e-6 &&
                SpansAndOffsetsOverlap(groups[0], groups[1]))
            {
                double bayMm = groups[0].Spec.SpacingMm;
                double balMm = groups[1].Spec.SpacingMm;
                int subdivisions = Math.Max(1, (int)Math.Round(bayMm / balMm));
                if (subdivisions == 1)
                {
                    plan.Pattern.Add(CloneEntry(groups[0].Template, bayMm, groups[0].Template.Name));
                    if (balMm < bayMm * 0.99 || balMm > bayMm * 1.01)
                        noteSimplification?.Invoke(
                            $"baluster spacing ({BimBuilder.FormatSizeMm(balMm)} mm) merged into post bay ({BimBuilder.FormatSizeMm(bayMm)} mm)");
                }
                else if (subdivisions <= maxEntries)
                {
                    double stepMm = Math.Round(bayMm / subdivisions, 3);
                    for (int k = 0; k < subdivisions - 1; k++)
                        plan.Pattern.Add(CloneEntry(groups[1].Template, stepMm, $"{groups[1].Template.Name} {k + 1}"));
                    plan.Pattern.Add(CloneEntry(groups[0].Template, stepMm, groups[0].Template.Name));
                }
                else
                {
                    noteSimplification?.Invoke(
                        $"intermediate post spacing ({BimBuilder.FormatSizeMm(bayMm)} mm) vs baluster spacing ({BimBuilder.FormatSizeMm(balMm)} mm) exceeds {maxEntries} pattern entries; intermediate posts omitted");
                    plan.Pattern.Add(CloneEntry(groups[1].Template, balMm, groups[1].Template.Name));
                }
                plan.PatternEndSpaceMm = 0.0;
                return;
            }

            // General multi-group periodic pattern synthesis.
            double periodMm = ResolveCyclePeriodMm(groups, maxEntries, out var activeGroups, noteSimplification);
            var rawStations = new List<PatternStation>();
            foreach (var g in activeGroups)
            {
                int count = Math.Max(1, (int)Math.Round(periodMm / g.Spec.SpacingMm));
                double stepMm = periodMm / count;
                double shift = g.Spec.ShiftMm;
                if (Math.Abs(shift) < 0.01)
                {
                    for (int k = 1; k <= count; k++)
                        rawStations.Add(new PatternStation { X = k * stepMm, Group = g });
                }
                else
                {
                    double first = ((shift % stepMm) + stepMm) % stepMm;
                    if (first < 0.01) first = stepMm;
                    for (int k = 0; k < count; k++)
                    {
                        double x = first + k * stepMm;
                        if (x <= periodMm + 0.01)
                            rawStations.Add(new PatternStation { X = Math.Min(x, periodMm), Group = g });
                    }
                }
            }

            // 1. Sort strictly by (X, !IsPost, GroupIndex) — a strict weak ordering safe for IntroSort at any size.
            rawStations.Sort((a, b) =>
            {
                int cmpX = a.X.CompareTo(b.X);
                if (cmpX != 0) return cmpX;
                int cmpPost = b.Group.IsPost.CompareTo(a.Group.IsPost);
                return cmpPost != 0 ? cmpPost : a.Group.GroupIndex.CompareTo(b.Group.GroupIndex);
            });

            // 2. Group consecutive stations within 1.0 mm into clusters, prioritize (IsPost desc, GroupIndex asc)
            //    within each cluster, and deduplicate overlapping vertical/lateral members deterministically.
            var kept = new List<PatternStation>(rawStations.Count);
            int idxStart = 0;
            while (idxStart < rawStations.Count)
            {
                int idxEnd = idxStart + 1;
                while (idxEnd < rawStations.Count && rawStations[idxEnd].X - rawStations[idxEnd - 1].X <= 1.0)
                    idxEnd++;

                var cluster = new List<PatternStation>(idxEnd - idxStart);
                for (int c = idxStart; c < idxEnd; c++)
                    cluster.Add(rawStations[c]);

                cluster.Sort((a, b) =>
                {
                    int cmpPost = b.Group.IsPost.CompareTo(a.Group.IsPost);
                    if (cmpPost != 0) return cmpPost;
                    int cmpIdx = a.Group.GroupIndex.CompareTo(b.Group.GroupIndex);
                    return cmpIdx != 0 ? cmpIdx : a.X.CompareTo(b.X);
                });

                var clusterKept = new List<PatternStation>(cluster.Count);
                foreach (var st in cluster)
                {
                    bool blocked = false;
                    for (int j = 0; j < clusterKept.Count; j++)
                    {
                        if (Math.Abs(clusterKept[j].X - st.X) <= 1.0 &&
                            SpansAndOffsetsOverlap(clusterKept[j].Group, st.Group))
                        {
                            blocked = true;
                            break;
                        }
                    }
                    if (!blocked)
                        clusterKept.Add(st);
                }

                clusterKept.Sort((a, b) =>
                {
                    int cmpX = a.X.CompareTo(b.X);
                    if (cmpX != 0) return cmpX;
                    int cmpPost = b.Group.IsPost.CompareTo(a.Group.IsPost);
                    return cmpPost != 0 ? cmpPost : a.Group.GroupIndex.CompareTo(b.Group.GroupIndex);
                });
                kept.AddRange(clusterKept);
                idxStart = idxEnd;
            }

            // Truncate if deduplicated count still somehow exceeds maxEntries.
            if (kept.Count > maxEntries)
            {
                noteSimplification?.Invoke($"combined baluster pattern exceeded {maxEntries} entries and was truncated");
                kept.RemoveRange(maxEntries, kept.Count - maxEntries);
            }

            var groupTotals = new Dictionary<int, int>();
            foreach (var st in kept)
                groupTotals[st.Group.GroupIndex] = groupTotals.TryGetValue(st.Group.GroupIndex, out var c) ? c + 1 : 1;
            var groupSeen = new Dictionary<int, int>();

            double prevX = 0.0;
            foreach (var st in kept)
            {
                double distMm = Math.Max(0.0, Math.Round(st.X - prevX, 3));
                int occ = groupSeen.TryGetValue(st.Group.GroupIndex, out var s) ? s + 1 : 1;
                groupSeen[st.Group.GroupIndex] = occ;
                string entryName = groupTotals[st.Group.GroupIndex] > 1
                    ? $"{st.Group.Template.Name} {occ}"
                    : st.Group.Template.Name;

                plan.Pattern.Add(CloneEntry(st.Group.Template, distMm, entryName));
                prevX = st.X;
            }

            plan.PatternEndSpaceMm = Math.Max(0.0, Math.Round(periodMm - prevX, 3));
        }

        private static double ResolveCyclePeriodMm(
            List<PatternGroup> groups,
            int maxEntries,
            out List<PatternGroup> activeGroups,
            Action<string> noteSimplification)
        {
            // 1. Try exact integer-mm LCM when total entries stay within maxEntries.
            long lcm = 1;
            bool lcmOk = true;
            foreach (var g in groups)
            {
                long s = Math.Max(1L, (long)Math.Round(g.Spec.SpacingMm));
                long next = SafeLcm(lcm, s, 100_000L);
                if (next <= 0)
                {
                    lcmOk = false;
                    break;
                }
                lcm = next;
            }

            if (lcmOk)
            {
                long totalEntries = 0;
                foreach (var g in groups)
                {
                    long s = Math.Max(1L, (long)Math.Round(g.Spec.SpacingMm));
                    totalEntries += Math.Max(1L, lcm / s);
                }
                if (totalEntries <= maxEntries)
                {
                    activeGroups = new List<PatternGroup>(groups);
                    return lcm;
                }
            }

            // 2. Fallback: anchor period to the largest spacing and snap smaller spacings to integer subdivisions.
            double maxSpacing = groups.Max(g => g.Spec.SpacingMm);
            activeGroups = new List<PatternGroup>();
            int budget = 0;
            foreach (var g in groups)
            {
                int n = Math.Max(1, (int)Math.Round(maxSpacing / g.Spec.SpacingMm));
                if (budget + n > maxEntries && activeGroups.Count > 0)
                {
                    noteSimplification?.Invoke(
                        $"baluster group '{g.Template.Name}' (spacing {BimBuilder.FormatSizeMm(g.Spec.SpacingMm)} mm) omitted because combined pattern exceeds {maxEntries} entries");
                    continue;
                }
                double snappedStep = maxSpacing / n;
                if (Math.Abs(snappedStep - g.Spec.SpacingMm) / g.Spec.SpacingMm > 0.02)
                {
                    noteSimplification?.Invoke(
                        $"baluster group '{g.Template.Name}' spacing {BimBuilder.FormatSizeMm(g.Spec.SpacingMm)} mm snapped to {BimBuilder.FormatSizeMm(snappedStep)} mm within {BimBuilder.FormatSizeMm(maxSpacing)} mm pattern cycle");
                }
                activeGroups.Add(g);
                budget += n;
            }
            return maxSpacing;
        }

        private static long SafeLcm(long a, long b, long cap)
        {
            if (a <= 0 || b <= 0) return -1;
            long g = Gcd(a, b);
            long div = a / g;
            if (div > cap / b) return -1;
            return div * b;
        }

        private static long Gcd(long a, long b)
        {
            while (b != 0)
            {
                long t = a % b;
                a = b;
                b = t;
            }
            return Math.Max(1L, a);
        }

        private static bool SpansAndOffsetsOverlap(PatternGroup a, PatternGroup b)
        {
            double verticalOverlap = Math.Min(a.TopMm, b.TopMm) - Math.Max(a.BottomMm, b.BottomMm);
            if (verticalOverlap <= 1.0)
                return false;

            double halfWidths = (a.Template.WidthMm + b.Template.WidthMm) * 0.5;
            double offsetDiff = Math.Abs(a.Template.OffsetMm - b.Template.OffsetMm);
            return offsetDiff <= Math.Max(1.0, halfWidths - 1.0);
        }

        private static BimBuilder.RailingRevitBalusterEntry CloneEntry(
            BimBuilder.RailingRevitBalusterEntry src,
            double distanceMm,
            string name) =>
            new BimBuilder.RailingRevitBalusterEntry
            {
                Name = name,
                IsPanel = src.IsPanel,
                IsPost = src.IsPost,
                IsCircle = src.IsCircle,
                WidthMm = src.WidthMm,
                DepthMm = src.DepthMm,
                DistanceMm = Math.Round(distanceMm, 3),
                OffsetMm = src.OffsetMm,
                BaseRef = src.BaseRef,
                BaseOffsetMm = src.BaseOffsetMm,
                TopRef = src.TopRef,
                TopOffsetMm = src.TopOffsetMm,
                Material = src.Material
            };

        /// <summary>
        /// Writes a single baluster/post slot while strictly enforcing the Revit 2024 API ordering rule:
        /// <c>BalusterFamilyId</c> MUST be assigned FIRST, before <c>BaseReferenceName</c>, <c>TopReferenceName</c>,
        /// and vertical/lateral offsets, or Revit silently resets rail references back to host/base.
        /// </summary>
        internal static void WriteBalusterSlot(
            IBalusterSlotWriter slot,
            BimBuilder.RailingRevitBalusterEntry entry,
            long familySymbolId,
            bool isPost,
            bool allowZeroDistance,
            IReadOnlyDictionary<string, string> actualRailNames,
            string hostRef,
            List<string> typeIssues)
        {
            if (slot == null || entry == null)
                return;

            try
            {
                // Step 1 (CRITICAL Revit 2024 rule): assign BalusterFamilyId FIRST!
                slot.SetBalusterFamilyId(familySymbolId);

                // Step 2 & 3: assign BaseReferenceName / BaseOffset and TopReferenceName / TopOffset AFTER BalusterFamilyId.
                string baseRef = ResolveActualRailReference(entry.BaseRef, actualRailNames, hostRef);
                string topRef = ResolveActualRailReference(entry.TopRef, actualRailNames, hostRef);
                slot.SetBaseReferenceName(baseRef);
                slot.SetBaseOffsetFeet(entry.BaseOffsetMm / 304.8);
                slot.SetTopReferenceName(topRef);
                slot.SetTopOffsetFeet(entry.TopOffsetMm / 304.8);

                // Step 4: lateral offset.
                slot.SetLateralOffsetFeet(entry.OffsetMm / 304.8);

                // Step 5: longitudinal spacing (posts = 0; co-located pattern rows may use 0).
                if (!isPost)
                {
                    double distMm = allowZeroDistance && entry.DistanceMm <= 0.0
                        ? 0.0
                        : Math.Max(1.0, entry.DistanceMm);
                    slot.SetDistanceFromPreviousFeet(distMm / 304.8);
                }
                else
                {
                    slot.SetDistanceFromPreviousFeet(0.0);
                }

                // Step 6: entry label.
                string cleanName = BimBuilder.SanitizeRailingMemberName(entry.Name, string.Empty);
                if (!string.IsNullOrEmpty(cleanName))
                    slot.SetName(cleanName);
            }
            catch (Exception ex)
            {
                typeIssues?.Add($"failed applying baluster '{entry.Name}' ({ex.Message})");
            }
        }

        /// <summary>
        /// Populates all rows of a <c>BalusterPattern</c> from last entry to first via row 0 + <c>DuplicateSlot(0)</c>.
        /// Revit's API reliably binds same-transaction family symbols and non-<c>Host</c> rail references only on row 0;
        /// duplicating row 0 preserves that completed state into row 1. On every row-0 write, <c>WriteBalusterSlot</c>
        /// strictly assigns <c>BalusterFamilyId</c> FIRST before <c>BaseReferenceName</c>/<c>TopReferenceName</c> and offsets.
        /// </summary>
        internal static void PopulateBalusterPattern(
            IBalusterPatternWriter pattern,
            IReadOnlyList<(BimBuilder.RailingRevitBalusterEntry Entry, long FamilySymbolId)> resolvedEntries,
            IReadOnlyDictionary<string, string> actualRailNames,
            string hostRef,
            List<string> typeIssues)
        {
            if (pattern == null)
                return;

            int count = pattern.Count;
            if (resolvedEntries == null || resolvedEntries.Count == 0)
            {
                while (count > 1)
                {
                    pattern.RemoveSlot(count - 1);
                    count--;
                }
                if (count == 1)
                    pattern.ClearFirstSlot();
                return;
            }

            if (count == 0)
            {
                typeIssues?.Add("seed railing type has 0 baluster pattern rows; Revit API cannot insert into an empty BalusterPattern");
                return;
            }

            while (count > 1)
            {
                pattern.RemoveSlot(count - 1);
                count--;
            }

            for (int i = resolvedEntries.Count - 1; i >= 0; i--)
            {
                WriteBalusterSlot(
                    pattern.GetSlot(0),
                    resolvedEntries[i].Entry,
                    resolvedEntries[i].FamilySymbolId,
                    isPost: false,
                    allowZeroDistance: i > 0,
                    actualRailNames,
                    hostRef,
                    typeIssues);
                if (i > 0)
                    pattern.DuplicateSlot(0);
            }
        }

        internal static string ResolveActualRailReference(
            string refName,
            IReadOnlyDictionary<string, string> actualRailNames,
            string hostRef)
        {
            if (string.IsNullOrWhiteSpace(refName))
                return hostRef;
            return actualRailNames != null && actualRailNames.TryGetValue(refName, out var actual)
                ? actual
                : hostRef;
        }
    }

    internal sealed class RevitBalusterSlotWriter : RailingPatternHelper.IBalusterSlotWriter
    {
        private readonly BalusterInfo _target;
        private readonly bool _isPost;

        public RevitBalusterSlotWriter(BalusterInfo target, bool isPost)
        {
            _target = target;
            _isPost = isPost;
        }

        public void SetBalusterFamilyId(long familySymbolId)
        {
            var id = new ElementId(familySymbolId);
            if (_target.BalusterFamilyId != id)
                _target.BalusterFamilyId = id;
        }

        public void SetBaseReferenceName(string referenceName) => _target.BaseReferenceName = referenceName;
        public void SetBaseOffsetFeet(double offsetFeet) => _target.BaseOffset = offsetFeet;
        public void SetTopReferenceName(string referenceName) => _target.TopReferenceName = referenceName;
        public void SetTopOffsetFeet(double offsetFeet) => _target.TopOffset = offsetFeet;
        public void SetLateralOffsetFeet(double offsetFeet) => _target.Offset = offsetFeet;

        public void SetDistanceFromPreviousFeet(double distanceFeet)
        {
            if (!_isPost)
            {
                double clamped = Math.Max(0.0, distanceFeet);
                try
                {
                    _target.DistanceFromPreviousOrSpace = clamped;
                }
                catch when (clamped < 1e-6)
                {
                    _target.DistanceFromPreviousOrSpace = 0.5 / 304.8;
                }
            }
            else if (Math.Abs(_target.DistanceFromPreviousOrSpace) > 1e-6)
            {
                try { _target.DistanceFromPreviousOrSpace = 0.0; } catch { }
            }
        }

        public void SetName(string name)
        {
            try { _target.Name = name; } catch { }
        }
    }

    internal sealed class RevitBalusterPatternWriter : RailingPatternHelper.IBalusterPatternWriter
    {
        private readonly BalusterPattern _pat;

        public RevitBalusterPatternWriter(BalusterPattern pat)
        {
            _pat = pat;
        }

        public int Count => _pat.GetBalusterCount();

        public RailingPatternHelper.IBalusterSlotWriter GetSlot(int index) =>
            new RevitBalusterSlotWriter(_pat.GetBaluster(index), isPost: false);

        public RailingPatternHelper.IBalusterSlotWriter DuplicateSlot(int index)
        {
            var dup = _pat.DuplicateBaluster(index);
            return new RevitBalusterSlotWriter(dup ?? _pat.GetBaluster(index + 1), isPost: false);
        }

        public void RemoveSlot(int index) => _pat.RemoveBaluster(index);

        public void ClearFirstSlot()
        {
            var row0 = _pat.GetBaluster(0);
            try
            {
                row0.BalusterFamilyId = ElementId.InvalidElementId;
            }
            catch
            {
                try { _pat.RemoveBaluster(0); } catch { }
            }
        }
    }
}
