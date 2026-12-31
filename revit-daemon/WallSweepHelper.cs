using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Security.Cryptography;
using System.Text;

namespace Bimmux.RevitDaemon
{
    internal sealed class WallSweepCurve2d
    {
        public string Type { get; set; } // "line" or "arc"
        public double[] Start { get; set; }
        public double[] Mid { get; set; }
        public double[] End { get; set; }
    }

    internal sealed class WallSweepSpec
    {
        public string Id { get; set; }
        public string Name { get; set; }
        public bool IsReveal { get; set; }
        public bool IsVertical { get; set; }
        public bool IsInterior { get; set; }
        public double ElevationMm { get; set; }
        public double OffsetMm { get; set; }
        public double SetbackMm { get; set; }
        public bool CutsWall { get; set; } = true;
        public bool Cuttable { get; set; } = true;
        public string ProfileName { get; set; }
        public List<WallSweepCurve2d> ProfileCurves { get; set; }
        public List<double[]> ProfilePolygon { get; set; }
        public double? WidthMm { get; set; }
        public double? HeightMm { get; set; }
        public string MaterialName { get; set; }

        public string SweepTag => "bimmux:sweep:" + (string.IsNullOrWhiteSpace(Id) ? "0" : Id.Trim());
        public double ElevationFt => ElevationMm / ProfileWallHelper.MmPerFoot;
        public double OffsetFt => OffsetMm / ProfileWallHelper.MmPerFoot;
        public double RevitWallOffsetFt => WallSweepHelper.ComputeRevitWallOffsetFt(IsReveal, OffsetMm);
        public double SetbackFt => SetbackMm / ProfileWallHelper.MmPerFoot;
    }

    /// <summary>
    /// Pure-managed parsing, profile-loop normalization, naming, and template discovery helpers
    /// for Revit <c>WallSweep.Create(wall, sweepTypeId, sweepInfo)</c> (ARC-246).
    /// </summary>
    internal static class WallSweepHelper
    {
        internal const string SweepTagPrefix = "bimmux:sweep:";
        internal const double MinSegmentLenMm = 1.0;

        /// <summary>
        /// Computes the signed <c>WallSweepInfo.WallOffset</c> in feet for Revit API.
        /// Scene IR <c>offset_mm</c> is positive outward from the host wall face for both sweeps and reveals.
        /// In Revit API, positive <c>WallOffset</c> shifts solid sweeps outward, whereas positive
        /// <c>WallOffset</c> shifts reveals inward into the wall (and negative moves them outward).
        /// </summary>
        internal static double ComputeRevitWallOffsetFt(bool isReveal, double offsetMm)
        {
            if (double.IsNaN(offsetMm) || double.IsInfinity(offsetMm))
                return 0.0;
            double offsetFt = offsetMm / ProfileWallHelper.MmPerFoot;
            return isReveal ? -offsetFt : offsetFt;
        }

        /// <summary>
        /// Guard preventing mutation of pre-existing native Revit sweep/reveal types.
        /// Type parameters may only be edited when the type is an existing bimmux-owned type
        /// or a freshly duplicated copy.
        /// </summary>
        internal static bool ShouldMutateSweepTypeParameters(bool matchedExistingOwnedType, bool duplicatedNewType)
        {
            return matchedExistingOwnedType || duplicatedNewType;
        }

        internal static bool HasWallSweepsField(Dictionary<string, object> el)
        {
            if (el == null)
                return false;
            return el.ContainsKey("sweeps") || el.ContainsKey("wall_sweeps");
        }

        internal static List<WallSweepSpec> ExtractWallSweeps(
            Dictionary<string, object> el,
            double unitToMmFactor = 1.0)
        {
            var results = new List<WallSweepSpec>();
            if (el == null)
                return results;

            IList<object> rawList = null;
            if (el.TryGetValue("sweeps", out var sObj) && sObj is IList<object> sl)
                rawList = sl;
            else if (el.TryGetValue("wall_sweeps", out var wsObj) && wsObj is IList<object> wsl)
                rawList = wsl;

            if (rawList == null || rawList.Count == 0)
                return results;

            for (int i = 0; i < rawList.Count; i++)
            {
                if (!(rawList[i] is Dictionary<string, object> dict))
                    continue;

                string kindStr = (JsonCodec.GetString(dict, "kind", "sweep") ?? "sweep").Trim().ToLowerInvariant();
                bool isReveal = kindStr == "reveal";

                string orientStr = (JsonCodec.GetString(dict, "orientation", "horizontal") ?? "horizontal").Trim().ToLowerInvariant();
                bool isVertical = orientStr == "vertical";

                string sideStr = (JsonCodec.GetString(dict, "side", "exterior") ?? "exterior").Trim().ToLowerInvariant();
                bool isInterior = sideStr == "interior" || sideStr == "inside" || sideStr == "inner";

                double elevMm = 0.0;
                if (isVertical)
                {
                    if (TryReadMm(dict, "distance_mm", 1.0, out double dmm))
                        elevMm = dmm;
                    else if (TryReadMm(dict, "elevation_mm", 1.0, out double emm))
                        elevMm = emm;
                    else if (TryReadMm(dict, "distance", unitToMmFactor, out double d))
                        elevMm = d;
                    else if (TryReadMm(dict, "elevation", unitToMmFactor, out double e))
                        elevMm = e;
                }
                else
                {
                    if (TryReadMm(dict, "elevation_mm", 1.0, out double emm))
                        elevMm = emm;
                    else if (TryReadMm(dict, "distance_mm", 1.0, out double dmm))
                        elevMm = dmm;
                    else if (TryReadMm(dict, "elevation", unitToMmFactor, out double e))
                        elevMm = e;
                    else if (TryReadMm(dict, "distance", unitToMmFactor, out double d))
                        elevMm = d;
                }

                double offsetMm = 0.0;
                if (TryReadMm(dict, "offset_mm", 1.0, out double omm))
                    offsetMm = omm;
                else if (TryReadMm(dict, "offset", unitToMmFactor, out double o))
                    offsetMm = o;

                double setbackMm = 0.0;
                if (TryReadMm(dict, "setback_mm", 1.0, out double sbmm))
                    setbackMm = sbmm;
                else if (TryReadMm(dict, "setback", unitToMmFactor, out double sb))
                    setbackMm = sb;

                double? widthMm = null;
                if (TryReadMm(dict, "width_mm", 1.0, out double wmm) && wmm > MinSegmentLenMm)
                    widthMm = wmm;
                else if (TryReadMm(dict, "width", unitToMmFactor, out double w) && w > MinSegmentLenMm)
                    widthMm = w;

                double? heightMm = null;
                if (TryReadMm(dict, "height_mm", 1.0, out double hmm) && hmm > MinSegmentLenMm)
                    heightMm = hmm;
                else if (TryReadMm(dict, "height", unitToMmFactor, out double h) && h > MinSegmentLenMm)
                    heightMm = h;

                var curves = ParseCurves2d(dict);
                var polygon = ParsePolygon2d(dict);

                string id = JsonCodec.GetString(dict, "id", string.Empty);
                if (string.IsNullOrWhiteSpace(id))
                    id = string.Format(CultureInfo.InvariantCulture, "{0}_{1}", isReveal ? "reveal" : "sweep", i);

                string name = JsonCodec.GetString(dict, "name", string.Empty);
                string profileName = JsonCodec.GetString(dict, "profile_name", string.Empty);
                string material = JsonCodec.GetString(dict, "material", string.Empty);

                results.Add(new WallSweepSpec
                {
                    Id = id,
                    Name = !string.IsNullOrWhiteSpace(name) ? name : (!string.IsNullOrWhiteSpace(profileName) ? profileName : id),
                    IsReveal = isReveal,
                    IsVertical = isVertical,
                    IsInterior = isInterior,
                    ElevationMm = elevMm,
                    OffsetMm = offsetMm,
                    SetbackMm = setbackMm,
                    CutsWall = JsonCodec.GetBool(dict, "cuts_wall", true),
                    Cuttable = JsonCodec.GetBool(dict, "cuttable", true),
                    ProfileName = profileName,
                    ProfileCurves = curves,
                    ProfilePolygon = polygon,
                    WidthMm = widthMm,
                    HeightMm = heightMm,
                    MaterialName = material
                });
            }

            return results;
        }

        /// <summary>
        /// Normalizes a <see cref="WallSweepSpec"/> into a closed 2D line/arc curve loop (in mm)
        /// suitable for creating detail lines in a Revit Profile family.
        /// For reveals given with positive depth coordinates (<c>u &gt;= 0</c>), mirrors <c>u -&gt; -u</c>
        /// so the profile cuts inward into the host wall face.
        /// </summary>
        internal static List<WallSweepCurve2d> NormalizeSweepProfileCurves(WallSweepSpec spec)
        {
            var raw = new List<WallSweepCurve2d>();
            if (spec == null)
                return raw;

            if (spec.ProfileCurves != null && spec.ProfileCurves.Count >= 2)
            {
                foreach (var c in spec.ProfileCurves)
                {
                    if (c?.Start == null || c.End == null || c.Start.Length < 2 || c.End.Length < 2)
                        continue;
                    if (Dist2(c.Start, c.End) < MinSegmentLenMm)
                        continue;
                    raw.Add(new WallSweepCurve2d
                    {
                        Type = string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase) && c.Mid != null && c.Mid.Length >= 2
                            ? "arc"
                            : "line",
                        Start = new[] { c.Start[0], c.Start[1] },
                        Mid = c.Mid != null && c.Mid.Length >= 2 ? new[] { c.Mid[0], c.Mid[1] } : null,
                        End = new[] { c.End[0], c.End[1] }
                    });
                }

                // Stitch small endpoint gaps (<= MinSegmentLenMm) left behind if a sliver segment was collapsed.
                for (int i = 0; i < raw.Count; i++)
                {
                    int next = (i + 1) % raw.Count;
                    double gap = Dist2(raw[i].End, raw[next].Start);
                    if (gap > 1e-6 && gap <= MinSegmentLenMm + 1e-6)
                    {
                        if (string.Equals(raw[i].Type, "line", StringComparison.OrdinalIgnoreCase))
                        {
                            raw[i].End[0] = raw[next].Start[0];
                            raw[i].End[1] = raw[next].Start[1];
                        }
                        else if (string.Equals(raw[next].Type, "line", StringComparison.OrdinalIgnoreCase))
                        {
                            raw[next].Start[0] = raw[i].End[0];
                            raw[next].Start[1] = raw[i].End[1];
                        }
                    }
                }
            }
            else if (spec.ProfilePolygon != null && spec.ProfilePolygon.Count >= 3)
            {
                var pts = CleanPolygon2d(spec.ProfilePolygon);
                for (int i = 0; i < pts.Count; i++)
                {
                    var a = pts[i];
                    var b = pts[(i + 1) % pts.Count];
                    if (Dist2(a, b) < MinSegmentLenMm)
                        continue;
                    raw.Add(new WallSweepCurve2d
                    {
                        Type = "line",
                        Start = new[] { a[0], a[1] },
                        End = new[] { b[0], b[1] }
                    });
                }
            }
            else if (spec.WidthMm.HasValue && spec.HeightMm.HasValue &&
                     spec.WidthMm.Value > MinSegmentLenMm && spec.HeightMm.Value > MinSegmentLenMm)
            {
                double w = spec.WidthMm.Value;
                double h = spec.HeightMm.Value;
                var corners = new[]
                {
                    new[] { 0.0, 0.0 },
                    new[] { w, 0.0 },
                    new[] { w, h },
                    new[] { 0.0, h }
                };
                for (int i = 0; i < 4; i++)
                {
                    var a = corners[i];
                    var b = corners[(i + 1) % 4];
                    raw.Add(new WallSweepCurve2d
                    {
                        Type = "line",
                        Start = new[] { a[0], a[1] },
                        End = new[] { b[0], b[1] }
                    });
                }
            }

            if (raw.Count < 2)
                return new List<WallSweepCurve2d>();

            if (spec.IsReveal)
            {
                bool allNonNeg = true;
                foreach (var c in raw)
                {
                    if (c.Start[0] < -1e-6 || c.End[0] < -1e-6 || (c.Mid != null && c.Mid[0] < -1e-6))
                    {
                        allNonNeg = false;
                        break;
                    }
                }
                if (allNonNeg)
                {
                    foreach (var c in raw)
                    {
                        c.Start[0] = -c.Start[0];
                        c.End[0] = -c.End[0];
                        if (c.Mid != null)
                            c.Mid[0] = -c.Mid[0];
                    }
                }
            }

            return raw;
        }

        internal static string ComputeProfileSignature(IReadOnlyList<WallSweepCurve2d> curves, bool isReveal)
        {
            var sb = new StringBuilder();
            sb.Append(isReveal ? "R|" : "S|");
            if (curves != null)
            {
                for (int i = 0; i < curves.Count; i++)
                {
                    var c = curves[i];
                    sb.Append(c.Type).Append(':');
                    sb.AppendFormat(CultureInfo.InvariantCulture, "{0:F2},{1:F2}->{2:F2},{3:F2}",
                        c.Start[0], c.Start[1], c.End[0], c.End[1]);
                    if (c.Mid != null)
                        sb.AppendFormat(CultureInfo.InvariantCulture, "@{0:F2},{1:F2}", c.Mid[0], c.Mid[1]);
                    sb.Append(';');
                }
            }
            using (var sha = SHA256.Create())
            {
                var hash = sha.ComputeHash(Encoding.UTF8.GetBytes(sb.ToString()));
                var hex = new StringBuilder(8);
                for (int i = 0; i < 4; i++)
                    hex.AppendFormat(CultureInfo.InvariantCulture, "{0:x2}", hash[i]);
                return hex.ToString();
            }
        }

        internal static string BuildProfileFamilyName(string sweepName, bool isReveal, string profileSig)
        {
            string clean = SanitizeRevitName(sweepName, 36);
            string kindTag = isReveal ? "WallRevealProfile_" : "WallSweepProfile_";
            string sig = string.IsNullOrWhiteSpace(profileSig) ? "00000000" : profileSig.Trim();
            return "bimmux_" + kindTag + clean + "_" + sig;
        }

        internal static string BuildSweepTypeName(string sweepName, bool isReveal, string profileSig, string materialName)
        {
            string clean = SanitizeRevitName(sweepName, 36);
            string kindTag = isReveal ? "WallReveal_" : "WallSweep_";
            string matTag = string.IsNullOrWhiteSpace(materialName) ? string.Empty : "_" + SanitizeRevitName(materialName, 16);
            string sig = string.IsNullOrWhiteSpace(profileSig) ? "00000000" : profileSig.Trim();
            return "bimmux_" + kindTag + clean + matTag + "_" + sig;
        }

        /// <summary>
        /// Lists prioritized candidate paths for a metric Revit wall-sweep/profile family template (.rft).
        /// </summary>
        internal static List<string> FindWallSweepProfileTemplateCandidates(
            string revitVersion,
            string appTemplatePath,
            string envOverrideDir,
            string commonAppData)
        {
            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            string[] fileNames =
            {
                "Metric Profile-Hosted.rft",
                "Metric Profile.rft",
                "Profile-Hosted.rft",
                "Profile.rft",
                "Метрическая система, профиль (основа).rft",
                "Метрическая система, профиль.rft"
            };
            string[] subDirs = { "", "English", "English_I", "Russian", "Profiles" };

            void AddCandidate(string path)
            {
                if (!string.IsNullOrWhiteSpace(path) && seen.Add(path))
                    results.Add(path);
            }

            void ExpandRoot(string root)
            {
                if (string.IsNullOrWhiteSpace(root))
                    return;
                string trimmed = root.Trim();
                foreach (var sub in subDirs)
                {
                    string dir = string.IsNullOrEmpty(sub) ? trimmed : Path.Combine(trimmed, sub);
                    foreach (var fn in fileNames)
                        AddCandidate(Path.Combine(dir, fn));
                }
            }

            ExpandRoot(envOverrideDir);
            ExpandRoot(appTemplatePath);
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                ExpandRoot(Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates"));
            }

            return results;
        }

        private static string SanitizeRevitName(string raw, int maxLen)
        {
            string s = string.IsNullOrWhiteSpace(raw) ? "Custom" : raw.Trim();
            var chars = new char[s.Length];
            for (int i = 0; i < s.Length; i++)
            {
                char ch = s[i];
                bool forbidden = ch == '\\' || ch == ':' || ch == '{' || ch == '}' || ch == '[' || ch == ']' ||
                                 ch == '|' || ch == ';' || ch == '<' || ch == '>' || ch == '?' || ch == '`' ||
                                 ch == '~' || ch == '/' || ch == '*' || ch == '"';
                chars[i] = forbidden ? '_' : ch;
            }
            string clean = new string(chars).Trim();
            if (clean.Length > maxLen)
                clean = clean.Substring(0, maxLen).TrimEnd();
            return string.IsNullOrEmpty(clean) ? "Custom" : clean;
        }

        private static bool TryReadMm(Dictionary<string, object> dict, string key, double factor, out double value)
        {
            value = 0.0;
            if (dict == null || !dict.TryGetValue(key, out var raw))
                return false;
            if (!ProfileWallHelper.TryToDouble(raw, out double v))
                return false;
            value = v * factor;
            return true;
        }

        private static List<WallSweepCurve2d> ParseCurves2d(Dictionary<string, object> dict)
        {
            var list = new List<WallSweepCurve2d>();
            if (dict == null || !dict.TryGetValue("profile_curves", out var raw) || !(raw is IList<object> items))
                return list;

            foreach (var item in items)
            {
                if (!(item is Dictionary<string, object> seg))
                    continue;
                if (!TryReadPt2(seg, "start", out var start) || !TryReadPt2(seg, "end", out var end))
                    continue;
                string type = (JsonCodec.GetString(seg, "type", "line") ?? "line").Trim().ToLowerInvariant();
                double[] mid = null;
                if (type == "arc" && TryReadPt2(seg, "mid", out var m))
                    mid = m;
                else
                    type = "line";

                list.Add(new WallSweepCurve2d
                {
                    Type = type,
                    Start = start,
                    Mid = mid,
                    End = end
                });
            }
            return list;
        }

        private static List<double[]> ParsePolygon2d(Dictionary<string, object> dict)
        {
            var pts = new List<double[]>();
            if (dict == null || !dict.TryGetValue("profile_polygon", out var raw) || !(raw is IList<object> items))
                return pts;

            foreach (var item in items)
            {
                if (item is IList<object> pair && pair.Count >= 2 &&
                    ProfileWallHelper.TryToDouble(pair[0], out double u) &&
                    ProfileWallHelper.TryToDouble(pair[1], out double v))
                {
                    pts.Add(new[] { u, v });
                }
            }
            return pts;
        }

        private static bool TryReadPt2(Dictionary<string, object> dict, string key, out double[] pt)
        {
            pt = null;
            if (dict == null || !dict.TryGetValue(key, out var raw) || !(raw is IList<object> list) || list.Count < 2)
                return false;
            if (!ProfileWallHelper.TryToDouble(list[0], out double u) ||
                !ProfileWallHelper.TryToDouble(list[1], out double v))
                return false;
            pt = new[] { u, v };
            return true;
        }

        private static List<double[]> CleanPolygon2d(IList<double[]> raw)
        {
            var clean = new List<double[]>(raw.Count);
            for (int i = 0; i < raw.Count; i++)
            {
                var p = raw[i];
                if (p == null || p.Length < 2)
                    continue;
                if (clean.Count > 0 && Dist2(clean[clean.Count - 1], p) < MinSegmentLenMm)
                    continue;
                clean.Add(new[] { p[0], p[1] });
            }
            while (clean.Count >= 2 && Dist2(clean[0], clean[clean.Count - 1]) < MinSegmentLenMm)
                clean.RemoveAt(clean.Count - 1);
            return clean;
        }

        private static double Dist2(double[] a, double[] b)
        {
            double dx = b[0] - a[0];
            double dy = b[1] - a[1];
            return Math.Sqrt(dx * dx + dy * dy);
        }
    }
}
