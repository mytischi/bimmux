using System;
using System.Collections.Generic;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed 3D vector helper for extrusion roof reference-plane and profile math
    /// (zero RevitAPI dependency so xUnit tests run headlessly).
    /// </summary>
    internal readonly struct RoofVec3
    {
        public double X { get; }
        public double Y { get; }
        public double Z { get; }

        public RoofVec3(double x, double y, double z)
        {
            X = x;
            Y = y;
            Z = z;
        }

        public double Length => Math.Sqrt(X * X + Y * Y + Z * Z);

        public bool IsFinite =>
            !double.IsNaN(X) && !double.IsInfinity(X) &&
            !double.IsNaN(Y) && !double.IsInfinity(Y) &&
            !double.IsNaN(Z) && !double.IsInfinity(Z);

        public static RoofVec3 Add(RoofVec3 a, RoofVec3 b) => new RoofVec3(a.X + b.X, a.Y + b.Y, a.Z + b.Z);
        public static RoofVec3 Sub(RoofVec3 a, RoofVec3 b) => new RoofVec3(a.X - b.X, a.Y - b.Y, a.Z - b.Z);
        public static RoofVec3 Scale(RoofVec3 v, double s) => new RoofVec3(v.X * s, v.Y * s, v.Z * s);
        public static double Dot(RoofVec3 a, RoofVec3 b) => a.X * b.X + a.Y * b.Y + a.Z * b.Z;

        public static RoofVec3 Cross(RoofVec3 a, RoofVec3 b) => new RoofVec3(
            a.Y * b.Z - a.Z * b.Y,
            a.Z * b.X - a.X * b.Z,
            a.X * b.Y - a.Y * b.X);

        public bool TryNormalize(out RoofVec3 unit)
        {
            double len = Length;
            if (!IsFinite || double.IsNaN(len) || double.IsInfinity(len) || len < 1e-9)
            {
                unit = default;
                return false;
            }
            unit = new RoofVec3(X / len, Y / len, Z / len);
            return true;
        }
    }

    internal enum RoofExtrusionCurveKind
    {
        Line,
        Arc
    }

    internal sealed class RoofExtrusionCurveSpec
    {
        public RoofExtrusionCurveKind Kind { get; }
        public RoofVec3 Start { get; }
        public RoofVec3? Mid { get; }
        public RoofVec3 End { get; }

        public RoofExtrusionCurveSpec(RoofExtrusionCurveKind kind, RoofVec3 start, RoofVec3 end, RoofVec3? mid = null)
        {
            Kind = kind;
            Start = start;
            End = end;
            Mid = mid;
        }
    }

    internal sealed class RoofExtrusionSpec
    {
        public RoofVec3 Origin { get; }
        public RoofVec3 UAxis { get; }
        public RoofVec3 Normal { get; }
        public double ExtrusionStart { get; }
        public double ExtrusionEnd { get; }
        public IReadOnlyList<RoofExtrusionCurveSpec> Profile { get; }
        public string ThicknessSide { get; }

        public RoofExtrusionSpec(
            RoofVec3 origin,
            RoofVec3 uAxis,
            RoofVec3 normal,
            double extrusionStart,
            double extrusionEnd,
            IReadOnlyList<RoofExtrusionCurveSpec> profile,
            string thicknessSide)
        {
            Origin = origin;
            UAxis = uAxis;
            Normal = normal;
            ExtrusionStart = extrusionStart;
            ExtrusionEnd = extrusionEnd;
            Profile = profile;
            ThicknessSide = thicknessSide;
        }
    }

    /// <summary>
    /// Pure-managed parser and geometric helper for Scene IR extrusion roofs (ARC-250),
    /// feeding Revit's <c>Document.Create.NewExtrusionRoof</c>.
    /// </summary>
    internal static class RoofExtrusionHelper
    {
        internal const string ReferencePlaneNamePrefix = "bimmux_ext_roof_";

        internal static bool HasExtrusion(Dictionary<string, object> el)
        {
            return el != null
                && el.TryGetValue("extrusion", out var raw)
                && raw is Dictionary<string, object>;
        }

        private static double? TryReadDouble(object raw)
        {
            if (raw == null) return null;
            if (raw is double d) return (!double.IsNaN(d) && !double.IsInfinity(d)) ? d : (double?)null;
            if (raw is float f) return (!float.IsNaN(f) && !float.IsInfinity(f)) ? (double)f : (double?)null;
            if (raw is int i) return (double)i;
            if (raw is long l) return (double)l;
            if (raw is decimal dec) return (double)dec;
            if (double.TryParse(raw.ToString(), NumberStyles.Float, CultureInfo.InvariantCulture, out var parsed)
                && !double.IsNaN(parsed) && !double.IsInfinity(parsed))
                return parsed;
            return null;
        }

        private static double? TryReadDouble(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var raw))
                return null;
            return TryReadDouble(raw);
        }

        private static bool TryReadVec3(Dictionary<string, object> dict, string key, out RoofVec3 vec)
        {
            vec = default;
            if (dict == null || !dict.TryGetValue(key, out var raw) || raw is not IList<object> arr || arr.Count < 3)
                return false;
            var x = TryReadDouble(arr[0]);
            var y = TryReadDouble(arr[1]);
            var z = TryReadDouble(arr[2]);
            if (!x.HasValue || !y.HasValue || !z.HasValue)
                return false;
            vec = new RoofVec3(x.Value, y.Value, z.Value);
            return vec.IsFinite;
        }

        /// <summary>
        /// Parse and validate an IR roof element's <c>extrusion</c> specification.
        /// </summary>
        internal static bool TryParse(
            Dictionary<string, object> el,
            out RoofExtrusionSpec spec,
            out string error)
        {
            spec = null;
            error = null;

            if (el == null || !el.TryGetValue("extrusion", out var extRaw) || extRaw is not Dictionary<string, object> ext)
            {
                error = "Missing 'extrusion' object on roof element.";
                return false;
            }

            if (!TryReadVec3(ext, "origin", out var origin))
            {
                error = "Extrusion roof requires a valid 3D 'origin' point [x, y, z].";
                return false;
            }

            if (!TryReadVec3(ext, "normal", out var rawNormal) || !rawNormal.TryNormalize(out var normal))
            {
                error = "Extrusion roof requires a non-zero 3D 'normal' vector.";
                return false;
            }

            var upSeed = Math.Abs(normal.Z) < 0.999 ? new RoofVec3(0.0, 0.0, 1.0) : new RoofVec3(0.0, 1.0, 0.0);
            double vn = RoofVec3.Dot(upSeed, normal);
            var rawV = RoofVec3.Sub(upSeed, RoofVec3.Scale(normal, vn));
            if (!rawV.TryNormalize(out var vAxis))
            {
                error = "Could not construct orthogonal vertical axis for extrusion roof reference plane.";
                return false;
            }

            RoofVec3 uAxis;
            if (TryReadVec3(ext, "u_axis", out var rawU))
            {
                double un = RoofVec3.Dot(rawU, normal);
                double uv = RoofVec3.Dot(rawU, vAxis);
                var orthoU = RoofVec3.Sub(RoofVec3.Sub(rawU, RoofVec3.Scale(normal, un)), RoofVec3.Scale(vAxis, uv));
                if (!orthoU.TryNormalize(out uAxis))
                {
                    if (!RoofVec3.Cross(normal, vAxis).TryNormalize(out uAxis))
                    {
                        error = "Could not construct reference plane horizontal axis.";
                        return false;
                    }
                }
            }
            else if (!RoofVec3.Cross(normal, vAxis).TryNormalize(out uAxis))
            {
                error = "Could not derive reference plane horizontal axis from 'normal'.";
                return false;
            }

            var startVal = TryReadDouble(ext, "extrusion_start");
            var endVal = TryReadDouble(ext, "extrusion_end");
            if (!startVal.HasValue || !endVal.HasValue)
            {
                error = "Extrusion roof requires numeric 'extrusion_start' and 'extrusion_end'.";
                return false;
            }
            if (Math.Abs(endVal.Value - startVal.Value) < 1e-4)
            {
                error = "Extrusion roof has near-zero depth (extrusion_start == extrusion_end).";
                return false;
            }

            if (!ext.TryGetValue("profile", out var profRaw) || profRaw is not IList<object> profList || profList.Count == 0)
            {
                error = "Extrusion roof requires a non-empty 'profile' curve array.";
                return false;
            }

            var curves = new List<RoofExtrusionCurveSpec>(profList.Count);
            for (int i = 0; i < profList.Count; i++)
            {
                if (profList[i] is not Dictionary<string, object> seg)
                {
                    error = $"Extrusion profile curve [{i}] must be a curve object.";
                    return false;
                }
                string ctype = (JsonCodec.GetString(seg, "type", "line") ?? "line").Trim().ToLowerInvariant();
                if (!TryReadVec3(seg, "start", out var startPt) || !TryReadVec3(seg, "end", out var endPt))
                {
                    error = $"Extrusion profile curve [{i}] requires valid 3D 'start' and 'end' points.";
                    return false;
                }
                if (RoofVec3.Sub(endPt, startPt).Length < 1e-6)
                {
                    error = $"Extrusion profile curve [{i}] has coincident start and end points.";
                    return false;
                }

                if (ctype == "arc")
                {
                    if (!TryReadVec3(seg, "mid", out var midPt))
                    {
                        error = $"Extrusion profile arc curve [{i}] requires a valid 3D 'mid' point.";
                        return false;
                    }
                    var ab = RoofVec3.Sub(midPt, startPt);
                    var ac = RoofVec3.Sub(endPt, startPt);
                    if (RoofVec3.Cross(ab, ac).Length < 1e-9)
                    {
                        // Collinear arc degrades cleanly to a line segment rather than failing Revit Arc.Create.
                        curves.Add(new RoofExtrusionCurveSpec(RoofExtrusionCurveKind.Line, startPt, endPt));
                    }
                    else
                    {
                        curves.Add(new RoofExtrusionCurveSpec(RoofExtrusionCurveKind.Arc, startPt, endPt, midPt));
                    }
                }
                else if (ctype == "line")
                {
                    curves.Add(new RoofExtrusionCurveSpec(RoofExtrusionCurveKind.Line, startPt, endPt));
                }
                else
                {
                    error = $"Unsupported extrusion profile curve type '{ctype}' at index {i}. Expected 'line' or 'arc'.";
                    return false;
                }
            }

            string thicknessSide = (JsonCodec.GetString(ext, "thickness_side", "down") ?? "down").Trim().ToLowerInvariant();
            if (thicknessSide != "up")
                thicknessSide = "down";

            spec = new RoofExtrusionSpec(
                origin,
                uAxis,
                normal,
                startVal.Value,
                endVal.Value,
                curves,
                thicknessSide);
            return true;
        }

        /// <summary>
        /// Compute two well-separated horizontal endpoints on the vertical reference plane
        /// spanning the profile's <c>UAxis</c> extent plus padding (for <c>NewReferencePlane</c>).
        /// </summary>
        internal static (RoofVec3 BubbleEnd, RoofVec3 FreeEnd) ComputeReferencePlaneEndpoints(
            RoofExtrusionSpec spec,
            double padUnits)
        {
            double uMin = double.PositiveInfinity;
            double uMax = double.NegativeInfinity;

            void Include(RoofVec3 pt)
            {
                double u = RoofVec3.Dot(RoofVec3.Sub(pt, spec.Origin), spec.UAxis);
                if (u < uMin) uMin = u;
                if (u > uMax) uMax = u;
            }

            foreach (var c in spec.Profile)
            {
                Include(c.Start);
                Include(c.End);
                if (c.Mid.HasValue)
                    Include(c.Mid.Value);
            }

            double pad = Math.Max(Math.Abs(padUnits), 1.0);
            if (double.IsInfinity(uMin) || double.IsInfinity(uMax) || (uMax - uMin) < 1e-4)
            {
                uMin = -pad;
                uMax = pad;
            }
            else
            {
                uMin -= pad;
                uMax += pad;
            }

            var bubbleEnd = RoofVec3.Add(spec.Origin, RoofVec3.Scale(spec.UAxis, uMin));
            var freeEnd = RoofVec3.Add(spec.Origin, RoofVec3.Scale(spec.UAxis, uMax));
            return (bubbleEnd, freeEnd);
        }

        /// <summary>
        /// Validate constraints imposed by Revit <c>Document.Create.NewExtrusionRoof</c>:
        /// 1. Extrusion direction (<c>Normal</c>) must be horizontal (<c>|Normal.Z| &lt;= 1e-4</c>)
        ///    so the profile lies on a vertical <c>ReferencePlane</c>.
        /// 2. <c>ThicknessSide</c> must be <c>"down"</c>, matching Revit's fixed downward shell
        ///    thickening (rejects <c>"up"</c> instead of silently misplacing the roof downward).
        /// </summary>
        internal static bool TryValidateForRevit(
            RoofExtrusionSpec spec,
            out string errorCode,
            out string error,
            out string hint)
        {
            errorCode = null;
            error = null;
            hint = null;

            if (spec == null)
            {
                errorCode = "INVALID_ROOF_EXTRUSION";
                error = "Extrusion roof specification is null.";
                return false;
            }

            if (Math.Abs(spec.Normal.Z) > 1e-4)
            {
                errorCode = "UNSUPPORTED_ROOF_EXTRUSION_NORMAL";
                error = $"Revit NewExtrusionRoof requires a vertical reference plane with a horizontal extrusion normal (|normal.z| <= 1e-4), got normal=[{spec.Normal.X:F4}, {spec.Normal.Y:F4}, {spec.Normal.Z:F4}].";
                hint = "Set extrusion.normal to a horizontal unit vector [nx, ny, 0] perpendicular to a vertical profile plane.";
                return false;
            }

            if (string.Equals(spec.ThicknessSide, "up", StringComparison.OrdinalIgnoreCase))
            {
                errorCode = "UNSUPPORTED_ROOF_EXTRUSION_THICKNESS_SIDE";
                error = "Revit NewExtrusionRoof always thickens downward from the profile curve and cannot natively represent extrusion.thickness_side='up' without shifting the shell.";
                hint = "Set extrusion.thickness_side to 'down' and offset the profile curve upward by the roof thickness.";
                return false;
            }

            return true;
        }

        /// <summary>
        /// Align the signed extrusion interval <c>[startVal, endVal]</c> along IR <c>Normal</c>
        /// to the actual Revit <c>ReferencePlane.Normal</c> direction (<paramref name="normalDot"/>).
        /// Always returns <c>Start &lt; End</c> covering the exact same 3D slab span.
        /// </summary>
        internal static (double Start, double End) AlignExtrusionRange(
            double startVal,
            double endVal,
            double normalDot)
        {
            double a = normalDot < 0.0 ? -endVal : startVal;
            double b = normalDot < 0.0 ? -startVal : endVal;
            return a <= b ? (a, b) : (b, a);
        }

        /// <summary>
        /// Builds a deterministic, Revit-safe <c>ReferencePlane.Name</c> scoped to an extrusion roof
        /// <paramref name="syncKey"/> so re-applies can clean up stale bimmux-owned reference planes
        /// without touching user-created planes or colliding across sanitized keys.
        /// </summary>
        internal static string BuildReferencePlaneName(string syncKey)
        {
            string raw = syncKey ?? string.Empty;
            var slugBuilder = new StringBuilder(32);
            bool prevUnderscore = false;
            for (int i = 0; i < raw.Length && slugBuilder.Length < 32; i++)
            {
                char ch = raw[i];
                bool isAsciiAlphaNum =
                    (ch >= 'a' && ch <= 'z') ||
                    (ch >= 'A' && ch <= 'Z') ||
                    (ch >= '0' && ch <= '9');
                if (isAsciiAlphaNum || ch == '-')
                {
                    slugBuilder.Append(ch);
                    prevUnderscore = false;
                }
                else if (!prevUnderscore && slugBuilder.Length > 0)
                {
                    slugBuilder.Append('_');
                    prevUnderscore = true;
                }
            }

            string slug = slugBuilder.ToString().Trim('_');
            if (string.IsNullOrEmpty(slug))
                slug = "roof";

            byte[] hashBytes;
            using (var sha = SHA256.Create())
            {
                hashBytes = sha.ComputeHash(Encoding.UTF8.GetBytes(raw));
            }
            var hex = new StringBuilder(12);
            for (int i = 0; i < 6; i++)
                hex.Append(hashBytes[i].ToString("x2", CultureInfo.InvariantCulture));

            return $"{ReferencePlaneNamePrefix}{slug}_{hex}";
        }

        internal static bool IsBimmuxRoofReferencePlaneName(string name)
        {
            return !string.IsNullOrEmpty(name) &&
                name.StartsWith(ReferencePlaneNamePrefix, StringComparison.OrdinalIgnoreCase);
        }
    }
}
