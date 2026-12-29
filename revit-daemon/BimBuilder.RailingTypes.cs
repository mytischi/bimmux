using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Own railing types built from Scene/BIM IR v0.3 <c>system_types[kind="railing"]</c> or inline
    /// <c>railing_type</c> specifications, together with reusable native profile, baluster, and panel families.
    /// </summary>
    internal static partial class BimBuilder
    {
        internal const string OwnRailingTypeMarkPrefix = "bimmux:railing:";
        internal const string OwnRailProfileFamily = "bimmux Rail Profile";
        internal const string OwnRoundRailProfileFamily = "bimmux Round Rail Profile";
        internal const string OwnBalusterFamily = "bimmux Baluster";
        internal const string OwnRoundBalusterFamily = "bimmux Round Baluster";
        internal const string OwnBalusterPanelFamily = "bimmux Baluster Panel";

        private const string OwnPanelWidthParameter = "Panel Width";

        private const int MaxBalusterPatternSubdivisions = 40;

        internal enum RailingTemplateKind
        {
            RailProfile,
            BalusterPost,
            BalusterPanel
        }

        private static readonly Dictionary<string, string> CachedRailingTemplatePaths =
            new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

        private static readonly Dictionary<RailingTemplateKind, string[]> RailingTemplateBaseNames =
            new Dictionary<RailingTemplateKind, string[]>
            {
                [RailingTemplateKind.RailProfile] = new[]
                {
                    "Metric Profile-Rail.rft",
                    "Метрическая система, профиль-Направляющая.rft",
                    "Profil Handlauf.rft",
                    "Profilo metrico-Ringhiera.rft",
                    "Profil - poręcz (metryczna).rft",
                    "Metric Profile.rft",
                    "Метрическая система, профиль.rft",
                    "Profil.rft",
                    "Profilo metrico.rft",
                    "Profil (metryczny).rft"
                },
                [RailingTemplateKind.BalusterPost] = new[]
                {
                    "Metric Baluster-Post.rft",
                    "Метрическая система, балясина-Стойка.rft"
                },
                [RailingTemplateKind.BalusterPanel] = new[]
                {
                    "Metric Baluster-Panel.rft",
                    "Метрическая система, балясина-Панель.rft",
                    "Panel tralki (metryczny).rft",
                    "Balaustre métrico-Panel.rft"
                }
            };

        // ------------------------------------------------------------------
        // Pure-managed spec & Revit plan models (unit-tested without Revit)
        // ------------------------------------------------------------------

        internal sealed class RailingRailSpec
        {
            public string Name { get; set; }
            public bool IsCircle { get; set; }
            public double WidthMm { get; set; }
            public double DepthMm { get; set; }
            public double HeightMm { get; set; }
            public double OffsetMm { get; set; }
            public double BendMm { get; set; }
            public double CornerMm { get; set; }
            public double ExtendStartMm { get; set; }
            public double ExtendEndMm { get; set; }
            public string Material { get; set; }
        }

        internal sealed class RailingPostSpec
        {
            public string Name { get; set; }
            public bool IsBaluster { get; set; }
            public bool IsCircle { get; set; }
            public double WidthMm { get; set; }
            public double DepthMm { get; set; }
            public double SpacingMm { get; set; }
            public int Steps { get; set; }
            public bool SkipEnds { get; set; }
            public bool SkipLandings { get; set; }
            public bool FlightEnds { get; set; }
            public string Justify { get; set; } = "spread";
            public double ShiftMm { get; set; }
            public bool Single { get; set; }
            public string BottomRail { get; set; }
            public double BottomOffsetMm { get; set; }
            public string TopRail { get; set; }
            public double TopOffsetMm { get; set; }
            public double OffsetMm { get; set; }
            public string Material { get; set; }
        }

        internal sealed class RailingPanelSpec
        {
            public double ThicknessMm { get; set; }
            public double OffsetMm { get; set; }
            public double BottomMm { get; set; }
            public string TopRail { get; set; }
            public double TopGapMm { get; set; }
            public double SideGapMm { get; set; }
            public string Material { get; set; }
        }

        internal sealed class RailingTypeSpecModel
        {
            public double HeightMm { get; set; }
            public double SpacingMm { get; set; }
            public double EdgeInsetMm { get; set; } = 50.0;
            public string Transition { get; set; } = "continuous";
            public double ExtraMm { get; set; } = 200.0;
            public double ExtensionMm { get; set; } = 50.0;
            public List<RailingRailSpec> Rails { get; } = new List<RailingRailSpec>();
            public List<RailingPostSpec> Posts { get; } = new List<RailingPostSpec>();
            public RailingPanelSpec Panel { get; set; }

            public double EffectiveHeightMm
            {
                get
                {
                    double maxRail = Rails.Count > 0 ? Rails.Max(r => r.HeightMm) : 0.0;
                    if (HeightMm > 0.0 && maxRail > 0.0)
                        return Math.Max(HeightMm, maxRail);
                    return maxRail > 0.0 ? maxRail : HeightMm;
                }
            }
        }

        internal sealed class RailingRevitRailPlan
        {
            public string Name { get; set; }
            public string SourceName { get; set; }
            public bool IsCircle { get; set; }
            public double WidthMm { get; set; }
            public double DepthMm { get; set; }
            public double CenterHeightMm { get; set; }
            public double TopHeightMm { get; set; }
            public double OffsetMm { get; set; }
            public string Material { get; set; }
        }

        internal sealed class RailingRevitBalusterEntry
        {
            public string Name { get; set; }
            public bool IsPanel { get; set; }
            public bool IsPost { get; set; }
            public bool IsCircle { get; set; }
            public double WidthMm { get; set; }
            public double DepthMm { get; set; }
            public double DistanceMm { get; set; }
            public double OffsetMm { get; set; }
            public string BaseRef { get; set; }
            public double BaseOffsetMm { get; set; }
            public string TopRef { get; set; }
            public double TopOffsetMm { get; set; }
            public string Material { get; set; }
        }

        internal sealed class RailingRevitPlan
        {
            public double HeightMm { get; set; }
            public List<RailingRevitRailPlan> Rails { get; } = new List<RailingRevitRailPlan>();
            public RailingRevitBalusterEntry StartPost { get; set; }
            public RailingRevitBalusterEntry CornerPost { get; set; }
            public RailingRevitBalusterEntry EndPost { get; set; }
            public List<RailingRevitBalusterEntry> Pattern { get; } = new List<RailingRevitBalusterEntry>();
            public double PatternEndSpaceMm { get; set; }
            public string Justification { get; set; } = "spread";
            public bool UseBalusterPerTread { get; set; }
            public int BalusterPerTreadNumber { get; set; }
            public RailingRevitBalusterEntry PerTreadBaluster { get; set; }
            public List<string> Simplifications { get; } = new List<string>();
        }

        // ------------------------------------------------------------------
        // Pure-managed parsing, planning, naming, hashing, and serialization
        // ------------------------------------------------------------------

        internal static double ResolveRailingSectionDepthMm(bool isCircle, double widthMm, double depthMm)
        {
            if (isCircle)
                return widthMm;
            return depthMm > 0.0 ? depthMm : widthMm;
        }

        internal static string NormalizeRailingJustify(string raw)
        {
            string s = (raw ?? "spread").Trim().ToLowerInvariant();
            switch (s)
            {
                case "start":
                case "beginning":
                    return "start";
                case "centre":
                case "center":
                    return "centre";
                case "end":
                    return "end";
                default:
                    return "spread";
            }
        }

        internal static string NormalizeRailingTransition(string raw)
        {
            string s = (raw ?? "continuous").Trim().ToLowerInvariant();
            switch (s)
            {
                case "gooseneck":
                    return "gooseneck";
                case "separate":
                    return "separate";
                default:
                    return "continuous";
            }
        }

        /// <summary>Mark of a type whose profile, post or panel could not be built, so the next apply builds it again.</summary>
        private const string IncompleteRailingHashPrefix = "!";

        internal static string FormatOwnRailingTypeMark(string planHash, bool incomplete = false) =>
            OwnRailingTypeMarkPrefix + (incomplete ? IncompleteRailingHashPrefix : string.Empty) + (planHash ?? string.Empty);

        internal static bool IsIncompleteRailingHash(string storedHash) =>
            storedHash != null && storedHash.StartsWith(IncompleteRailingHashPrefix, StringComparison.Ordinal);

        private static string BareRailingHash(string storedHash) =>
            IsIncompleteRailingHash(storedHash) ? storedHash.Substring(IncompleteRailingHashPrefix.Length) : storedHash ?? string.Empty;

        /// <summary>Hashes of the railing plans that the IR asks for.</summary>
        internal sealed class WantedRailingPlans
        {
            /// <summary>By the sync key of a railing. Railings without a described type are absent.</summary>
            public Dictionary<string, string> HashBySyncKey { get; } = new Dictionary<string, string>(StringComparer.Ordinal);
            /// <summary>Railings on a stair with side "both": one IR element, two railings in Revit.</summary>
            public HashSet<string> BothSidesSyncKeys { get; } = new HashSet<string>(StringComparer.Ordinal);
            /// <summary>Of all described types and railings.</summary>
            public HashSet<string> Hashes { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        }

        internal static WantedRailingPlans CollectWantedRailingPlans(Dictionary<string, object> ir)
        {
            var wanted = new WantedRailingPlans();
            IEnumerable<Dictionary<string, object>> Items(string key) =>
                ir != null && ir.TryGetValue(key, out var raw) && raw is IList<object> list
                    ? list.OfType<Dictionary<string, object>>()
                    : Enumerable.Empty<Dictionary<string, object>>();

            var hashByTypeName = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            foreach (var sysDef in Items("system_types"))
            {
                string name = JsonCodec.GetString(sysDef, "name")?.Trim();
                if (string.IsNullOrEmpty(name) || !TryParseRailingSystemTypeSpec(sysDef, out var spec))
                    continue;
                hashByTypeName[name] = ComputeRailingPlanHash(BuildRailingRevitPlan(spec));
                wanted.Hashes.Add(hashByTypeName[name]);
            }

            foreach (var el in Items("elements"))
            {
                if (!string.Equals(JsonCodec.GetString(el, "kind"), "railing", StringComparison.OrdinalIgnoreCase))
                    continue;
                string syncKey = JsonCodec.GetString(el, "sync_key");
                if (string.IsNullOrEmpty(syncKey))
                    continue;
                string hash;
                if (el.TryGetValue("railing_type", out var inlineObj) &&
                    inlineObj is Dictionary<string, object> inlineDict &&
                    TryParseRailingSpec(inlineDict, out var inlineSpec))
                    hash = ComputeRailingPlanHash(BuildRailingRevitPlan(inlineSpec));
                else if (!hashByTypeName.TryGetValue(JsonCodec.GetString(el, "type_name")?.Trim() ?? string.Empty, out hash))
                    continue;
                wanted.HashBySyncKey[syncKey] = hash;
                wanted.Hashes.Add(hash);
                if (string.Equals(JsonCodec.GetString(el, "side")?.Trim(), "both", StringComparison.OrdinalIgnoreCase))
                    wanted.BothSidesSyncKeys.Add(syncKey);
            }
            return wanted;
        }

        /// <summary>
        /// Whether an own railing type may be rewritten to another plan. Every railing that uses it must want the new
        /// plan (null: the IR does not describe the railing), and nothing else in the IR may want the present one.
        /// </summary>
        internal static bool CanRewriteOwnRailingType(
            string storedHash,
            string newHash,
            IEnumerable<string> wantedByUsers,
            ISet<string> wantedByIr)
        {
            string current = BareRailingHash(storedHash);
            if (string.Equals(current, newHash, StringComparison.OrdinalIgnoreCase))
                return true;
            return !wantedByIr.Contains(current) &&
                wantedByUsers.All(h => string.Equals(h, newHash, StringComparison.OrdinalIgnoreCase));
        }

        /// <summary>The plan hash the IR wants for each railing that uses the type, null when it is not known.</summary>
        private static List<string> WantedHashesOfRailingTypeUsers(BimBuildContext b, RailingType type)
        {
            string TrackedKey(Railing r)
            {
                var track = ElementTracker.TryRead(r);
                return track != null && string.Equals(track.SourceId, b.SourceId, StringComparison.Ordinal) ? track.SyncKey : null;
            }
            string Wanted(string key) =>
                key != null && b.WantedRailings.HashBySyncKey.TryGetValue(key, out var h) ? h : null;

            var users = new FilteredElementCollector(b.Doc)
                .OfClass(typeof(Railing))
                .Cast<Railing>()
                .Where(r => r.GetTypeId() == type.Id)
                .Select(r => (Railing: r, Key: TrackedKey(r)))
                .ToList();
            return users.Select(u =>
            {
                if (u.Key != null || !u.Railing.HasHost || ElementTracker.TryRead(u.Railing) != null)
                    return Wanted(u.Key);
                // The second railing of a stair with side "both" has no mark of its own.
                return Wanted(users
                    .Where(o => o.Key != null && o.Railing.HostId == u.Railing.HostId && b.WantedRailings.BothSidesSyncKeys.Contains(o.Key))
                    .Select(o => o.Key)
                    .FirstOrDefault());
            }).ToList();
        }

        internal static bool TryParseOwnRailingTypeMark(string typeComments, out string planHash)
        {
            planHash = null;
            if (string.IsNullOrEmpty(typeComments))
                return false;
            if (typeComments.StartsWith(OwnRailingTypeMarkPrefix, StringComparison.Ordinal))
            {
                planHash = typeComments.Substring(OwnRailingTypeMarkPrefix.Length).Trim();
                return true;
            }
            if (string.Equals(typeComments, OwnTypeMark, StringComparison.Ordinal))
            {
                planHash = string.Empty;
                return true;
            }
            return false;
        }

        internal static string FormatRailingProfileTypeName(bool isCircle, double widthMm, double depthMm) =>
            isCircle
                ? "D" + FormatSizeMm(widthMm)
                : FormatSizeMm(widthMm) + "x" + FormatSizeMm(depthMm);

        internal static string FormatRailingBalusterTypeName(bool isCircle, double widthMm, double depthMm, string material)
        {
            string dim = FormatRailingProfileTypeName(isCircle, widthMm, depthMm);
            string mat = SanitizeRailingMemberName(material, string.Empty);
            return string.IsNullOrEmpty(mat) ? dim : $"{dim} - {mat}";
        }

        internal static string FormatRailingPanelTypeName(double thicknessMm, double widthMm, string material)
        {
            string dim = $"T{FormatSizeMm(thicknessMm)}x{FormatSizeMm(widthMm)}";
            string mat = SanitizeRailingMemberName(material, string.Empty);
            return string.IsNullOrEmpty(mat) ? dim : $"{dim} - {mat}";
        }

        internal static string SanitizeRailingMemberName(string raw, string fallback)
        {
            string clean = OwnTypeName(raw, string.Empty);
            return string.IsNullOrEmpty(clean) ? fallback : clean;
        }

        internal static bool TryParseRailingSpec(Dictionary<string, object> raw, out RailingTypeSpecModel spec)
        {
            spec = null;
            if (raw == null || raw.Count == 0)
                return false;

            double heightMm = ReadOptionalPositiveDouble(raw, "height_mm", "height");
            double spacingMm = Math.Max(0.0, ReadOptionalDouble(raw, 0.0, "spacing_mm", "spacing"));
            double edgeInsetMm = Math.Max(0.0, ReadOptionalDouble(raw, 50.0, "edge_inset_mm"));
            string transition = NormalizeRailingTransition(JsonCodec.GetString(raw, "transition", "continuous"));
            double extraMm = Math.Max(0.0, ReadOptionalDouble(raw, 200.0, "extra_mm", "extra"));
            double extensionMm = Math.Max(0.0, ReadOptionalDouble(raw, 50.0, "extension_mm", "extension"));

            var parsed = new RailingTypeSpecModel
            {
                HeightMm = heightMm,
                SpacingMm = spacingMm,
                EdgeInsetMm = edgeInsetMm,
                Transition = transition,
                ExtraMm = extraMm,
                ExtensionMm = extensionMm
            };

            if (raw.TryGetValue("rails", out var railsObj) && railsObj is IList<object> rawRails)
            {
                foreach (var item in rawRails)
                {
                    if (!(item is Dictionary<string, object> ro))
                        continue;
                    double w = ReadOptionalPositiveDouble(ro, "width_mm", "width");
                    double h = ReadOptionalPositiveDouble(ro, "height_mm", "height");
                    if (w <= 0.0 || h <= 0.0)
                        continue;
                    bool isCircle = string.Equals(
                        (JsonCodec.GetString(ro, "shape", "rectangle") ?? "rectangle").Trim(),
                        "circle",
                        StringComparison.OrdinalIgnoreCase);
                    double rawDepth = Math.Max(0.0, ReadOptionalDouble(ro, 0.0, "depth_mm", "depth"));
                    parsed.Rails.Add(new RailingRailSpec
                    {
                        Name = (JsonCodec.GetString(ro, "name", "Top Rail") ?? "Top Rail").Trim(),
                        IsCircle = isCircle,
                        WidthMm = w,
                        DepthMm = ResolveRailingSectionDepthMm(isCircle, w, rawDepth),
                        HeightMm = h,
                        OffsetMm = ReadOptionalDouble(ro, 0.0, "offset_mm", "offset"),
                        BendMm = Math.Max(0.0, ReadOptionalDouble(ro, 0.0, "bend_mm", "bend")),
                        CornerMm = Math.Max(0.0, ReadOptionalDouble(ro, 0.0, "corner_mm", "corner")),
                        ExtendStartMm = Math.Max(0.0, ReadOptionalDouble(ro, 0.0, "extend_start_mm", "extend_start")),
                        ExtendEndMm = Math.Max(0.0, ReadOptionalDouble(ro, 0.0, "extend_end_mm", "extend_end")),
                        Material = (JsonCodec.GetString(ro, "material", string.Empty) ?? string.Empty).Trim()
                    });
                }
            }

            if (raw.TryGetValue("posts", out var postsObj) && postsObj is IList<object> rawPosts)
            {
                foreach (var item in rawPosts)
                {
                    if (!(item is Dictionary<string, object> po))
                        continue;
                    double w = ReadOptionalPositiveDouble(po, "width_mm", "width");
                    if (w <= 0.0)
                        continue;
                    bool isBaluster = string.Equals(
                        (JsonCodec.GetString(po, "kind", "post") ?? "post").Trim(),
                        "baluster",
                        StringComparison.OrdinalIgnoreCase);
                    bool isCircle = string.Equals(
                        (JsonCodec.GetString(po, "shape", "rectangle") ?? "rectangle").Trim(),
                        "circle",
                        StringComparison.OrdinalIgnoreCase);
                    double rawDepth = Math.Max(0.0, ReadOptionalDouble(po, 0.0, "depth_mm", "depth"));
                    string bottomRail = (JsonCodec.GetString(po, "bottom_rail") ?? JsonCodec.GetString(po, "bottom") ?? string.Empty).Trim();
                    string topRail = (JsonCodec.GetString(po, "top_rail") ?? JsonCodec.GetString(po, "top") ?? string.Empty).Trim();
                    parsed.Posts.Add(new RailingPostSpec
                    {
                        Name = (JsonCodec.GetString(po, "name", string.Empty) ?? string.Empty).Trim(),
                        IsBaluster = isBaluster,
                        IsCircle = isCircle,
                        WidthMm = w,
                        DepthMm = ResolveRailingSectionDepthMm(isCircle, w, rawDepth),
                        SpacingMm = Math.Max(0.0, ReadOptionalDouble(po, 0.0, "spacing_mm", "spacing")),
                        Steps = Math.Max(0, JsonCodec.GetInt(po, "steps", 0)),
                        SkipEnds = JsonCodec.GetBool(po, "skip_ends", false),
                        SkipLandings = JsonCodec.GetBool(po, "skip_landings", false),
                        FlightEnds = JsonCodec.GetBool(po, "flight_ends", false),
                        Justify = NormalizeRailingJustify(JsonCodec.GetString(po, "justify", "spread")),
                        ShiftMm = ReadOptionalDouble(po, 0.0, "shift_mm", "shift"),
                        Single = JsonCodec.GetBool(po, "single", false),
                        BottomRail = string.IsNullOrEmpty(bottomRail) ? null : bottomRail,
                        BottomOffsetMm = ReadOptionalDouble(po, 0.0, "bottom_offset_mm", "bottom_offset"),
                        TopRail = string.IsNullOrEmpty(topRail) ? null : topRail,
                        TopOffsetMm = ReadOptionalDouble(po, 0.0, "top_offset_mm", "top_offset"),
                        OffsetMm = ReadOptionalDouble(po, 0.0, "offset_mm", "offset"),
                        Material = (JsonCodec.GetString(po, "material", string.Empty) ?? string.Empty).Trim()
                    });
                }
            }

            if (raw.TryGetValue("panel", out var panelObj) && panelObj is Dictionary<string, object> pn)
            {
                double t = ReadOptionalPositiveDouble(pn, "thickness_mm", "thickness");
                if (t > 0.0)
                {
                    string topRail = (JsonCodec.GetString(pn, "top_rail") ?? JsonCodec.GetString(pn, "top") ?? string.Empty).Trim();
                    parsed.Panel = new RailingPanelSpec
                    {
                        ThicknessMm = t,
                        OffsetMm = ReadOptionalDouble(pn, 0.0, "offset_mm", "offset"),
                        BottomMm = ReadOptionalDouble(pn, 0.0, "bottom_mm", "bottom"),
                        TopRail = string.IsNullOrEmpty(topRail) ? null : topRail,
                        TopGapMm = ReadOptionalDouble(pn, 0.0, "top_gap_mm", "top_gap"),
                        SideGapMm = ReadOptionalDouble(pn, 0.0, "side_gap_mm", "side_gap"),
                        Material = (JsonCodec.GetString(pn, "material", string.Empty) ?? string.Empty).Trim()
                    };
                }
            }

            if (parsed.HeightMm <= 0.0 && parsed.Rails.Count > 0)
                parsed.HeightMm = parsed.Rails.Max(r => r.HeightMm);

            if (parsed.EffectiveHeightMm <= 0.0 && parsed.Rails.Count == 0 && parsed.Posts.Count == 0 && parsed.Panel == null)
                return false;

            // Legacy expansion matching bimmux-geom::railings::RailingTypeSpec::stack():
            // when rails, posts, and panel are all absent, expand height_mm + optional spacing_mm.
            if (parsed.Rails.Count == 0 && parsed.Posts.Count == 0 && parsed.Panel == null && parsed.HeightMm > 0.0)
            {
                parsed.Rails.Add(new RailingRailSpec
                {
                    Name = "Top Rail",
                    IsCircle = false,
                    WidthMm = 50.0,
                    DepthMm = 50.0,
                    HeightMm = parsed.HeightMm,
                    Material = string.Empty
                });
                if (parsed.SpacingMm > 0.0)
                {
                    parsed.Posts.Add(new RailingPostSpec
                    {
                        Name = "Baluster",
                        IsBaluster = true,
                        IsCircle = false,
                        WidthMm = 20.0,
                        DepthMm = 20.0,
                        SpacingMm = parsed.SpacingMm,
                        TopRail = "Top Rail",
                        Material = string.Empty
                    });
                }
            }

            spec = parsed;
            return true;
        }

        internal static bool TryParseRailingSystemTypeSpec(Dictionary<string, object> sysDef, out RailingTypeSpecModel spec)
        {
            spec = null;
            if (sysDef == null)
                return false;
            string kind = (JsonCodec.GetString(sysDef, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (kind != "railing")
                return false;

            if (sysDef.TryGetValue("railing", out var railingObj) && railingObj is Dictionary<string, object> railingDict)
            {
                var merged = new Dictionary<string, object>(railingDict, StringComparer.Ordinal);
                if (!merged.ContainsKey("height_mm") && !merged.ContainsKey("height") && sysDef.TryGetValue("height_mm", out var topH) && topH != null)
                    merged["height_mm"] = topH;
                return TryParseRailingSpec(merged, out spec);
            }

            return TryParseRailingSpec(sysDef, out spec);
        }

        internal static bool HasInlineRailingTypeSpec(Dictionary<string, object> el)
        {
            if (el == null)
                return false;
            return el.TryGetValue("railing_type", out var rtObj) &&
                   rtObj is Dictionary<string, object> rtDict &&
                   TryParseRailingSpec(rtDict, out _);
        }

        internal static RailingRevitPlan BuildRailingRevitPlan(RailingTypeSpecModel spec)
        {
            if (spec == null)
                throw new ArgumentNullException(nameof(spec));

            var plan = new RailingRevitPlan
            {
                HeightMm = Math.Max(10.0, Math.Round(spec.EffectiveHeightMm, 3))
            };

            void NoteSimplification(string note)
            {
                if (!string.IsNullOrWhiteSpace(note) && !plan.Simplifications.Contains(note, StringComparer.Ordinal))
                    plan.Simplifications.Add(note);
            }

            if (!string.Equals(spec.Transition, "continuous", StringComparison.OrdinalIgnoreCase))
                NoteSimplification($"transition='{spec.Transition}' is not mapped on non-continuous rails");

            // 1. Rails (centered profiles so NonContinuousRailInfo.Height = TopHeight - Depth/2)
            var usedRailNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var railBySourceName = new Dictionary<string, RailingRevitRailPlan>(StringComparer.OrdinalIgnoreCase);

            for (int i = 0; i < spec.Rails.Count; i++)
            {
                var r = spec.Rails[i];
                double depthMm = ResolveRailingSectionDepthMm(r.IsCircle, r.WidthMm, r.DepthMm);
                string baseName = SanitizeRailingMemberName(r.Name, $"Rail {i + 1}");
                string uniqueName = baseName;
                for (int suffix = 2; usedRailNames.Contains(uniqueName); suffix++)
                    uniqueName = $"{baseName} {suffix}";
                usedRailNames.Add(uniqueName);

                double centerH = r.HeightMm - depthMm * 0.5;
                if (centerH < 0.5)
                {
                    centerH = 0.5;
                    NoteSimplification($"rail '{uniqueName}' height clamped to remain above host");
                }
                if (centerH > plan.HeightMm)
                    centerH = plan.HeightMm;

                var rp = new RailingRevitRailPlan
                {
                    Name = uniqueName,
                    SourceName = r.Name ?? uniqueName,
                    IsCircle = r.IsCircle,
                    WidthMm = Math.Round(r.WidthMm, 3),
                    DepthMm = Math.Round(depthMm, 3),
                    CenterHeightMm = Math.Round(centerH, 3),
                    TopHeightMm = Math.Round(r.HeightMm, 3),
                    OffsetMm = Math.Round(r.OffsetMm, 3),
                    Material = (r.Material ?? string.Empty).Trim()
                };
                plan.Rails.Add(rp);
                if (!string.IsNullOrWhiteSpace(r.Name) && !railBySourceName.ContainsKey(r.Name.Trim()))
                    railBySourceName[r.Name.Trim()] = rp;
                if (!railBySourceName.ContainsKey(uniqueName))
                    railBySourceName[uniqueName] = rp;

                if (r.ExtendStartMm > 0.1 || r.ExtendEndMm > 0.1)
                    NoteSimplification($"rail '{uniqueName}' end extensions (extend_start_mm/extend_end_mm) are not supported on non-continuous rails");
                if (r.BendMm > 0.1)
                    NoteSimplification($"rail '{uniqueName}' bend_mm is not supported on non-continuous rails");
                if (r.CornerMm > 0.1)
                    NoteSimplification($"rail '{uniqueName}' corner_mm is not supported on non-continuous rails");
            }

            (string BaseRef, double BaseOffsetMm, string TopRef, double TopOffsetMm) ResolveVerticalRefs(
                string bottomRailName,
                double bottomOffsetMm,
                string topRailName,
                double topOffsetMm)
            {
                string bRef = null;
                double bOff = bottomOffsetMm;
                if (!string.IsNullOrWhiteSpace(bottomRailName) &&
                    railBySourceName.TryGetValue(bottomRailName.Trim(), out var bRail))
                {
                    bRef = bRail.Name;
                    bOff = bRail.DepthMm * 0.5 + bottomOffsetMm;
                }

                string tRef = null;
                double tOff = plan.HeightMm + topOffsetMm;
                if (!string.IsNullOrWhiteSpace(topRailName) &&
                    railBySourceName.TryGetValue(topRailName.Trim(), out var tRail))
                {
                    tRef = tRail.Name;
                    tOff = -tRail.DepthMm * 0.5 + topOffsetMm;
                }

                return (bRef, Math.Round(bOff, 3), tRef, Math.Round(tOff, 3));
            }

            RailingRevitBalusterEntry MakePostOrBalusterEntry(RailingPostSpec p, double distanceMm, string fallbackName)
            {
                var v = ResolveVerticalRefs(p.BottomRail, p.BottomOffsetMm, p.TopRail, p.TopOffsetMm);
                double depthMm = ResolveRailingSectionDepthMm(p.IsCircle, p.WidthMm, p.DepthMm);
                return new RailingRevitBalusterEntry
                {
                    Name = SanitizeRailingMemberName(p.Name, fallbackName),
                    IsPanel = false,
                    IsPost = !p.IsBaluster,
                    IsCircle = p.IsCircle,
                    WidthMm = Math.Round(p.WidthMm, 3),
                    DepthMm = Math.Round(depthMm, 3),
                    DistanceMm = Math.Round(distanceMm, 3),
                    OffsetMm = Math.Round(p.OffsetMm, 3),
                    BaseRef = v.BaseRef,
                    BaseOffsetMm = v.BaseOffsetMm,
                    TopRef = v.TopRef,
                    TopOffsetMm = v.TopOffsetMm,
                    Material = (p.Material ?? string.Empty).Trim()
                };
            }

            // 2. Posts & balusters
            var postGroups = spec.Posts.Where(p => !p.IsBaluster).ToList();
            var balusterGroups = spec.Posts.Where(p => p.IsBaluster).ToList();

            if (postGroups.Count > 1)
                NoteSimplification($"multiple post definitions ({postGroups.Count}); only the first post group is applied");
            if (balusterGroups.Count > 1)
                NoteSimplification($"multiple baluster definitions ({balusterGroups.Count}); only the first baluster group is applied");

            var primaryPost = postGroups.FirstOrDefault();
            var primaryBaluster = balusterGroups.FirstOrDefault();

            foreach (var p in new[] { primaryPost, primaryBaluster }.Where(x => x != null))
            {
                string label = string.IsNullOrWhiteSpace(p.Name) ? (p.IsBaluster ? "baluster" : "post") : p.Name;
                if (p.SkipLandings) NoteSimplification($"{label} skip_landings is not supported in Revit railing types");
                if (p.FlightEnds) NoteSimplification($"{label} flight_ends is not supported in Revit railing types");
                if (p.Single) NoteSimplification($"{label} single placement is not supported in Revit railing types");
                if (Math.Abs(p.ShiftMm) > 0.1) NoteSimplification($"{label} shift_mm is not supported in Revit railing types");
                if (p.Steps > 1) NoteSimplification($"{label} steps={p.Steps} cannot be represented as balusters per tread in Revit");
            }

            // Start / Corner / End posts
            if (primaryPost != null && !primaryPost.SkipEnds)
            {
                var postEntry = MakePostOrBalusterEntry(primaryPost, 0.0, "Post");
                plan.StartPost = postEntry;
                plan.CornerPost = postEntry;
                plan.EndPost = postEntry;
            }

            else if (primaryPost == null && primaryBaluster != null && !primaryBaluster.Single &&
                     string.Equals(NormalizeRailingJustify(primaryBaluster.Justify), "spread", StringComparison.Ordinal))
            {
                // Without posts, evenly spread balusters also stand at the ends and corners.
                var endEntry = MakePostOrBalusterEntry(primaryBaluster, 0.0, "Baluster");
                endEntry.IsPost = true;
                plan.StartPost = endEntry;
                plan.CornerPost = endEntry;
                plan.EndPost = endEntry;
            }

            // Stair baluster per tread (steps == 1)
            var perTreadSpec = (primaryBaluster != null && primaryBaluster.Steps == 1)
                ? primaryBaluster
                : (primaryPost != null && primaryPost.Steps == 1 ? primaryPost : null);
            if (perTreadSpec != null)
            {
                plan.UseBalusterPerTread = true;
                plan.BalusterPerTreadNumber = 1;
                plan.PerTreadBaluster = MakePostOrBalusterEntry(perTreadSpec, 0.0, perTreadSpec.IsBaluster ? "Baluster" : "Post");
            }

            // Main BalusterPattern
            bool hasMidPost = primaryPost != null && primaryPost.SpacingMm > 1.0;
            bool hasBaluster = primaryBaluster != null && primaryBaluster.SpacingMm > 1.0;
            bool hasPanel = spec.Panel != null && spec.Panel.ThicknessMm > 0.1;

            plan.Justification = NormalizeRailingJustify(primaryBaluster?.Justify ?? primaryPost?.Justify ?? "spread");

            if (hasPanel)
            {
                if (hasMidPost)
                {
                    double bayMm = primaryPost.SpacingMm;
                    double postDepthMm = ResolveRailingSectionDepthMm(primaryPost.IsCircle, primaryPost.WidthMm, primaryPost.DepthMm);
                    double panelWidthMm = bayMm - postDepthMm - 2.0 * spec.Panel.SideGapMm;
                    if (panelWidthMm >= 10.0)
                    {
                        var pv = ResolveVerticalRefs(null, spec.Panel.BottomMm, spec.Panel.TopRail, -spec.Panel.TopGapMm);
                        double halfBay = Math.Round(bayMm * 0.5, 3);
                        plan.Pattern.Add(new RailingRevitBalusterEntry
                        {
                            Name = "Panel",
                            IsPanel = true,
                            IsPost = false,
                            IsCircle = false,
                            WidthMm = Math.Round(spec.Panel.ThicknessMm, 3),
                            DepthMm = Math.Round(panelWidthMm, 3),
                            DistanceMm = halfBay,
                            OffsetMm = Math.Round(spec.Panel.OffsetMm, 3),
                            BaseRef = pv.BaseRef,
                            BaseOffsetMm = pv.BaseOffsetMm,
                            TopRef = pv.TopRef,
                            TopOffsetMm = pv.TopOffsetMm,
                            Material = (spec.Panel.Material ?? string.Empty).Trim()
                        });
                        plan.Pattern.Add(MakePostOrBalusterEntry(primaryPost, halfBay, "Post"));
                        plan.PatternEndSpaceMm = 0.0;
                        if (hasBaluster)
                            NoteSimplification("balusters combined with infill panel are omitted in Revit baluster pattern");
                    }
                    else
                    {
                        NoteSimplification($"infill panel width ({FormatSizeMm(panelWidthMm)} mm) is too small for post spacing {FormatSizeMm(bayMm)} mm; panel not transferred");
                        hasPanel = false;
                    }
                }
                else
                {
                    NoteSimplification($"infill panel (thickness {FormatSizeMm(spec.Panel.ThicknessMm)} mm) has no post spacing_mm for Revit baluster panel bays; panel not transferred");
                    hasPanel = false;
                }
            }

            if (!hasPanel)
            {
                if (hasMidPost && hasBaluster)
                {
                    double bayMm = primaryPost.SpacingMm;
                    double balMm = primaryBaluster.SpacingMm;
                    int subdivisions = Math.Max(1, (int)Math.Round(bayMm / balMm));
                    if (subdivisions == 1)
                    {
                        plan.Pattern.Add(MakePostOrBalusterEntry(primaryPost, bayMm, "Post"));
                        if (balMm < bayMm * 0.99 || balMm > bayMm * 1.01)
                            NoteSimplification($"baluster spacing ({FormatSizeMm(balMm)} mm) merged into post bay ({FormatSizeMm(bayMm)} mm)");
                    }
                    else if (subdivisions <= MaxBalusterPatternSubdivisions)
                    {
                        double stepMm = Math.Round(bayMm / subdivisions, 3);
                        for (int k = 0; k < subdivisions - 1; k++)
                            plan.Pattern.Add(MakePostOrBalusterEntry(primaryBaluster, stepMm, $"Baluster {k + 1}"));
                        plan.Pattern.Add(MakePostOrBalusterEntry(primaryPost, stepMm, "Post"));
                    }
                    else
                    {
                        NoteSimplification($"intermediate post spacing ({FormatSizeMm(bayMm)} mm) vs baluster spacing ({FormatSizeMm(balMm)} mm) exceeds {MaxBalusterPatternSubdivisions} pattern entries; intermediate posts omitted");
                        plan.Pattern.Add(MakePostOrBalusterEntry(primaryBaluster, balMm, "Baluster"));
                    }
                    plan.PatternEndSpaceMm = 0.0;
                }
                else if (hasBaluster)
                {
                    plan.Pattern.Add(MakePostOrBalusterEntry(primaryBaluster, primaryBaluster.SpacingMm, "Baluster"));
                    plan.PatternEndSpaceMm = 0.0;
                }
                else if (hasMidPost)
                {
                    plan.Pattern.Add(MakePostOrBalusterEntry(primaryPost, primaryPost.SpacingMm, "Post"));
                    plan.PatternEndSpaceMm = 0.0;
                }
            }

            return plan;
        }

        /// <summary>
        /// Stable 12-hex hash of the Revit-applied railing plan so edits to height, rails, posts, balusters, or
        /// panels trigger an in-place update of our own type, while an unchanged or pulled-back spec gives noop.
        /// </summary>
        internal static string ComputeRailingPlanHash(RailingRevitPlan plan)
        {
            var sb = new StringBuilder();
            string N(double v) => Math.Round(v, 2).ToString("0.##", CultureInfo.InvariantCulture);
            string S(string v) => (v ?? string.Empty).Trim().ToLowerInvariant();

            sb.Append("h=").Append(N(plan.HeightMm));
            sb.Append("|j=").Append(S(plan.Justification));
            sb.Append("|es=").Append(N(plan.PatternEndSpaceMm));
            sb.Append("|pt=").Append(plan.UseBalusterPerTread ? plan.BalusterPerTreadNumber : 0);

            sb.Append("|rails=");
            foreach (var r in plan.Rails)
            {
                sb.Append('[').Append(S(r.Name)).Append(',')
                  .Append(r.IsCircle ? 'c' : 'r').Append(',')
                  .Append(N(r.WidthMm)).Append(',').Append(N(r.DepthMm)).Append(',')
                  .Append(N(r.CenterHeightMm)).Append(',').Append(N(r.OffsetMm)).Append(',')
                  .Append(S(r.Material)).Append(']');
            }

            void AppendEntry(string tag, RailingRevitBalusterEntry e, bool distinguishPost)
            {
                sb.Append('|').Append(tag).Append('=');
                if (e == null)
                {
                    sb.Append("none");
                    return;
                }
                char kindTag = e.IsPanel ? 'p' : (distinguishPost && e.IsPost ? 's' : 'b');
                sb.Append(kindTag).Append(',')
                  .Append(e.IsCircle ? 'c' : 'r').Append(',')
                  .Append(N(e.WidthMm)).Append(',').Append(N(e.DepthMm)).Append(',')
                  .Append(N(e.DistanceMm)).Append(',').Append(N(e.OffsetMm)).Append(',')
                  .Append(S(e.BaseRef)).Append(',').Append(N(e.BaseOffsetMm)).Append(',')
                  .Append(S(e.TopRef)).Append(',').Append(N(e.TopOffsetMm)).Append(',')
                  .Append(S(e.Material));
            }

            AppendEntry("sp", plan.StartPost, distinguishPost: true);
            AppendEntry("cp", plan.CornerPost, distinguishPost: true);
            AppendEntry("ep", plan.EndPost, distinguishPost: true);
            AppendEntry("tb", plan.PerTreadBaluster, distinguishPost: false);
            sb.Append("|pat=");
            for (int i = 0; i < plan.Pattern.Count; i++)
                AppendEntry(i.ToString(CultureInfo.InvariantCulture), plan.Pattern[i], distinguishPost: false);

            using (var sha = SHA256.Create())
            {
                byte[] bytes = sha.ComputeHash(Encoding.UTF8.GetBytes(sb.ToString()));
                var hex = new StringBuilder(12);
                for (int i = 0; i < 6; i++)
                    hex.Append(bytes[i].ToString("x2", CultureInfo.InvariantCulture));
                return hex.ToString();
            }
        }

        /// <summary>
        /// Pure-managed metric template path candidate enumerator for railing profile, baluster-post, and
        /// baluster-panel templates. Imperial template directories are always excluded.
        /// </summary>
        internal static List<string> FindRailingTemplateCandidates(
            RailingTemplateKind kind,
            string revitVersion,
            string appTemplatePath,
            string envOverride,
            string commonAppData,
            IEnumerable<string> extraSubdirs = null)
        {
            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            var baseNames = RailingTemplateBaseNames[kind];
            var subdirs = new List<string> { string.Empty, "English", "Russian", "German", "Italian", "Polish", "Spanish", "French" };
            if (extraSubdirs != null)
            {
                foreach (var sd in extraSubdirs)
                {
                    if (!string.IsNullOrWhiteSpace(sd) && !subdirs.Contains(sd, StringComparer.OrdinalIgnoreCase))
                        subdirs.Add(sd);
                }
            }

            void AddCandidate(string path)
            {
                if (string.IsNullOrWhiteSpace(path))
                    return;
                string trimmed = path.Trim();
                if (IsImperialTemplatePath(trimmed))
                    return;
                if (seen.Add(trimmed))
                    results.Add(trimmed);
            }

            void ExpandRoot(string root)
            {
                if (string.IsNullOrWhiteSpace(root))
                    return;
                string trimmed = root.Trim();
                if (trimmed.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    AddCandidate(trimmed);
                    return;
                }
                foreach (var bn in baseNames)
                {
                    foreach (var sd in subdirs)
                        AddCandidate(string.IsNullOrEmpty(sd) ? Path.Combine(trimmed, bn) : Path.Combine(trimmed, sd, bn));
                }
            }

            ExpandRoot(envOverride);
            ExpandRoot(appTemplatePath);
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                ExpandRoot(Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates"));
            }

            return results;
        }

        internal static Dictionary<string, object> BuildPulledRailingSystemTypeDict(string typeName, RailingTypeSpecModel spec)
        {
            var specObj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["height_mm"] = Math.Round(spec.EffectiveHeightMm, 3)
            };

            var railsOut = new List<object>(spec.Rails.Count);
            foreach (var r in spec.Rails)
            {
                var ro = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["name"] = r.Name,
                    ["width_mm"] = Math.Round(r.WidthMm, 3),
                    ["depth_mm"] = Math.Round(ResolveRailingSectionDepthMm(r.IsCircle, r.WidthMm, r.DepthMm), 3),
                    ["height_mm"] = Math.Round(r.HeightMm, 3)
                };
                if (r.IsCircle) ro["shape"] = "circle";
                if (Math.Abs(r.OffsetMm) > 0.05) ro["offset_mm"] = Math.Round(r.OffsetMm, 3);
                if (!string.IsNullOrWhiteSpace(r.Material)) ro["material"] = r.Material;
                railsOut.Add(ro);
            }
            specObj["rails"] = railsOut;

            var postsOut = new List<object>(spec.Posts.Count);
            foreach (var p in spec.Posts)
            {
                var po = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = p.IsBaluster ? "baluster" : "post",
                    ["width_mm"] = Math.Round(p.WidthMm, 3),
                    ["depth_mm"] = Math.Round(ResolveRailingSectionDepthMm(p.IsCircle, p.WidthMm, p.DepthMm), 3)
                };
                if (!string.IsNullOrWhiteSpace(p.Name)) po["name"] = p.Name;
                if (p.IsCircle) po["shape"] = "circle";
                if (p.SpacingMm > 0.05) po["spacing_mm"] = Math.Round(p.SpacingMm, 3);
                if (p.Steps > 0) po["steps"] = p.Steps;
                if (p.SkipEnds) po["skip_ends"] = true;
                string normJ = NormalizeRailingJustify(p.Justify);
                if (!string.Equals(normJ, "spread", StringComparison.Ordinal)) po["justify"] = normJ;
                if (!string.IsNullOrWhiteSpace(p.BottomRail)) po["bottom_rail"] = p.BottomRail;
                if (Math.Abs(p.BottomOffsetMm) > 0.05) po["bottom_offset_mm"] = Math.Round(p.BottomOffsetMm, 3);
                if (!string.IsNullOrWhiteSpace(p.TopRail)) po["top_rail"] = p.TopRail;
                if (Math.Abs(p.TopOffsetMm) > 0.05) po["top_offset_mm"] = Math.Round(p.TopOffsetMm, 3);
                if (Math.Abs(p.OffsetMm) > 0.05) po["offset_mm"] = Math.Round(p.OffsetMm, 3);
                if (!string.IsNullOrWhiteSpace(p.Material)) po["material"] = p.Material;
                postsOut.Add(po);
            }
            specObj["posts"] = postsOut;

            if (spec.Panel != null && spec.Panel.ThicknessMm > 0.05)
            {
                var pn = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["thickness_mm"] = Math.Round(spec.Panel.ThicknessMm, 3)
                };
                if (Math.Abs(spec.Panel.OffsetMm) > 0.05) pn["offset_mm"] = Math.Round(spec.Panel.OffsetMm, 3);
                if (Math.Abs(spec.Panel.BottomMm) > 0.05) pn["bottom_mm"] = Math.Round(spec.Panel.BottomMm, 3);
                if (!string.IsNullOrWhiteSpace(spec.Panel.TopRail)) pn["top_rail"] = spec.Panel.TopRail;
                if (Math.Abs(spec.Panel.TopGapMm) > 0.05) pn["top_gap_mm"] = Math.Round(spec.Panel.TopGapMm, 3);
                if (Math.Abs(spec.Panel.SideGapMm) > 0.05) pn["side_gap_mm"] = Math.Round(spec.Panel.SideGapMm, 3);
                if (!string.IsNullOrWhiteSpace(spec.Panel.Material)) pn["material"] = spec.Panel.Material;
                specObj["panel"] = pn;
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "railing",
                ["name"] = typeName,
                ["height_mm"] = Math.Round(spec.EffectiveHeightMm, 3),
                ["railing"] = specObj
            };
        }

        private static double ReadOptionalDouble(Dictionary<string, object> dict, double fallback, params string[] keys)
        {
            if (dict == null)
                return fallback;
            foreach (var key in keys)
            {
                if (dict.TryGetValue(key, out var v) && v != null)
                {
                    try
                    {
                        double d = Convert.ToDouble(v, CultureInfo.InvariantCulture);
                        if (!double.IsNaN(d) && !double.IsInfinity(d))
                            return d;
                    }
                    catch { }
                }
            }
            return fallback;
        }

        private static double ReadOptionalPositiveDouble(Dictionary<string, object> dict, params string[] keys)
        {
            double val = ReadOptionalDouble(dict, 0.0, keys);
            return val > 0.0 ? val : 0.0;
        }

        // ------------------------------------------------------------------
        // Live Revit: Pass 0 and element-level railing type resolution
        // ------------------------------------------------------------------

        private static bool IsOwnRailingType(Element type, out string storedHash) =>
            TryParseOwnRailingTypeMark(type?.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.AsString(), out storedHash);

        private static bool EnsureRailingSystemType(BimBuildContext b, Dictionary<string, object> sysDef, string name)
        {
            if (!TryParseRailingSystemTypeSpec(sysDef, out var spec))
                return false;

            b.RailingSpecsByName[name] = spec;
            var rt = EnsureOwnRailingType(b, name, spec, syncKey: name, out bool createdOrUpdated);
            if (rt != null)
                b.ResolvedRailingTypeNames[name] = rt.Name;
            return createdOrUpdated;
        }

        private static RailingType ResolveRailingTypeForElement(BimBuildContext b, Dictionary<string, object> el, string syncKey)
        {
            string requestedName = JsonCodec.GetString(el, "type_name")?.Trim();

            // 1. Inline railing_type spec on the element takes precedence when present.
            if (el.TryGetValue("railing_type", out var inlineObj) &&
                inlineObj is Dictionary<string, object> inlineDict &&
                TryParseRailingSpec(inlineDict, out var inlineSpec))
            {
                string baseName = string.IsNullOrEmpty(requestedName)
                    ? "bimmux Railing " + FormatSizeMm(inlineSpec.EffectiveHeightMm)
                    : requestedName;
                var own = EnsureOwnRailingType(b, baseName, inlineSpec, syncKey, out _);
                if (own != null)
                    return own;
            }

            // 2. Previously resolved system_types[kind="railing"] in Pass 0.
            if (!string.IsNullOrEmpty(requestedName))
            {
                if (b.ResolvedRailingTypeNames.TryGetValue(requestedName, out var resolvedName))
                {
                    var resolved = b.RailingTypes.FirstOrDefault(t =>
                        t != null && t.IsValidObject && string.Equals(t.Name, resolvedName, StringComparison.OrdinalIgnoreCase));
                    if (resolved != null)
                        return resolved;
                }

                if (b.RailingSpecsByName.TryGetValue(requestedName, out var sysSpec))
                {
                    var own = EnsureOwnRailingType(b, requestedName, sysSpec, syncKey, out _);
                    if (own != null)
                    {
                        b.ResolvedRailingTypeNames[requestedName] = own.Name;
                        return own;
                    }
                }
            }

            // 3. No spec: keep existing fallback/exact resolution behavior with its warning.
            return ResolveRailingType(b, requestedName, syncKey);
        }

        /// <summary>
        /// Distance from the edge of the stair to the railing axis: the element's own value, else the one of its type.
        /// Null when the IR does not describe the type, so the Revit value stays.
        /// </summary>
        private static double? ResolveRailingEdgeInsetMm(BimBuildContext b, Dictionary<string, object> el)
        {
            double own = ReadOptionalDouble(el, -1.0, "edge_inset_mm");
            if (own >= 0.0)
                return own;
            if (el.TryGetValue("railing_type", out var inlineObj) &&
                inlineObj is Dictionary<string, object> inlineDict &&
                TryParseRailingSpec(inlineDict, out var inlineSpec))
                return inlineSpec.EdgeInsetMm;
            string typeName = JsonCodec.GetString(el, "type_name")?.Trim();
            return !string.IsNullOrEmpty(typeName) && b.RailingSpecsByName.TryGetValue(typeName, out var spec)
                ? spec.EdgeInsetMm
                : (double?)null;
        }

        private static void ApplyStairRailingInset(BimBuildContext b, Railing railing, Dictionary<string, object> el)
        {
            var inset = ResolveRailingEdgeInsetMm(b, el);
            var p = railing?.get_Parameter(BuiltInParameter.STAIRS_RAILING_PLACEMENT_OFFSET);
            if (inset.HasValue && p != null && !p.IsReadOnly)
                p.Set(inset.Value / 304.8);
        }

        private static RailingType EnsureOwnRailingType(
            BimBuildContext b,
            string requestedName,
            RailingTypeSpecModel spec,
            string syncKey,
            out bool createdOrUpdated)
        {
            createdOrUpdated = false;
            var plan = BuildRailingRevitPlan(spec);
            string planHash = ComputeRailingPlanHash(plan);
            string size = FormatSizeMm(plan.HeightMm);
            string baseName = OwnTypeName(requestedName, "bimmux Railing " + size);

            RailingType Find(string n) =>
                b.RailingTypes.FirstOrDefault(t =>
                    t != null && t.IsValidObject && string.Equals(t.Name, n, StringComparison.OrdinalIgnoreCase));

            bool Fits(string n)
            {
                var t = Find(n);
                if (t == null)
                    return false;
                if (IsOwnRailingType(t, out var storedHash))
                {
                    if (string.Equals(BareRailingHash(storedHash), planHash, StringComparison.OrdinalIgnoreCase))
                        return true;
                    // Rewrite our own type only when no railing with another description uses it.
                    return !b.AppliedOwnRailingTypes.Contains(t.Name) &&
                        CanRewriteOwnRailingType(storedHash, planHash, WantedHashesOfRailingTypeUsers(b, t), b.WantedRailings.Hashes);
                }
                // Never modify a foreign type, but reuse it untouched if its exact geometry already matches the spec.
                if (TryReadRailingTypeSpec(b.Doc, t, isOwn: false, out var foreignSpec) &&
                    string.Equals(ComputeRailingPlanHash(BuildRailingRevitPlan(foreignSpec)), planHash, StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
                return false;
            }

            string targetName = PickOwnTypeName(baseName, size, n => Find(n) != null, Fits);
            var existing = Find(targetName);

            if (existing != null)
            {
                if (!IsOwnRailingType(existing, out var existingHash))
                {
                    // Exact match to an untouched foreign type.
                    return existing;
                }
                bool samePlan = string.Equals(BareRailingHash(existingHash), planHash, StringComparison.OrdinalIgnoreCase);
                // An incomplete type is built again once per apply.
                if (samePlan && (!IsIncompleteRailingHash(existingHash) || b.AppliedOwnRailingTypes.Contains(existing.Name)))
                {
                    b.AppliedOwnRailingTypes.Add(existing.Name);
                    return existing;
                }
                // Update our own type in place to match the edited spec, or finish an incomplete one.
                ApplyRailingPlanToType(b, existing, plan, planHash, syncKey);
                b.AppliedOwnRailingTypes.Add(existing.Name);
                createdOrUpdated = true;
                return existing;
            }

            // Duplicate from a seed RailingType (prefer one with >= 1 baluster in BalusterPattern so DuplicateBaluster works).
            var seed = b.RailingTypes
                .Where(t => t != null && t.IsValidObject)
                .FirstOrDefault(t =>
                {
                    try { return (t.BalusterPlacement?.BalusterPattern?.GetBalusterCount() ?? 0) > 0; }
                    catch { return false; }
                })
                ?? b.RailingTypes.FirstOrDefault(t => t != null && t.IsValidObject);

            if (seed == null)
            {
                WarnRailingTypeOnce(b, targetName, syncKey,
                    $"No existing RailingType in document to duplicate '{targetName}' from.");
                return null;
            }

            RailingType created;
            try
            {
                created = seed.Duplicate(targetName) as RailingType;
            }
            catch (Exception ex)
            {
                WarnRailingTypeOnce(b, targetName, syncKey,
                    $"Failed duplicating seed RailingType '{seed.Name}' to '{targetName}': {ex.Message}");
                return null;
            }

            if (created == null)
                return null;

            b.RailingTypes.Add(created);
            ApplyRailingPlanToType(b, created, plan, planHash, syncKey);
            b.AppliedOwnRailingTypes.Add(created.Name);
            createdOrUpdated = true;
            return created;
        }

        private static void ApplyRailingPlanToType(
            BimBuildContext b,
            RailingType rt,
            RailingRevitPlan plan,
            string planHash,
            string syncKey)
        {
            var typeIssues = new List<string>(plan.Simplifications);
            double heightFt = plan.HeightMm / 304.8;

            // 1. Switch off seed primary and secondary handrails.
            try
            {
                if (rt.PrimaryHandrailType != null &&
                    rt.PrimaryHandrailType != ElementId.InvalidElementId &&
                    rt.PrimaryHandRailPosition != HandRailPosition.None)
                {
                    rt.PrimaryHandRailPosition = HandRailPosition.None;
                }
            }
            catch (Exception ex)
            {
                typeIssues.Add($"could not disable primary handrail ({ex.Message})");
            }

            try
            {
                if (rt.SecondaryHandrailType != null &&
                    rt.SecondaryHandrailType != ElementId.InvalidElementId &&
                    rt.SecondaryHandRailPosition != HandRailPosition.None)
                {
                    rt.SecondaryHandRailPosition = HandRailPosition.None;
                }
            }
            catch (Exception ex)
            {
                typeIssues.Add($"could not disable secondary handrail ({ex.Message})");
            }

            // 2. Set height and switch off continuous Top Rail so there is no double rail.
            var hasTopRailParam = rt.get_Parameter(BuiltInParameter.RAILING_SYSTEM_HAS_TOP_RAIL);
            if (hasTopRailParam != null && !hasTopRailParam.IsReadOnly)
            {
                hasTopRailParam.Set(0);
            }
            else
            {
                try { rt.TopRailType = ElementId.InvalidElementId; } catch { }
            }

            var railHeightParam = rt.get_Parameter(BuiltInParameter.STAIRS_RAILING_HEIGHT);
            if (railHeightParam != null && !railHeightParam.IsReadOnly)
                railHeightParam.Set(heightFt);

            // Without a top rail Revit reports the height parameters as read-only, but the property still sets the height.
            // Rails above this height are rejected, so set it before the rails.
            try
            {
                if (Math.Abs(rt.TopRailHeight - heightFt) > 1e-9)
                    rt.TopRailHeight = heightFt;
            }
            catch (Exception ex)
            {
                typeIssues.Add($"could not set the height {FormatSizeMm(plan.HeightMm)} mm ({ex.Message})");
            }

            // 3. Reset baluster/post rail references to Host before clearing existing non-continuous rails.
            string hostRef = BalusterInfo.GetReferenceNameForHost();
            string topRailRef = BalusterInfo.GetReferenceNameForTopRail();

            var bp = rt.BalusterPlacement;
            if (bp != null)
            {
                ResetBalusterRefsToHost(bp.PostPattern?.StartPost, hostRef, heightFt);
                ResetBalusterRefsToHost(bp.PostPattern?.CornerPost, hostRef, heightFt);
                ResetBalusterRefsToHost(bp.PostPattern?.EndPost, hostRef, heightFt);
                var existingPat = bp.BalusterPattern;
                if (existingPat != null)
                {
                    for (int i = 0; i < existingPat.GetBalusterCount(); i++)
                        ResetBalusterRefsToHost(existingPat.GetBaluster(i), hostRef, heightFt);
                }
            }

            // 4. Rebuild NonContinuousRailStructure.
            var actualRailNames = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            var railStruct = rt.RailStructure;
            if (railStruct != null)
            {
                for (int i = railStruct.GetNonContinuousRailCount() - 1; i >= 0; i--)
                    railStruct.RemoveNonContinuousRail(i);

                var usedActualNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach (var r in plan.Rails)
                {
                    string actualName = r.Name;
                    if (string.Equals(actualName, hostRef, StringComparison.OrdinalIgnoreCase) ||
                        string.Equals(actualName, topRailRef, StringComparison.OrdinalIgnoreCase) ||
                        usedActualNames.Contains(actualName))
                    {
                        for (int k = 1; ; k++)
                        {
                            string cand = $"{r.Name} {k}";
                            if (!string.Equals(cand, hostRef, StringComparison.OrdinalIgnoreCase) &&
                                !string.Equals(cand, topRailRef, StringComparison.OrdinalIgnoreCase) &&
                                !usedActualNames.Contains(cand))
                            {
                                actualName = cand;
                                break;
                            }
                        }
                    }

                    double railHFt = Math.Min(r.CenterHeightMm / 304.8, heightFt);
                    double railOffFt = r.OffsetMm / 304.8;
                    NonContinuousRailInfo railInfo = null;
                    try
                    {
                        railInfo = railStruct.AddNonContinuousRail(actualName, railHFt, railOffFt);
                    }
                    catch (Exception ex)
                    {
                        typeIssues.Add($"failed adding rail '{r.Name}' at {FormatSizeMm(r.TopHeightMm)} mm ({ex.Message})");
                        continue;
                    }

                    usedActualNames.Add(actualName);
                    actualRailNames[r.Name] = actualName;

                    var profileSym = EnsureOwnRailProfileSymbol(b, r.IsCircle, r.WidthMm, r.DepthMm, rt.Name, typeIssues);
                    if (profileSym != null && railInfo.IsValidNonContinuousRailProfile(profileSym.Id))
                    {
                        railInfo.ProfileId = profileSym.Id;
                    }
                    else if (profileSym == null)
                    {
                        typeIssues.Add($"rail '{r.Name}' uses default profile because custom profile family could not be built");
                    }
                    else
                    {
                        typeIssues.Add($"rail '{r.Name}' uses default profile because Revit did not accept '{profileSym.Name}'");
                    }

                    if (!string.IsNullOrWhiteSpace(r.Material))
                    {
                        var matId = ResolveMaterialId(b, r.Material, syncKey);
                        if (matId != ElementId.InvalidElementId && railInfo.IsValidNonContinuousRailMaterial(matId))
                            railInfo.MaterialId = matId;
                    }
                }
            }

            // 5. Configure BalusterPlacement (posts, main pattern, per-tread balusters).
            if (bp != null)
            {
                ApplyPostPattern(b, bp.PostPattern, plan, actualRailNames, hostRef, rt.Name, typeIssues);
                ApplyBalusterPattern(b, bp.BalusterPattern, plan, actualRailNames, hostRef, rt.Name, typeIssues);

                if (plan.UseBalusterPerTread && plan.PerTreadBaluster != null)
                {
                    var sym = EnsureBalusterEntrySymbol(b, plan.PerTreadBaluster, rt.Name, typeIssues);
                    if (sym != null)
                    {
                        bp.UseBalusterPerTreadOnStairs = true;
                        bp.BalusterPerTreadNumber = Math.Max(1, plan.BalusterPerTreadNumber);
                        bp.BalusterPerTreadFamilyId = sym.Id;
                    }
                    else
                    {
                        bp.UseBalusterPerTreadOnStairs = false;
                    }
                }
                else
                {
                    bp.UseBalusterPerTreadOnStairs = false;
                }
            }

            // 6. Stamp Type Comments with own mark + spec hash. Everything beyond the expected simplifications is a failure.
            bool incomplete = typeIssues.Count > plan.Simplifications.Count;
            rt.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.Set(FormatOwnRailingTypeMark(planHash, incomplete));

            if (typeIssues.Count > 0)
            {
                WarnRailingTypeOnce(
                    b,
                    rt.Name,
                    syncKey,
                    $"Railing type '{rt.Name}' {(incomplete ? "is incomplete and will be built again by the next apply" : "simplified for Revit")}: " +
                    $"{string.Join("; ", typeIssues.Distinct(StringComparer.Ordinal))}.");
            }
        }

        private static void ResetBalusterRefsToHost(BalusterInfo info, string hostRef, double heightFt)
        {
            if (info == null || !info.IsValidObject)
                return;
            try
            {
                info.BaseReferenceName = hostRef;
                info.BaseOffset = 0.0;
                info.TopReferenceName = hostRef;
                info.TopOffset = heightFt;
            }
            catch { }
        }

        private static void ApplyPostPattern(
            BimBuildContext b,
            PostPattern pp,
            RailingRevitPlan plan,
            Dictionary<string, string> actualRailNames,
            string hostRef,
            string railingTypeName,
            List<string> typeIssues)
        {
            if (pp == null)
                return;

            ApplyBalusterInfo(b, pp.StartPost, plan.StartPost, isPost: true, actualRailNames, hostRef, railingTypeName, typeIssues);
            ApplyBalusterInfo(b, pp.CornerPost, plan.CornerPost, isPost: true, actualRailNames, hostRef, railingTypeName, typeIssues);
            ApplyBalusterInfo(b, pp.EndPost, plan.EndPost, isPost: true, actualRailNames, hostRef, railingTypeName, typeIssues);
            try
            {
                pp.CornerPostCondition = plan.CornerPost != null
                    ? BreakCornerCondition.EachSegmentEnd
                    : BreakCornerCondition.Never;
            }
            catch { }
        }

        private static void ApplyBalusterPattern(
            BimBuildContext b,
            BalusterPattern pat,
            RailingRevitPlan plan,
            Dictionary<string, string> actualRailNames,
            string hostRef,
            string railingTypeName,
            List<string> typeIssues)
        {
            if (pat == null)
                return;

            try { pat.DistributionJustification = MapPatternJustification(plan.Justification); } catch { }
            try { pat.BreakPattern = BreakPatternCondition.EachSegmentEnd; } catch { }
            try { pat.EndSpace = Math.Max(0.0, plan.PatternEndSpaceMm / 304.8); } catch { }
            try { pat.ExcessLengthFillBalusterId = ElementId.InvalidElementId; } catch { }

            // Pre-resolve symbols so a failed panel family collapses cleanly into the post spacing instead of leaving half-spacing.
            var resolvedEntries = new List<(RailingRevitBalusterEntry Entry, FamilySymbol Symbol)>();
            double carryDistanceMm = 0.0;
            foreach (var entry in plan.Pattern)
            {
                var sym = EnsureBalusterEntrySymbol(b, entry, railingTypeName, typeIssues);
                if (sym == null)
                {
                    if (entry.IsPanel)
                    {
                        typeIssues.Add($"infill panel (thickness {FormatSizeMm(entry.WidthMm)} mm) was not transferred because the baluster panel family could not be built");
                        carryDistanceMm += entry.DistanceMm;
                    }
                    else
                    {
                        typeIssues.Add($"baluster/post '{entry.Name}' could not be built");
                    }
                    continue;
                }

                var effective = entry;
                if (carryDistanceMm > 0.01)
                {
                    effective = new RailingRevitBalusterEntry
                    {
                        Name = entry.Name,
                        IsPanel = entry.IsPanel,
                        IsPost = entry.IsPost,
                        IsCircle = entry.IsCircle,
                        WidthMm = entry.WidthMm,
                        DepthMm = entry.DepthMm,
                        DistanceMm = entry.DistanceMm + carryDistanceMm,
                        OffsetMm = entry.OffsetMm,
                        BaseRef = entry.BaseRef,
                        BaseOffsetMm = entry.BaseOffsetMm,
                        TopRef = entry.TopRef,
                        TopOffsetMm = entry.TopOffsetMm,
                        Material = entry.Material
                    };
                    carryDistanceMm = 0.0;
                }
                resolvedEntries.Add((effective, sym));
            }

            int count = pat.GetBalusterCount();
            if (resolvedEntries.Count == 0)
            {
                while (count > 1)
                {
                    pat.RemoveBaluster(count - 1);
                    count--;
                }
                if (count == 1)
                {
                    var row0 = pat.GetBaluster(0);
                    try
                    {
                        row0.BalusterFamilyId = ElementId.InvalidElementId;
                    }
                    catch
                    {
                        try { pat.RemoveBaluster(0); } catch { }
                    }
                }
                return;
            }

            if (count == 0)
            {
                typeIssues.Add("seed railing type has 0 baluster pattern rows; Revit API cannot insert into an empty BalusterPattern");
                return;
            }

            while (count > 1)
            {
                pat.RemoveBaluster(count - 1);
                count--;
            }

            // Revit takes a family type created in the same transaction, and references to rails, only in the first row:
            // in the other rows the API reads and writes the reference as "Host". A copy of the first row goes right
            // after it and keeps everything, so fill the rows from last to first.
            for (int i = resolvedEntries.Count - 1; i >= 0; i--)
            {
                ApplyResolvedBalusterInfo(
                    pat.GetBaluster(0),
                    resolvedEntries[i].Entry,
                    resolvedEntries[i].Symbol,
                    isPost: false,
                    actualRailNames,
                    hostRef,
                    typeIssues);
                if (i > 0)
                    pat.DuplicateBaluster(0);
            }
        }

        private static void ApplyBalusterInfo(
            BimBuildContext b,
            BalusterInfo target,
            RailingRevitBalusterEntry entry,
            bool isPost,
            Dictionary<string, string> actualRailNames,
            string hostRef,
            string railingTypeName,
            List<string> typeIssues)
        {
            if (target == null || !target.IsValidObject)
                return;

            if (entry == null)
            {
                try { target.BalusterFamilyId = ElementId.InvalidElementId; } catch { }
                return;
            }

            var sym = EnsureBalusterEntrySymbol(b, entry, railingTypeName, typeIssues);
            if (sym == null)
            {
                try { target.BalusterFamilyId = ElementId.InvalidElementId; } catch { }
                typeIssues.Add($"post '{entry.Name}' could not be built");
                return;
            }

            ApplyResolvedBalusterInfo(target, entry, sym, isPost, actualRailNames, hostRef, typeIssues);
        }

        private static void ApplyResolvedBalusterInfo(
            BalusterInfo target,
            RailingRevitBalusterEntry entry,
            FamilySymbol sym,
            bool isPost,
            Dictionary<string, string> actualRailNames,
            string hostRef,
            List<string> typeIssues)
        {
            try
            {
                if (target.BalusterFamilyId != sym.Id)
                    target.BalusterFamilyId = sym.Id;
                target.BaseReferenceName = ResolveActualRailReference(entry.BaseRef, actualRailNames, hostRef);
                target.BaseOffset = entry.BaseOffsetMm / 304.8;
                target.TopReferenceName = ResolveActualRailReference(entry.TopRef, actualRailNames, hostRef);
                target.TopOffset = entry.TopOffsetMm / 304.8;
                target.Offset = entry.OffsetMm / 304.8;

                if (!isPost)
                {
                    target.DistanceFromPreviousOrSpace = Math.Max(1.0 / 304.8, entry.DistanceMm / 304.8);
                }
                else if (Math.Abs(target.DistanceFromPreviousOrSpace) > 1e-6)
                {
                    try { target.DistanceFromPreviousOrSpace = 0.0; } catch { }
                }

                string cleanName = SanitizeRailingMemberName(entry.Name, string.Empty);
                if (!string.IsNullOrEmpty(cleanName))
                {
                    try { target.Name = cleanName; } catch { }
                }
            }
            catch (Exception ex)
            {
                typeIssues.Add($"failed applying baluster '{entry.Name}' ({ex.Message})");
            }
        }

        private static string ResolveActualRailReference(string refName, Dictionary<string, string> actualRailNames, string hostRef)
        {
            if (string.IsNullOrWhiteSpace(refName))
                return hostRef;
            return actualRailNames.TryGetValue(refName, out var actual) ? actual : hostRef;
        }

        private static PatternJustification MapPatternJustification(string justify)
        {
            switch (NormalizeRailingJustify(justify))
            {
                case "start": return PatternJustification.Beginning;
                case "centre": return PatternJustification.Center;
                case "end": return PatternJustification.End;
                default: return PatternJustification.SpreadPatternToFit;
            }
        }

        private static string UnmapPatternJustification(PatternJustification j)
        {
            switch (j)
            {
                case PatternJustification.Beginning: return "start";
                case PatternJustification.Center: return "centre";
                case PatternJustification.End: return "end";
                default: return "spread";
            }
        }

        private static void WarnRailingTypeOnce(BimBuildContext b, string typeName, string syncKey, string message)
        {
            string key = string.IsNullOrWhiteSpace(typeName) ? syncKey : typeName;
            if (!b.WarnedRailingTypes.Add(key ?? string.Empty))
                return;
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "railing_types",
                ["severity"] = "warning",
                ["sync_key"] = syncKey ?? typeName ?? string.Empty,
                ["message"] = message
            });
        }

        // ------------------------------------------------------------------
        // Native reusable families: rail profile, baluster/post, baluster panel
        // ------------------------------------------------------------------

        private static FamilySymbol EnsureOwnRailProfileSymbol(
            BimBuildContext b,
            bool isCircle,
            double widthMm,
            double depthMm,
            string ownerTypeName,
            List<string> typeIssues)
        {
            string famName = isCircle ? OwnRoundRailProfileFamily : OwnRailProfileFamily;
            var symbols = EnsureOwnRailingFamilyLoaded(
                b,
                famName,
                RailingTemplateKind.RailProfile,
                famDoc => BuildRailProfileFamily(famDoc, isCircle),
                ownerTypeName,
                typeIssues);
            if (symbols.Count == 0)
                return null;

            double effDepthMm = ResolveRailingSectionDepthMm(isCircle, widthMm, depthMm);
            string symName = FormatRailingProfileTypeName(isCircle, widthMm, effDepthMm);
            var existing = symbols.FirstOrDefault(s => string.Equals(s.Name, symName, StringComparison.OrdinalIgnoreCase));
            if (existing != null)
                return existing;

            try
            {
                var dup = (FamilySymbol)symbols[0].Duplicate(symName);
                if (!TrySetLocalizedDoubleParameter(dup, LocalizedParameterKind.RailingWidth, widthMm / 304.8, out var wStatus, out var wKey))
                {
                    typeIssues.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"rail profile '{famName}:{symName}'", "width", wStatus, wKey));
                }
                if (!isCircle && !TrySetLocalizedDoubleParameter(dup, LocalizedParameterKind.RailingDepth, effDepthMm / 304.8, out var dStatus, out var dKey))
                {
                    typeIssues.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"rail profile '{famName}:{symName}'", "depth", dStatus, dKey));
                }
                b.FamilySymbols.Add(dup);
                return dup;
            }
            catch (Exception ex)
            {
                typeIssues.Add($"failed creating rail profile type '{famName}:{symName}' ({ex.Message})");
                return null;
            }
        }

        private static FamilySymbol EnsureBalusterEntrySymbol(
            BimBuildContext b,
            RailingRevitBalusterEntry entry,
            string ownerTypeName,
            List<string> typeIssues)
        {
            if (entry.IsPanel)
                return EnsureOwnBalusterPanelSymbol(b, entry.WidthMm, entry.DepthMm, entry.Material, ownerTypeName, typeIssues);
            return EnsureOwnBalusterSymbol(b, entry.IsCircle, entry.WidthMm, entry.DepthMm, entry.Material, ownerTypeName, typeIssues);
        }

        private static FamilySymbol EnsureOwnBalusterSymbol(
            BimBuildContext b,
            bool isCircle,
            double widthMm,
            double depthMm,
            string material,
            string ownerTypeName,
            List<string> typeIssues)
        {
            string famName = isCircle ? OwnRoundBalusterFamily : OwnBalusterFamily;
            var symbols = EnsureOwnRailingFamilyLoaded(
                b,
                famName,
                RailingTemplateKind.BalusterPost,
                famDoc => BuildBalusterPostFamily(famDoc, isCircle),
                ownerTypeName,
                typeIssues);
            if (symbols.Count == 0)
                return null;

            double effDepthMm = ResolveRailingSectionDepthMm(isCircle, widthMm, depthMm);
            string symName = FormatRailingBalusterTypeName(isCircle, widthMm, effDepthMm, material);
            var existing = symbols.FirstOrDefault(s => string.Equals(s.Name, symName, StringComparison.OrdinalIgnoreCase));
            if (existing != null)
                return existing;

            try
            {
                var dup = (FamilySymbol)symbols[0].Duplicate(symName);
                if (!TrySetLocalizedDoubleParameter(dup, LocalizedParameterKind.RailingWidth, widthMm / 304.8, out var wStatus, out var wKey))
                {
                    typeIssues.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"baluster '{famName}:{symName}'", "width", wStatus, wKey));
                }
                if (!isCircle && !TrySetLocalizedDoubleParameter(dup, LocalizedParameterKind.RailingDepth, effDepthMm / 304.8, out var dStatus, out var dKey))
                {
                    typeIssues.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"baluster '{famName}:{symName}'", "depth", dStatus, dKey));
                }
                ApplyRailingSymbolMaterial(b, dup, material, ownerTypeName, typeIssues);
                b.FamilySymbols.Add(dup);
                return dup;
            }
            catch (Exception ex)
            {
                typeIssues.Add($"failed creating baluster type '{famName}:{symName}' ({ex.Message})");
                return null;
            }
        }

        private static FamilySymbol EnsureOwnBalusterPanelSymbol(
            BimBuildContext b,
            double thicknessMm,
            double panelWidthMm,
            string material,
            string ownerTypeName,
            List<string> typeIssues)
        {
            var symbols = EnsureOwnRailingFamilyLoaded(
                b,
                OwnBalusterPanelFamily,
                RailingTemplateKind.BalusterPanel,
                BuildBalusterPanelFamily,
                ownerTypeName,
                typeIssues);
            if (symbols.Count == 0)
                return null;

            string symName = FormatRailingPanelTypeName(thicknessMm, panelWidthMm, material);
            var existing = symbols.FirstOrDefault(s => string.Equals(s.Name, symName, StringComparison.OrdinalIgnoreCase));
            if (existing != null)
                return existing;

            try
            {
                var dup = (FamilySymbol)symbols[0].Duplicate(symName);
                if (!TrySetLocalizedDoubleParameter(dup, LocalizedParameterKind.RailingThickness, thicknessMm / 304.8, out var tStatus, out var tKey))
                {
                    typeIssues.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"baluster panel '{OwnBalusterPanelFamily}:{symName}'", "thickness", tStatus, tKey));
                }
                if (!TrySetLocalizedDoubleParameter(dup, LocalizedParameterKind.RailingPanelWidth, panelWidthMm / 304.8, out var pwStatus, out var pwKey))
                {
                    typeIssues.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"baluster panel '{OwnBalusterPanelFamily}:{symName}'", "panel width", pwStatus, pwKey));
                }
                ApplyRailingSymbolMaterial(b, dup, material, ownerTypeName, typeIssues);
                b.FamilySymbols.Add(dup);
                return dup;
            }
            catch (Exception ex)
            {
                typeIssues.Add($"failed creating baluster panel type '{OwnBalusterPanelFamily}:{symName}' ({ex.Message})");
                return null;
            }
        }

        private static void ApplyRailingSymbolMaterial(
            BimBuildContext b,
            FamilySymbol sym,
            string material,
            string owner,
            List<string> typeIssues = null)
        {
            if (sym == null || string.IsNullOrWhiteSpace(material))
                return;
            var matId = ResolveMaterialId(b, material, owner);
            if (matId == ElementId.InvalidElementId)
                return;
            if (!TrySetLocalizedElementIdParameter(sym, LocalizedParameterKind.RailingMaterial, matId, out var matStatus, out var matKey))
            {
                typeIssues?.Add(LocalizedParameterResolver.FormatParameterSetFailureMessage(
                    $"railing symbol '{sym.FamilyName}:{sym.Name}'", "material", matStatus, matKey));
            }
        }

        private static List<FamilySymbol> EnsureOwnRailingFamilyLoaded(
            BimBuildContext b,
            string famName,
            RailingTemplateKind templateKind,
            Action<Document> buildBody,
            string ownerTypeName,
            List<string> typeIssues)
        {
            List<FamilySymbol> FindSymbols() => b.FamilySymbols
                .Where(s => s != null && s.IsValidObject && string.Equals(s.FamilyName, famName, StringComparison.OrdinalIgnoreCase))
                .ToList();

            var symbols = FindSymbols();
            if (symbols.Count > 0)
                return symbols;

            if (b.FailedOwnFamilies.Contains(famName))
                return symbols;

            try
            {
                LoadOwnRailingFamily(b, famName, templateKind, buildBody);
                symbols = FindSymbols();
            }
            catch (Exception ex)
            {
                typeIssues.Add($"family '{famName}' could not be built ({ex.Message})");
            }

            if (symbols.Count == 0)
                b.FailedOwnFamilies.Add(famName);
            return symbols;
        }

        private static void LoadOwnRailingFamily(
            BimBuildContext b,
            string famName,
            RailingTemplateKind templateKind,
            Action<Document> buildBody)
        {
            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_rfa_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            string rfaPath = Path.Combine(tempDir, famName + ".rfa");
            try
            {
                bool BuildOutside()
                {
                    string rftPath = ResolveRailingTemplatePathOutsideTx(b.Doc.Application, templateKind);
                    if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
                        throw new InvalidOperationException($"No metric Revit family template found for {templateKind}.");

                    var famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out string tempRftCopy);
                    bool saved = false;
                    try
                    {
                        using (var tx = new Transaction(famDoc, "bimmux: build railing family"))
                        {
                            var prep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                            var opts = tx.GetFailureHandlingOptions();
                            opts.SetFailuresPreprocessor(prep);
                            opts.SetClearAfterRollback(true);
                            tx.SetFailureHandlingOptions(opts);
                            tx.Start();
                            buildBody(famDoc);
                            if (tx.Commit() != TransactionStatus.Committed)
                                throw new InvalidOperationException($"Revit did not accept the geometry of '{famName}'.");
                        }
                        famDoc.SaveAs(rfaPath, new SaveAsOptions { OverwriteExistingFile = true });
                        saved = true;
                    }
                    finally
                    {
                        CloseFamilyDocumentSafe(famDoc, saved, tempRftCopy);
                    }
                    return true;
                }

                if (b.TxContext != null)
                    b.TxContext.RunOutsideTransaction(BuildOutside);
                else
                    BuildOutside();

                b.Doc.LoadFamily(rfaPath, new BimmuxFamilyLoadOptions(false), out Family family);
                b.RegisterFamilySymbols(family ?? FindLoadedFamilyByName(b.Doc, famName));
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }
        }

        private static string ResolveRailingTemplatePathOutsideTx(
            Autodesk.Revit.ApplicationServices.Application app,
            RailingTemplateKind kind)
        {
            string revitVer = app?.VersionNumber ?? "2024";
            string cacheKey = $"{revitVer}:{kind}";
            if (CachedRailingTemplatePaths.TryGetValue(cacheKey, out var cached) && File.Exists(cached))
                return cached;

            string envOverride = Environment.GetEnvironmentVariable("BIMMUX_FAMILY_TEMPLATES_DIR");
            string appPath = null;
            try { appPath = app?.FamilyTemplatePath; } catch { }
            string commonData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);

            // Collect any additional non-imperial language directories under the template roots.
            var extraSubdirs = new List<string>();
            var roots = new[]
            {
                envOverride,
                appPath,
                string.IsNullOrWhiteSpace(commonData) ? null : Path.Combine(commonData, "Autodesk", $"RVT {revitVer}", "Family Templates")
            };
            foreach (var root in roots)
            {
                if (string.IsNullOrWhiteSpace(root) || !Directory.Exists(root))
                    continue;
                try
                {
                    foreach (var dir in Directory.GetDirectories(root))
                    {
                        if (!IsImperialTemplatePath(dir))
                            extraSubdirs.Add(Path.GetFileName(dir));
                    }
                }
                catch { }
            }

            // Stage 1: Fast filename match across known EN/RU/DE/IT/PL/ES metric templates.
            var candidates = FindRailingTemplateCandidates(kind, revitVer, appPath, envOverride, commonData, extraSubdirs);
            foreach (var c in candidates)
            {
                if (File.Exists(c))
                {
                    CachedRailingTemplatePaths[cacheKey] = c;
                    return c;
                }
            }

            // Stage 2: Language-independent fallback — probe .rft files by opening and checking category & parameters.
            var probeFiles = new List<string>();
            var seenFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var root in roots)
            {
                if (string.IsNullOrWhiteSpace(root) || !Directory.Exists(root))
                    continue;
                try
                {
                    foreach (var f in Directory.EnumerateFiles(root, "*.rft", SearchOption.AllDirectories))
                    {
                        if (!IsImperialTemplatePath(f) && seenFiles.Add(f))
                            probeFiles.Add(f);
                    }
                }
                catch { }
            }

            string fallbackMatch = null;
            foreach (var rft in probeFiles)
            {
                int score = ProbeRailingTemplateScore(app, rft, kind);
                if (score >= 2)
                {
                    CachedRailingTemplatePaths[cacheKey] = rft;
                    return rft;
                }
                if (score == 1 && fallbackMatch == null)
                    fallbackMatch = rft;
            }

            if (fallbackMatch != null)
                CachedRailingTemplatePaths[cacheKey] = fallbackMatch;
            return fallbackMatch;
        }

        private static int ProbeRailingTemplateScore(
            Autodesk.Revit.ApplicationServices.Application app,
            string rftPath,
            RailingTemplateKind kind)
        {
            Document famDoc = null;
            string tempCopy = null;
            try
            {
                famDoc = OpenFreshFamilyDocument(app, rftPath, out tempCopy);
                var cat = famDoc.OwnerFamily?.FamilyCategory?.BuiltInCategory;
                if (kind == RailingTemplateKind.RailProfile)
                {
                    if (cat != BuiltInCategory.OST_ProfileFamilies)
                        return 0;
                    int usage = famDoc.OwnerFamily?.get_Parameter(BuiltInParameter.FAM_PROFILE_USAGE)?.AsInteger() ?? -1;
                    if (usage == (int)ProfileFamilyUsage.Railing)
                        return 2;
                    return usage == (int)ProfileFamilyUsage.Any ? 1 : 0;
                }

                if (cat != BuiltInCategory.OST_StairsRailingBaluster)
                    return 0;

                var planes = new FilteredElementCollector(famDoc).OfClass(typeof(ReferencePlane)).Cast<ReferencePlane>().ToList();
                var sides = FindPanelSidePlanes(planes);
                bool hasPanelWidth;
                using (var tx = new Transaction(famDoc, "bimmux: check template"))
                {
                    tx.Start();
                    EnsureFamilyCurrentType(famDoc.FamilyManager);
                    hasPanelWidth = FindPanelWidthParameter(famDoc, sides) != null;
                    tx.RollBack();
                }
                bool hasSlope = planes.Any(p => Math.Abs(p.Normal.Y) > 0.01 && Math.Abs(p.Normal.Z) > 0.1);

                if (kind == RailingTemplateKind.BalusterPanel)
                    return hasPanelWidth ? 2 : 0;

                // BalusterPost: prefer horizontal-top Baluster-Post template (no panel width, no sloped planes).
                if (!hasPanelWidth && !hasSlope)
                    return 2;
                return 0;
            }
            catch
            {
                return 0;
            }
            finally
            {
                CloseFamilyDocumentSafe(famDoc, didSaveAs: false, tempRftCopy: tempCopy);
            }
        }

        private static void EnsureFamilyCurrentType(FamilyManager fm)
        {
            if (fm.CurrentType == null)
                fm.NewType("Default");
        }

        private static void BuildRailProfileFamily(Document famDoc, bool round)
        {
            var fm = famDoc.FamilyManager;
            EnsureFamilyCurrentType(fm);

            var usageParam = famDoc.OwnerFamily?.get_Parameter(BuiltInParameter.FAM_PROFILE_USAGE);
            if (usageParam != null && !usageParam.IsReadOnly)
                usageParam.Set((int)ProfileFamilyUsage.Railing);

            var plan = new FilteredElementCollector(famDoc)
                .OfClass(typeof(View))
                .Cast<View>()
                .FirstOrDefault(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan)
                ?? throw new InvalidOperationException("Profile template has no FloorPlan view.");

            var planes = new FilteredElementCollector(famDoc).OfClass(typeof(ReferencePlane)).Cast<ReferencePlane>().ToList();
            var centerV = planes.FirstOrDefault(p => Math.Abs(p.Normal.X) > 0.99 && Math.Abs(p.GetPlane().Origin.X) < 1e-4);
            var centerH = planes.FirstOrDefault(p => Math.Abs(p.Normal.Y) > 0.99 && Math.Abs(p.GetPlane().Origin.Y) < 1e-4);
            if (centerV == null || centerH == null)
                throw new InvalidOperationException("Profile template is missing center reference planes.");

            double defFt = 50.0 / 304.8;
            var pWidth = fm.AddParameter("Width", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: false);
            fm.Set(pWidth, defFt);

            if (round)
            {
                double r = defFt * 0.5;
                var arc1 = Arc.Create(XYZ.Zero, r, 0.0, Math.PI, XYZ.BasisX, XYZ.BasisY);
                var arc2 = Arc.Create(XYZ.Zero, r, Math.PI, 2.0 * Math.PI, XYZ.BasisX, XYZ.BasisY);
                var d1 = famDoc.FamilyCreate.NewDetailCurve(plan, arc1);
                var d2 = famDoc.FamilyCreate.NewDetailCurve(plan, arc2);
                famDoc.Regenerate();

                var dim1 = famDoc.FamilyCreate.NewDiameterDimension(plan, d1.GeometryCurve.Reference, arc1.Evaluate(0.3, true));
                dim1.FamilyLabel = pWidth;

                // Flex-verify both halves follow Width cleanly without overconstraining.
                double flexFt = 80.0 / 304.8;
                fm.Set(pWidth, flexFt);
                famDoc.Regenerate();
                if (d2.GeometryCurve is Arc flexed2 && Math.Abs(flexed2.Radius - flexFt * 0.5) > 1e-4)
                {
                    fm.Set(pWidth, defFt);
                    famDoc.Regenerate();
                    var dim2 = famDoc.FamilyCreate.NewDiameterDimension(plan, d2.GeometryCurve.Reference, d2.GeometryCurve.Evaluate(0.3, true));
                    dim2.FamilyLabel = pWidth;
                    fm.Set(pWidth, flexFt);
                    famDoc.Regenerate();
                }
                fm.Set(pWidth, defFt);
                famDoc.Regenerate();
                return;
            }

            var pDepth = fm.AddParameter("Depth", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: false);
            fm.Set(pDepth, defFt);

            double hw = defFt * 0.5;
            double hd = defFt * 0.5;
            double pad = 100.0 / 304.8;

            var left = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-hw, -hd - pad, 0), new XYZ(-hw, hd + pad, 0), XYZ.BasisZ, plan);
            var right = famDoc.FamilyCreate.NewReferencePlane(new XYZ(hw, -hd - pad, 0), new XYZ(hw, hd + pad, 0), XYZ.BasisZ, plan);
            var bottom = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-hw - pad, -hd, 0), new XYZ(hw + pad, -hd, 0), XYZ.BasisZ, plan);
            var top = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-hw - pad, hd, 0), new XYZ(hw + pad, hd, 0), XYZ.BasisZ, plan);
            famDoc.Regenerate();

            AddSymmetricDimension(famDoc, plan, left, centerV, right, new XYZ(-hw, hd + pad * 0.5, 0), new XYZ(hw, hd + pad * 0.5, 0), new XYZ(-hw, hd + pad * 0.85, 0), new XYZ(hw, hd + pad * 0.85, 0), pWidth);
            AddSymmetricDimension(famDoc, plan, bottom, centerH, top, new XYZ(hw + pad * 0.5, -hd, 0), new XYZ(hw + pad * 0.5, hd, 0), new XYZ(hw + pad * 0.85, -hd, 0), new XYZ(hw + pad * 0.85, hd, 0), pDepth);

            var lBot = famDoc.FamilyCreate.NewDetailCurve(plan, Line.CreateBound(new XYZ(-hw, -hd, 0), new XYZ(hw, -hd, 0)));
            var lRight = famDoc.FamilyCreate.NewDetailCurve(plan, Line.CreateBound(new XYZ(hw, -hd, 0), new XYZ(hw, hd, 0)));
            var lTop = famDoc.FamilyCreate.NewDetailCurve(plan, Line.CreateBound(new XYZ(hw, hd, 0), new XYZ(-hw, hd, 0)));
            var lLeft = famDoc.FamilyCreate.NewDetailCurve(plan, Line.CreateBound(new XYZ(-hw, hd, 0), new XYZ(-hw, -hd, 0)));
            famDoc.Regenerate();

            famDoc.FamilyCreate.NewAlignment(plan, bottom.GetReference(), lBot.GeometryCurve.Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(plan, right.GetReference(), lRight.GeometryCurve.Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(plan, top.GetReference(), lTop.GeometryCurve.Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(plan, left.GetReference(), lLeft.GeometryCurve.Reference).IsLocked = true;

            fm.Set(pWidth, 80.0 / 304.8);
            fm.Set(pDepth, 40.0 / 304.8);
            famDoc.Regenerate();
            fm.Set(pWidth, defFt);
            fm.Set(pDepth, defFt);
            famDoc.Regenerate();
        }

        private static void BuildBalusterPostFamily(Document famDoc, bool round)
        {
            var fm = famDoc.FamilyManager;
            EnsureFamilyCurrentType(fm);

            var views = new FilteredElementCollector(famDoc).OfClass(typeof(View)).Cast<View>().Where(v => !v.IsTemplate).ToList();
            var plan = views.FirstOrDefault(v => v.ViewType == ViewType.FloorPlan)
                ?? throw new InvalidOperationException("Baluster template has no FloorPlan view.");
            var elevation = views.FirstOrDefault(v => v.ViewType == ViewType.Elevation)
                ?? throw new InvalidOperationException("Baluster template has no Elevation view.");

            var levels = new FilteredElementCollector(famDoc).OfClass(typeof(Level)).Cast<Level>().OrderBy(l => l.Elevation).ToList();
            if (levels.Count == 0)
                throw new InvalidOperationException("Baluster template has no base Level.");
            var baseLevel = levels[0];

            var planes = new FilteredElementCollector(famDoc).OfClass(typeof(ReferencePlane)).Cast<ReferencePlane>().ToList();
            var centerV = planes.FirstOrDefault(p => Math.Abs(p.Normal.X) > 0.99 && Math.Abs(p.GetPlane().Origin.X) < 1e-4);
            var centerH = planes.FirstOrDefault(p => Math.Abs(p.Normal.Y) > 0.99 && Math.Abs(p.GetPlane().Origin.Y) < 1e-4);
            var topPlane = FindBalusterTopPlane(famDoc, planes, baseLevel.Elevation);

            Reference topRef;
            double topZ;
            if (topPlane != null)
            {
                topRef = topPlane.GetReference();
                topZ = topPlane.GetPlane().Origin.Z;
            }
            else if (levels.Count >= 2)
            {
                topRef = levels[levels.Count - 1].GetPlaneReference();
                topZ = levels[levels.Count - 1].Elevation;
            }
            else
            {
                throw new InvalidOperationException("Baluster template has no horizontal top reference plane.");
            }

            if (centerV == null || centerH == null)
                throw new InvalidOperationException("Baluster template is missing center reference planes.");

            double defFt = 40.0 / 304.8;
            var pWidth = fm.AddParameter("Width", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: false);
            fm.Set(pWidth, defFt);

            FamilyParameter pDepth = null;
            ReferencePlane left = null, right = null, back = null, front = null;
            double hw = defFt * 0.5, hd = defFt * 0.5;
            if (!round)
            {
                pDepth = fm.AddParameter("Depth", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: false);
                fm.Set(pDepth, defFt);
                double pad = 100.0 / 304.8;
                left = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-hw, -hd - pad, 0), new XYZ(-hw, hd + pad, 0), XYZ.BasisZ, plan);
                right = famDoc.FamilyCreate.NewReferencePlane(new XYZ(hw, -hd - pad, 0), new XYZ(hw, hd + pad, 0), XYZ.BasisZ, plan);
                back = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-hw - pad, -hd, 0), new XYZ(hw + pad, -hd, 0), XYZ.BasisZ, plan);
                front = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-hw - pad, hd, 0), new XYZ(hw + pad, hd, 0), XYZ.BasisZ, plan);
                famDoc.Regenerate();

                AddSymmetricDimension(famDoc, plan, left, centerV, right, new XYZ(-hw, hd + pad * 0.5, 0), new XYZ(hw, hd + pad * 0.5, 0), new XYZ(-hw, hd + pad * 0.85, 0), new XYZ(hw, hd + pad * 0.85, 0), pWidth);
                AddSymmetricDimension(famDoc, plan, back, centerH, front, new XYZ(hw + pad * 0.5, -hd, 0), new XYZ(hw + pad * 0.5, hd, 0), new XYZ(hw + pad * 0.85, -hd, 0), new XYZ(hw + pad * 0.85, hd, 0), pDepth);
            }

            var loop = new CurveArray();
            if (round)
            {
                loop.Append(Arc.Create(XYZ.Zero, hw, 0.0, Math.PI, XYZ.BasisX, XYZ.BasisY));
                loop.Append(Arc.Create(XYZ.Zero, hw, Math.PI, 2.0 * Math.PI, XYZ.BasisX, XYZ.BasisY));
            }
            else
            {
                var corners = new[] { new XYZ(-hw, -hd, 0), new XYZ(hw, -hd, 0), new XYZ(hw, hd, 0), new XYZ(-hw, hd, 0) };
                for (int i = 0; i < 4; i++)
                    loop.Append(Line.CreateBound(corners[i], corners[(i + 1) % 4]));
            }

            var profile = new CurveArrArray();
            profile.Append(loop);
            var body = famDoc.FamilyCreate.NewExtrusion(true, profile, SketchPlane.Create(famDoc, baseLevel.Id), topZ - baseLevel.Elevation);
            famDoc.Regenerate();

            var faces = body
                .get_Geometry(new Options { ComputeReferences = true })
                .OfType<Solid>()
                .SelectMany(s => s.Faces.Cast<Face>())
                .OfType<PlanarFace>()
                .ToList();

            Reference FaceOf(XYZ normal) =>
                faces.First(f => f.FaceNormal.IsAlmostEqualTo(normal)).Reference;

            if (round)
            {
                var arc = body.Sketch.Profile.get_Item(0).get_Item(0);
                famDoc.FamilyCreate.NewDiameterDimension(plan, arc.Reference, arc.Evaluate(0.3, true)).FamilyLabel = pWidth;
            }
            else
            {
                famDoc.FamilyCreate.NewAlignment(plan, left.GetReference(), FaceOf(XYZ.BasisX.Negate())).IsLocked = true;
                famDoc.FamilyCreate.NewAlignment(plan, right.GetReference(), FaceOf(XYZ.BasisX)).IsLocked = true;
                famDoc.FamilyCreate.NewAlignment(plan, back.GetReference(), FaceOf(XYZ.BasisY.Negate())).IsLocked = true;
                famDoc.FamilyCreate.NewAlignment(plan, front.GetReference(), FaceOf(XYZ.BasisY)).IsLocked = true;
            }

            famDoc.FamilyCreate.NewAlignment(elevation, topRef, FaceOf(XYZ.BasisZ)).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(elevation, baseLevel.GetPlaneReference(), FaceOf(XYZ.BasisZ.Negate())).IsLocked = true;

            LinkRailingTypeMaterial(famDoc, body, "bimmux Baluster");

            // Flex check
            fm.Set(pWidth, 60.0 / 304.8);
            if (pDepth != null) fm.Set(pDepth, 30.0 / 304.8);
            famDoc.Regenerate();
            fm.Set(pWidth, defFt);
            if (pDepth != null) fm.Set(pDepth, defFt);
            famDoc.Regenerate();
        }

        private static void BuildBalusterPanelFamily(Document famDoc)
        {
            var fm = famDoc.FamilyManager;
            EnsureFamilyCurrentType(fm);

            var views = new FilteredElementCollector(famDoc).OfClass(typeof(View)).Cast<View>().Where(v => !v.IsTemplate).ToList();
            var plan = views.FirstOrDefault(v => v.ViewType == ViewType.FloorPlan)
                ?? throw new InvalidOperationException("Baluster panel template has no FloorPlan view.");
            var sideView = views.FirstOrDefault(v => v.ViewType == ViewType.Elevation && Math.Abs(v.ViewDirection.X) > 0.99)
                ?? throw new InvalidOperationException("Baluster panel template has no Left/Right elevation view.");

            var planes = new FilteredElementCollector(famDoc).OfClass(typeof(ReferencePlane)).Cast<ReferencePlane>().ToList();
            var centerX = planes.FirstOrDefault(p => Math.Abs(p.Normal.X) > 0.99 && Math.Abs(p.GetPlane().Origin.X) < 1e-4)
                ?? throw new InvalidOperationException("Baluster panel template is missing Center (Left/Right) plane.");

            // Side vertical planes perpendicular to Y (driven by Panel Width)
            var yPlanes = FindPanelSidePlanes(planes);
            if (yPlanes.Count < 2)
                throw new InvalidOperationException("Baluster panel template is missing vertical side reference planes.");
            var leftYPlane = yPlanes[0];
            var rightYPlane = yPlanes[yPlanes.Count - 1];

            // The parameter name depends on the template language, so give it one name of our own.
            var pwParam = FindPanelWidthParameter(famDoc, yPlanes)
                ?? throw new InvalidOperationException("Baluster panel template has no width parameter between its side planes.");
            if (!string.Equals(pwParam.Definition.Name, OwnPanelWidthParameter, StringComparison.Ordinal))
                fm.RenameParameter(pwParam, OwnPanelWidthParameter);

            // Top & bottom planes perpendicular to sideView (prefer sloped planes driven by Slope Angle, else horizontal).
            var zCandidates = planes
                .Where(p => Math.Abs(p.Normal.X) < 0.01 && Math.Abs(p.Normal.Z) > 0.1)
                .ToList();
            var slopedPlanes = zCandidates.Where(p => Math.Abs(p.Normal.Y) > 0.01).ToList();
            var tbPool = slopedPlanes.Count >= 2 ? slopedPlanes : zCandidates;

            double EvalPlaneZAtY(ReferencePlane rp, double y)
            {
                var pl = rp.GetPlane();
                return (pl.Normal.DotProduct(pl.Origin) - pl.Normal.Y * y) / pl.Normal.Z;
            }

            var orderedTb = tbPool.OrderBy(p => EvalPlaneZAtY(p, 0.0)).ToList();
            if (orderedTb.Count < 2)
                throw new InvalidOperationException("Baluster panel template is missing top/bottom reference planes.");
            var bottomPlane = orderedTb[0];
            var topPlane = orderedTb[orderedTb.Count - 1];

            double defThickFt = 12.0 / 304.8;
            double ht = defThickFt * 0.5;
            var pThick = fm.AddParameter("Thickness", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: false);
            fm.Set(pThick, defThickFt);

            double y0 = leftYPlane.GetPlane().Origin.Y;
            double y1 = rightYPlane.GetPlane().Origin.Y;
            double pad = 200.0 / 304.8;
            var thickNeg = famDoc.FamilyCreate.NewReferencePlane(new XYZ(-ht, y0 - pad, 0), new XYZ(-ht, y1 + pad, 0), XYZ.BasisZ, plan);
            var thickPos = famDoc.FamilyCreate.NewReferencePlane(new XYZ(ht, y0 - pad, 0), new XYZ(ht, y1 + pad, 0), XYZ.BasisZ, plan);
            famDoc.Regenerate();

            AddSymmetricDimension(famDoc, plan, thickNeg, centerX, thickPos, new XYZ(-ht, y1 + pad * 0.5, 0), new XYZ(ht, y1 + pad * 0.5, 0), new XYZ(-ht, y1 + pad * 0.85, 0), new XYZ(ht, y1 + pad * 0.85, 0), pThick);

            var p00 = new XYZ(-ht, y0, EvalPlaneZAtY(bottomPlane, y0));
            var p10 = new XYZ(-ht, y1, EvalPlaneZAtY(bottomPlane, y1));
            var p11 = new XYZ(-ht, y1, EvalPlaneZAtY(topPlane, y1));
            var p01 = new XYZ(-ht, y0, EvalPlaneZAtY(topPlane, y0));

            var loop = new CurveArray();
            loop.Append(Line.CreateBound(p00, p10));
            loop.Append(Line.CreateBound(p10, p11));
            loop.Append(Line.CreateBound(p11, p01));
            loop.Append(Line.CreateBound(p01, p00));
            var profile = new CurveArrArray();
            profile.Append(loop);

            var sketchPlane = SketchPlane.Create(famDoc, Plane.CreateByNormalAndOrigin(XYZ.BasisX, new XYZ(-ht, 0, 0)));
            var body = famDoc.FamilyCreate.NewExtrusion(true, profile, sketchPlane, defThickFt);
            famDoc.Regenerate();

            var faces = body
                .get_Geometry(new Options { ComputeReferences = true })
                .OfType<Solid>()
                .SelectMany(s => s.Faces.Cast<Face>())
                .OfType<PlanarFace>()
                .ToList();

            PlanarFace MatchFaceToPlane(ReferencePlane rp)
            {
                var pl = rp.GetPlane();
                return faces.First(f =>
                    Math.Abs(f.FaceNormal.DotProduct(pl.Normal)) > 0.995 &&
                    Math.Abs((f.Origin - pl.Origin).DotProduct(pl.Normal)) < 1e-3);
            }

            famDoc.FamilyCreate.NewAlignment(sideView, bottomPlane.GetReference(), MatchFaceToPlane(bottomPlane).Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(sideView, topPlane.GetReference(), MatchFaceToPlane(topPlane).Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(sideView, leftYPlane.GetReference(), MatchFaceToPlane(leftYPlane).Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(sideView, rightYPlane.GetReference(), MatchFaceToPlane(rightYPlane).Reference).IsLocked = true;

            famDoc.FamilyCreate.NewAlignment(plan, thickNeg.GetReference(), MatchFaceToPlane(thickNeg).Reference).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(plan, thickPos.GetReference(), MatchFaceToPlane(thickPos).Reference).IsLocked = true;

            LinkRailingTypeMaterial(famDoc, body, "bimmux Panel");

            // Flex check both Thickness and Panel Width
            fm.Set(pThick, 20.0 / 304.8);
            fm.Set(pwParam, 1000.0 / 304.8);
            famDoc.Regenerate();
            fm.Set(pThick, defThickFt);
            fm.Set(pwParam, y1 - y0);
            famDoc.Regenerate();
        }

        private static List<ReferencePlane> FindPanelSidePlanes(IEnumerable<ReferencePlane> planes) => planes
            .Where(p => Math.Abs(p.Normal.X) < 0.01 && Math.Abs(p.Normal.Y) > 0.99 && Math.Abs(p.GetPlane().Origin.Y) > 1e-4)
            .OrderBy(p => p.GetPlane().Origin.Y)
            .ToList();

        /// <summary>
        /// Finds the template's own type parameter that drives the two side planes. Its name depends on the template
        /// language, so change every candidate and look which one moves the planes. Needs an open transaction.
        /// </summary>
        private static FamilyParameter FindPanelWidthParameter(Document famDoc, List<ReferencePlane> sidePlanes)
        {
            if (sidePlanes.Count < 2)
                return null;
            var fm = famDoc.FamilyManager;
            double Span() => sidePlanes[sidePlanes.Count - 1].GetPlane().Origin.Y - sidePlanes[0].GetPlane().Origin.Y;
            double span = Span();
            foreach (var p in fm.Parameters.Cast<FamilyParameter>().ToList())
            {
                if (p.IsInstance || p.StorageType != StorageType.Double || p.IsDeterminedByFormula)
                    continue;
                double? value = fm.CurrentType?.AsDouble(p);
                if (!value.HasValue || Math.Abs(value.Value - span) > 1e-4)
                    continue;
                fm.Set(p, span * 1.2);
                famDoc.Regenerate();
                bool drives = Math.Abs(Span() - span * 1.2) < 1e-4;
                fm.Set(p, span);
                famDoc.Regenerate();
                if (drives)
                    return p;
            }
            return null;
        }

        /// <summary>
        /// Finds the horizontal plane that follows the height Revit gives to a placed baluster. The post template also
        /// has a higher plane with a fixed height; a body tied to it would always stay 900 mm high.
        /// </summary>
        private static ReferencePlane FindBalusterTopPlane(Document famDoc, IEnumerable<ReferencePlane> planes, double baseZ)
        {
            var horizontal = planes
                .Where(p => Math.Abs(p.Normal.Z) > 0.99 && p.GetPlane().Origin.Z > baseZ + 1e-4)
                .OrderBy(p => p.GetPlane().Origin.Z)
                .ToList();
            var fm = famDoc.FamilyManager;
            var height = fm.get_Parameter(BuiltInParameter.STAIRS_RAILING_BALUSTER_HEIGHT);
            double value = height != null ? fm.CurrentType?.AsDouble(height) ?? 0.0 : 0.0;
            if (horizontal.Count < 2 || value <= 0.0)
                return horizontal.FirstOrDefault();

            var before = horizontal.Select(p => p.GetPlane().Origin.Z).ToList();
            fm.Set(height, value * 1.2);
            famDoc.Regenerate();
            int driven = Enumerable.Range(0, horizontal.Count)
                .Where(i => Math.Abs(horizontal[i].GetPlane().Origin.Z - before[i] - value * 0.2) < 1e-4)
                .DefaultIfEmpty(0)
                .First();
            fm.Set(height, value);
            famDoc.Regenerate();
            return horizontal[driven];
        }

        private static void AddSymmetricDimension(
            Document famDoc,
            View view,
            ReferencePlane a,
            ReferencePlane mid,
            ReferencePlane b,
            XYZ eqStart,
            XYZ eqEnd,
            XYZ overallStart,
            XYZ overallEnd,
            FamilyParameter label)
        {
            var eqRefs = new ReferenceArray();
            eqRefs.Append(a.GetReference());
            eqRefs.Append(mid.GetReference());
            eqRefs.Append(b.GetReference());
            var eqDim = famDoc.FamilyCreate.NewDimension(view, Line.CreateBound(eqStart, eqEnd), eqRefs);
            eqDim.AreSegmentsEqual = true;

            var ovRefs = new ReferenceArray();
            ovRefs.Append(a.GetReference());
            ovRefs.Append(b.GetReference());
            var ovDim = famDoc.FamilyCreate.NewDimension(view, Line.CreateBound(overallStart, overallEnd), ovRefs);
            ovDim.FamilyLabel = label;
        }

        private static void LinkRailingTypeMaterial(Document famDoc, Extrusion body, string fallbackMaterialName)
        {
            var fm = famDoc.FamilyManager;
            var matParam = fm.AddParameter("Material", GroupTypeId.Materials, SpecTypeId.Reference.Material, isInstance: false);
            if (fm.CurrentType?.AsElementId(matParam) == ElementId.InvalidElementId)
            {
                var matId = new FilteredElementCollector(famDoc).OfClass(typeof(Material)).FirstElementId();
                if (matId == null || matId == ElementId.InvalidElementId)
                    matId = Material.Create(famDoc, fallbackMaterialName);
                fm.Set(matParam, matId);
                famDoc.Regenerate();
            }
            var bodyMat = body.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
            if (bodyMat != null && matParam != null)
                fm.AssociateElementParameterToFamilyParameter(bodyMat, matParam);
        }

        // ------------------------------------------------------------------
        // Pull: read RailingType back to system_types[kind="railing"]
        // ------------------------------------------------------------------

        internal static bool TryBuildPulledRailingSystemType(
            Document doc,
            RailingType rt,
            out Dictionary<string, object> sysTypeDict)
        {
            sysTypeDict = null;
            if (doc == null || rt == null || !rt.IsValidObject)
                return false;

            bool isOwn = IsOwnRailingType(rt, out _);
            if (!TryReadRailingTypeSpec(doc, rt, isOwn, out var spec))
                return false;

            sysTypeDict = BuildPulledRailingSystemTypeDict(rt.Name, spec);
            return true;
        }

        private static bool TryReadRailingTypeSpec(
            Document doc,
            RailingType rt,
            bool isOwn,
            out RailingTypeSpecModel spec)
        {
            spec = null;
            if (doc == null || rt == null || !rt.IsValidObject)
                return false;

            // Foreign types with active handrails or continuous top rails cannot be represented losslessly without altering them on re-apply.
            bool hasPrimaryHandrail = rt.PrimaryHandrailType != null &&
                                      rt.PrimaryHandrailType != ElementId.InvalidElementId &&
                                      rt.PrimaryHandRailPosition != HandRailPosition.None;
            bool hasSecondaryHandrail = rt.SecondaryHandrailType != null &&
                                        rt.SecondaryHandrailType != ElementId.InvalidElementId &&
                                        rt.SecondaryHandRailPosition != HandRailPosition.None;
            bool hasTopRail = (rt.get_Parameter(BuiltInParameter.RAILING_SYSTEM_HAS_TOP_RAIL)?.AsInteger() ?? 0) != 0;

            if (!isOwn && (hasPrimaryHandrail || hasSecondaryHandrail || hasTopRail))
                return false;

            double heightFt = hasTopRail
                ? rt.TopRailHeight
                : (rt.get_Parameter(BuiltInParameter.STAIRS_RAILING_HEIGHT)?.AsDouble() ?? rt.TopRailHeight);
            double heightMm = Math.Round(heightFt * 304.8, 3);
            if (heightMm <= 0.0)
                return false;

            var parsed = new RailingTypeSpecModel { HeightMm = heightMm };
            var railDepthByName = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
            var railCenteredByName = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase);

            // 1. Non-continuous rails
            var railStruct = rt.RailStructure;
            if (railStruct != null)
            {
                int railCount = railStruct.GetNonContinuousRailCount();
                for (int i = 0; i < railCount; i++)
                {
                    var r = railStruct.GetNonContinuousRail(i);
                    if (!TryReadProfileSymbolMm(doc, r.ProfileId, out bool isCircle, out double wMm, out double dMm, out bool centered))
                    {
                        if (!isOwn)
                            return false;
                        // Fallback dimensions if profile was stripped on an own type.
                        isCircle = false;
                        wMm = 50.0;
                        dMm = 50.0;
                        centered = true;
                    }

                    double topHeightMm = centered ? (r.Height * 304.8 + dMm * 0.5) : (r.Height * 304.8);
                    string matName = (r.MaterialId != null && r.MaterialId != ElementId.InvalidElementId)
                        ? (doc.GetElement(r.MaterialId) as Material)?.Name ?? string.Empty
                        : string.Empty;

                    parsed.Rails.Add(new RailingRailSpec
                    {
                        Name = r.Name ?? $"Rail {i + 1}",
                        IsCircle = isCircle,
                        WidthMm = Math.Round(wMm, 3),
                        DepthMm = Math.Round(dMm, 3),
                        HeightMm = Math.Round(topHeightMm, 3),
                        OffsetMm = Math.Round(r.Offset * 304.8, 3),
                        Material = matName
                    });
                    railDepthByName[r.Name ?? string.Empty] = dMm;
                    railCenteredByName[r.Name ?? string.Empty] = centered;
                }
            }

            // 2. Posts & balusters
            string hostRef = BalusterInfo.GetReferenceNameForHost();
            var bp = rt.BalusterPlacement;
            if (bp != null)
            {
                var pp = bp.PostPattern;
                var pat = bp.BalusterPattern;
                string justify = pat != null ? UnmapPatternJustification(pat.DistributionJustification) : "spread";

                bool TryReadBalusterInfoSpec(
                    BalusterInfo info,
                    bool asBaluster,
                    double spacingMm,
                    bool skipEnds,
                    out RailingPostSpec postSpec,
                    out bool isPanel,
                    out double panelWidthMm,
                    BalusterInfo firstRow = null)
                {
                    postSpec = null;
                    isPanel = false;
                    panelWidthMm = 0.0;
                    if (info == null || info.BalusterFamilyId == null || info.BalusterFamilyId == ElementId.InvalidElementId)
                        return false;

                    if (!TryReadBalusterSymbolMm(doc, info.BalusterFamilyId, out isPanel, out bool isCircle, out double wMm, out double dMm, out string matName))
                        return false;

                    if (isPanel)
                        panelWidthMm = dMm;

                    var refs = firstRow == null
                        ? (Base: info.BaseReferenceName, Top: info.TopReferenceName)
                        : RestoreRowReferences(info, firstRow, pp?.StartPost, hostRef);
                    ResolvePulledVerticalRefs(
                        refs.Base,
                        info.BaseOffset * 304.8,
                        refs.Top,
                        info.TopOffset * 304.8,
                        hostRef,
                        heightMm,
                        railDepthByName,
                        railCenteredByName,
                        out string bRail,
                        out double bOffMm,
                        out string tRail,
                        out double tOffMm);

                    postSpec = new RailingPostSpec
                    {
                        Name = info.Name ?? (asBaluster ? "Baluster" : "Post"),
                        IsBaluster = asBaluster,
                        IsCircle = isCircle,
                        WidthMm = Math.Round(wMm, 3),
                        DepthMm = Math.Round(dMm, 3),
                        SpacingMm = Math.Round(spacingMm, 3),
                        SkipEnds = skipEnds,
                        Justify = justify,
                        BottomRail = bRail,
                        BottomOffsetMm = Math.Round(bOffMm, 3),
                        TopRail = tRail,
                        TopOffsetMm = Math.Round(tOffMm, 3),
                        OffsetMm = Math.Round(info.Offset * 304.8, 3),
                        Material = matName
                    };
                    return true;
                }

                // Read end/start post
                RailingPostSpec endPostSpec = null;
                ElementId startPostFamId = pp?.StartPost?.BalusterFamilyId;
                bool hasStartPost = startPostFamId != null && startPostFamId != ElementId.InvalidElementId;
                if (hasStartPost)
                {
                    if (!TryReadBalusterInfoSpec(pp.StartPost, asBaluster: false, spacingMm: 0.0, skipEnds: false, out endPostSpec, out bool spIsPanel, out _) || spIsPanel)
                    {
                        if (!isOwn) return false;
                    }
                }

                // Read main pattern entries
                var activeRows = new List<(BalusterInfo Info, bool IsPanel, bool IsCircle, double WMm, double DMm, string Mat)>();
                if (pat != null)
                {
                    for (int i = 0; i < pat.GetBalusterCount(); i++)
                    {
                        var bi = pat.GetBaluster(i);
                        if (bi.BalusterFamilyId == null || bi.BalusterFamilyId == ElementId.InvalidElementId)
                            continue;
                        if (!TryReadBalusterSymbolMm(doc, bi.BalusterFamilyId, out bool isPanel, out bool isCircle, out double wMm, out double dMm, out string matName))
                        {
                            if (!isOwn) return false;
                            continue;
                        }
                        activeRows.Add((bi, isPanel, isCircle, wMm, dMm, matName));
                    }
                }

                RailingPostSpec finalPost = endPostSpec;
                RailingPostSpec finalBaluster = null;

                if (activeRows.Count == 2 && activeRows[0].IsPanel && !activeRows[1].IsPanel)
                {
                    // Panel + intermediate post pattern
                    var panelRow = activeRows[0];
                    var postRow = activeRows[1];
                    double bayMm = (panelRow.Info.DistanceFromPreviousOrSpace + postRow.Info.DistanceFromPreviousOrSpace) * 304.8;
                    if (TryReadBalusterInfoSpec(postRow.Info, asBaluster: false, spacingMm: bayMm, skipEnds: !hasStartPost, out var midPost, out _, out _, panelRow.Info))
                        finalPost = midPost;

                    ResolvePulledVerticalRefs(
                        panelRow.Info.BaseReferenceName,
                        panelRow.Info.BaseOffset * 304.8,
                        panelRow.Info.TopReferenceName,
                        panelRow.Info.TopOffset * 304.8,
                        hostRef,
                        heightMm,
                        railDepthByName,
                        railCenteredByName,
                        out _,
                        out double panelBotMm,
                        out string panelTopRail,
                        out double panelTopOffMm);

                    double postDepthMm = ResolveRailingSectionDepthMm(postRow.IsCircle, postRow.WMm, postRow.DMm);
                    double sideGapMm = Math.Max(0.0, (bayMm - postDepthMm - panelRow.DMm) * 0.5);
                    parsed.Panel = new RailingPanelSpec
                    {
                        ThicknessMm = Math.Round(panelRow.WMm, 3),
                        OffsetMm = Math.Round(panelRow.Info.Offset * 304.8, 3),
                        BottomMm = Math.Round(panelBotMm, 3),
                        TopRail = panelTopRail,
                        TopGapMm = Math.Round(-panelTopOffMm, 3),
                        SideGapMm = Math.Round(sideGapMm, 3),
                        Material = panelRow.Mat
                    };
                }
                else if (activeRows.Count >= 2 &&
                         activeRows.Take(activeRows.Count - 1).All(r => !r.IsPanel && r.Info.BalusterFamilyId == activeRows[0].Info.BalusterFamilyId) &&
                         !activeRows[activeRows.Count - 1].IsPanel &&
                         activeRows[activeRows.Count - 1].Info.BalusterFamilyId != activeRows[0].Info.BalusterFamilyId)
                {
                    // (N-1) balusters + 1 intermediate post pattern
                    double stepMm = activeRows[0].Info.DistanceFromPreviousOrSpace * 304.8;
                    double bayMm = activeRows.Sum(r => r.Info.DistanceFromPreviousOrSpace) * 304.8;
                    if (TryReadBalusterInfoSpec(activeRows[activeRows.Count - 1].Info, asBaluster: false, spacingMm: bayMm, skipEnds: !hasStartPost, out var midPost, out _, out _, activeRows[0].Info))
                        finalPost = midPost;
                    if (TryReadBalusterInfoSpec(activeRows[0].Info, asBaluster: true, spacingMm: stepMm, skipEnds: false, out var bal, out _, out _))
                        finalBaluster = bal;
                }
                else if (activeRows.Count == 1 && !activeRows[0].IsPanel)
                {
                    var only = activeRows[0];
                    double spacingMm = only.Info.DistanceFromPreviousOrSpace * 304.8;
                    bool matchesStartPost = hasStartPost && only.Info.BalusterFamilyId == startPostFamId;
                    if (matchesStartPost)
                    {
                        if (TryReadBalusterInfoSpec(only.Info, asBaluster: false, spacingMm: spacingMm, skipEnds: false, out var midPost, out _, out _))
                            finalPost = midPost;
                    }
                    else
                    {
                        if (TryReadBalusterInfoSpec(only.Info, asBaluster: true, spacingMm: spacingMm, skipEnds: false, out var bal, out _, out _))
                            finalBaluster = bal;
                    }
                }
                else if (activeRows.Count >= 2 &&
                         activeRows.All(r => !r.IsPanel &&
                                             r.Info.BalusterFamilyId == activeRows[0].Info.BalusterFamilyId &&
                                             Math.Abs(r.Info.DistanceFromPreviousOrSpace - activeRows[0].Info.DistanceFromPreviousOrSpace) < 1e-4))
                {
                    // Identical repeating baluster rows collapse to a single baluster spacing.
                    double stepMm = activeRows[0].Info.DistanceFromPreviousOrSpace * 304.8;
                    if (TryReadBalusterInfoSpec(activeRows[0].Info, asBaluster: true, spacingMm: stepMm, skipEnds: false, out var bal, out _, out _))
                        finalBaluster = bal;
                }
                else if (activeRows.Count > 1 && !isOwn)
                {
                    return false;
                }

                if (bp.UseBalusterPerTreadOnStairs && bp.BalusterPerTreadNumber == 1)
                {
                    if (finalBaluster != null)
                        finalBaluster.Steps = 1;
                    else if (finalPost != null)
                        finalPost.Steps = 1;
                }

                if (finalPost != null)
                    parsed.Posts.Add(finalPost);
                if (finalBaluster != null)
                    parsed.Posts.Add(finalBaluster);
            }

            if (parsed.Rails.Count == 0 && parsed.Posts.Count == 0 && parsed.Panel == null && !isOwn)
                return false;

            spec = parsed;
            return true;
        }

        /// <summary>
        /// The API reports "Host" as the reference of every pattern row after the first one, even when the row is tied to
        /// a rail. Take the references from the same post at the start of the railing. Without it, a top that is not
        /// above the base cannot belong to the host, so use the rail of the first row.
        /// </summary>
        private static (string Base, string Top) RestoreRowReferences(
            BalusterInfo row,
            BalusterInfo firstRow,
            BalusterInfo startPost,
            string hostRef)
        {
            if (startPost != null &&
                startPost.BalusterFamilyId == row.BalusterFamilyId &&
                Math.Abs(startPost.BaseOffset - row.BaseOffset) < 1e-6 &&
                Math.Abs(startPost.TopOffset - row.TopOffset) < 1e-6)
                return (startPost.BaseReferenceName, startPost.TopReferenceName);

            bool topIsHost = string.Equals(row.TopReferenceName, hostRef, StringComparison.OrdinalIgnoreCase);
            return (row.BaseReferenceName, topIsHost && row.TopOffset <= row.BaseOffset ? firstRow.TopReferenceName : row.TopReferenceName);
        }

        private static void ResolvePulledVerticalRefs(
            string baseRef,
            double baseOffMm,
            string topRef,
            double topOffMm,
            string hostRef,
            double heightMm,
            Dictionary<string, double> railDepthByName,
            Dictionary<string, bool> railCenteredByName,
            out string bottomRail,
            out double bottomOffsetMm,
            out string topRail,
            out double topOffsetMm)
        {
            if (!string.IsNullOrWhiteSpace(baseRef) &&
                !string.Equals(baseRef, hostRef, StringComparison.OrdinalIgnoreCase) &&
                railDepthByName.TryGetValue(baseRef, out double bDepth))
            {
                bottomRail = baseRef;
                bool centered = railCenteredByName.TryGetValue(baseRef, out bool c) && c;
                bottomOffsetMm = centered ? (baseOffMm - bDepth * 0.5) : baseOffMm;
            }
            else
            {
                bottomRail = null;
                bottomOffsetMm = baseOffMm;
            }

            if (!string.IsNullOrWhiteSpace(topRef) &&
                !string.Equals(topRef, hostRef, StringComparison.OrdinalIgnoreCase) &&
                railDepthByName.TryGetValue(topRef, out double tDepth))
            {
                topRail = topRef;
                bool centered = railCenteredByName.TryGetValue(topRef, out bool c) && c;
                topOffsetMm = centered ? (topOffMm + tDepth * 0.5) : topOffMm;
            }
            else
            {
                topRail = null;
                topOffsetMm = topOffMm - heightMm;
            }
        }

        private static bool TryReadProfileSymbolMm(
            Document doc,
            ElementId profileId,
            out bool isCircle,
            out double widthMm,
            out double depthMm,
            out bool centered)
        {
            isCircle = false;
            widthMm = 0.0;
            depthMm = 0.0;
            centered = false;

            if (profileId == null || profileId == ElementId.InvalidElementId)
                return false;
            if (!(doc.GetElement(profileId) is FamilySymbol sym))
                return false;

            if (string.Equals(sym.FamilyName, OwnRoundRailProfileFamily, StringComparison.OrdinalIgnoreCase))
            {
                if (!TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingWidth, out double w) || w <= 0.0)
                    return false;
                isCircle = true;
                widthMm = w * 304.8;
                depthMm = widthMm;
                centered = true;
                return true;
            }

            if (string.Equals(sym.FamilyName, OwnRailProfileFamily, StringComparison.OrdinalIgnoreCase))
            {
                if (!TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingWidth, out double w) || w <= 0.0 ||
                    !TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingDepth, out double d) || d <= 0.0)
                    return false;
                isCircle = false;
                widthMm = w * 304.8;
                depthMm = d * 304.8;
                centered = true;
                return true;
            }

            return false;
        }

        private static bool TryReadBalusterSymbolMm(
            Document doc,
            ElementId balusterId,
            out bool isPanel,
            out bool isCircle,
            out double widthMm,
            out double depthMm,
            out string materialName)
        {
            isPanel = false;
            isCircle = false;
            widthMm = 0.0;
            depthMm = 0.0;
            materialName = string.Empty;

            if (balusterId == null || balusterId == ElementId.InvalidElementId)
                return false;
            if (!(doc.GetElement(balusterId) is FamilySymbol sym))
                return false;

            if (TryReadLocalizedElementIdParameter(sym, LocalizedParameterKind.RailingMaterial, out var matId) &&
                doc.GetElement(matId) is Material mat)
            {
                materialName = mat.Name ?? string.Empty;
            }

            if (string.Equals(sym.FamilyName, OwnRoundBalusterFamily, StringComparison.OrdinalIgnoreCase))
            {
                if (!TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingWidth, out double w) || w <= 0.0)
                    return false;
                isCircle = true;
                widthMm = w * 304.8;
                depthMm = widthMm;
                return true;
            }

            if (string.Equals(sym.FamilyName, OwnBalusterFamily, StringComparison.OrdinalIgnoreCase))
            {
                if (!TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingWidth, out double w) || w <= 0.0 ||
                    !TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingDepth, out double d) || d <= 0.0)
                    return false;
                widthMm = w * 304.8;
                depthMm = d * 304.8;
                return true;
            }

            if (string.Equals(sym.FamilyName, OwnBalusterPanelFamily, StringComparison.OrdinalIgnoreCase))
            {
                if (!TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingThickness, out double t) || t <= 0.0 ||
                    !TryReadLocalizedDoubleParameter(sym, LocalizedParameterKind.RailingPanelWidth, out double pw) || pw <= 0.0)
                    return false;
                isPanel = true;
                widthMm = t * 304.8;
                depthMm = pw * 304.8;
                return true;
            }

            return false;
        }

        private static void ApplyRailingFlip(Railing railing, Dictionary<string, object> el)
        {
            if (railing == null || !railing.IsValidObject || el == null)
                return;
            if (!el.ContainsKey("flip"))
                return;
            bool wantFlip = JsonCodec.GetBool(el, "flip", false);
            if (railing.Flipped != wantFlip)
            {
                try { railing.Flip(); } catch { }
            }
        }

        internal static bool HasIncompleteOwnRailingType(Document doc, Element element) =>
            element is Railing rl && rl.IsValidObject &&
            IsOwnRailingType(doc.GetElement(rl.GetTypeId()), out var hash) && IsIncompleteRailingHash(hash);

        internal static bool NeedsRailingTypeRebind(BimBuildContext b, Element existingElement, Dictionary<string, object> el)
        {
            if (b == null || !(existingElement is Railing rl) || !rl.IsValidObject || el == null)
                return false;
            if (HasIncompleteOwnRailingType(b.Doc, rl) && !b.AppliedOwnRailingTypes.Contains(b.Doc.GetElement(rl.GetTypeId()).Name))
                return true;
            // An inline description takes precedence over the type name, so the named type does not apply.
            if (HasInlineRailingTypeSpec(el))
                return false;
            string reqType = JsonCodec.GetString(el, "type_name")?.Trim();
            if (string.IsNullOrEmpty(reqType))
                return false;
            if (!b.ResolvedRailingTypeNames.TryGetValue(reqType, out var resolvedName))
                return false;
            string currentName = b.Doc.GetElement(rl.GetTypeId())?.Name;
            return !string.Equals(currentName, resolvedName, StringComparison.OrdinalIgnoreCase);
        }

        private static void WarnRailingPartEditsIfPresent(BimBuildContext b, Dictionary<string, object> el, string syncKey)
        {
            if (el != null && el.TryGetValue("part_edits", out var peObj) && peObj is IList<object> peList && peList.Count > 0)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "railing_types",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Railing '{syncKey}' has {peList.Count} per-part edit(s) (part_edits) which are not supported by Revit RailingType."
                });
            }
        }
    }
}
