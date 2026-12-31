using System;
using System.Collections.Generic;
using System.Globalization;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed 3D point in millimeters for profiled-wall constraint and bounding-box verification.
    /// </summary>
    internal readonly struct Point3Mm
    {
        public double X { get; }
        public double Y { get; }
        public double Z { get; }

        public Point3Mm(double x, double y, double z)
        {
            X = x;
            Y = y;
            Z = z;
        }
    }

    /// <summary>
    /// Target Revit wall constraint parameters computed for a profiled wall (<c>Wall.Create(doc, profile, ...)</c>).
    /// </summary>
    internal readonly struct ProfileWallConstraintTargets
    {
        public bool ClearTopConstraint { get; }
        public double BaseOffsetMm { get; }
        public double HeightMm { get; }
        public bool DerivedFromProfile { get; }

        public double BaseOffsetFt => BaseOffsetMm / ProfileWallHelper.MmPerFoot;
        public double HeightFt => HeightMm / ProfileWallHelper.MmPerFoot;

        public ProfileWallConstraintTargets(
            bool clearTopConstraint,
            double baseOffsetMm,
            double heightMm,
            bool derivedFromProfile)
        {
            ClearTopConstraint = clearTopConstraint;
            BaseOffsetMm = baseOffsetMm;
            HeightMm = heightMm;
            DerivedFromProfile = derivedFromProfile;
        }
    }

    /// <summary>
    /// Result of comparing a wall's actual 2D <c>LocationCurve</c> endpoints against its expected IR centerline.
    /// </summary>
    internal readonly struct LocationCurveDriftResult
    {
        public bool Drifted { get; }
        public bool IsReversed { get; }
        public double MaxDriftMm { get; }
        public double StartDriftMm { get; }
        public double EndDriftMm { get; }
        public double LengthDeltaMm { get; }
        public double ToleranceMm { get; }

        public LocationCurveDriftResult(
            bool drifted,
            bool isReversed,
            double maxDriftMm,
            double startDriftMm,
            double endDriftMm,
            double lengthDeltaMm,
            double toleranceMm)
        {
            Drifted = drifted;
            IsReversed = isReversed;
            MaxDriftMm = maxDriftMm;
            StartDriftMm = startDriftMm;
            EndDriftMm = endDriftMm;
            LengthDeltaMm = lengthDeltaMm;
            ToleranceMm = toleranceMm;
        }
    }

    /// <summary>
    /// Axis-aligned 3D bounding box (in millimeters) plus horizontal span along the wall's plane.
    /// </summary>
    internal readonly struct ProfileWallBboxMm
    {
        public double MinX { get; }
        public double MinY { get; }
        public double MinZ { get; }
        public double MaxX { get; }
        public double MaxY { get; }
        public double MaxZ { get; }
        public double HorizontalSpanMm { get; }

        public double SpanX => MaxX - MinX;
        public double SpanY => MaxY - MinY;
        public double SpanZ => MaxZ - MinZ;

        public ProfileWallBboxMm(
            double minX,
            double minY,
            double minZ,
            double maxX,
            double maxY,
            double maxZ,
            double horizontalSpanMm = 0.0)
        {
            MinX = minX;
            MinY = minY;
            MinZ = minZ;
            MaxX = maxX;
            MaxY = maxY;
            MaxZ = maxZ;
            HorizontalSpanMm = horizontalSpanMm;
        }
    }

    /// <summary>
    /// Detailed comparison between expected IR profile bounds and actual post-regenerate Revit bounds.
    /// </summary>
    internal sealed class ProfileWallBboxComparison
    {
        public bool HasDrift { get; }
        public double ToleranceMm { get; }
        public double MaxDeviationMm { get; }
        public double MinXDeltaMm { get; }
        public double MaxXDeltaMm { get; }
        public double MinYDeltaMm { get; }
        public double MaxYDeltaMm { get; }
        public double MinZDeltaMm { get; }
        public double MaxZDeltaMm { get; }
        public double SpanXDeltaMm { get; }
        public double SpanYDeltaMm { get; }
        public double SpanZDeltaMm { get; }
        public double? SketchLengthDeltaMm { get; }
        public ProfileWallBboxMm Expected { get; }
        public ProfileWallBboxMm Actual { get; }
        public List<string> Reasons { get; }

        public ProfileWallBboxComparison(
            bool hasDrift,
            double toleranceMm,
            double maxDeviationMm,
            double minXDeltaMm,
            double maxXDeltaMm,
            double minYDeltaMm,
            double maxYDeltaMm,
            double minZDeltaMm,
            double maxZDeltaMm,
            double spanXDeltaMm,
            double spanYDeltaMm,
            double spanZDeltaMm,
            double? sketchLengthDeltaMm,
            ProfileWallBboxMm expected,
            ProfileWallBboxMm actual,
            List<string> reasons)
        {
            HasDrift = hasDrift;
            ToleranceMm = toleranceMm;
            MaxDeviationMm = maxDeviationMm;
            MinXDeltaMm = minXDeltaMm;
            MaxXDeltaMm = maxXDeltaMm;
            MinYDeltaMm = minYDeltaMm;
            MaxYDeltaMm = maxYDeltaMm;
            MinZDeltaMm = minZDeltaMm;
            MaxZDeltaMm = maxZDeltaMm;
            SpanXDeltaMm = spanXDeltaMm;
            SpanYDeltaMm = spanYDeltaMm;
            SpanZDeltaMm = spanZDeltaMm;
            SketchLengthDeltaMm = sketchLengthDeltaMm;
            Expected = expected;
            Actual = actual;
            Reasons = reasons ?? new List<string>();
        }
    }

    /// <summary>
    /// Lateral normal drift and exact XY compensation vector for non-centerline profiled walls after
    /// <c>Wall.Create(doc, profile, ...)</c> + <c>Flip()</c> (ARC-253).
    /// </summary>
    internal readonly struct ProfileWallLateralCompensationResult
    {
        public bool NeedsTranslation { get; }
        public double LateralDriftMm { get; }
        public double DeltaXMm { get; }
        public double DeltaYMm { get; }
        public double NormalX { get; }
        public double NormalY { get; }
        public double ExpectedNormalMm { get; }
        public double ActualNormalMm { get; }

        public double DeltaXFt => DeltaXMm / ProfileWallHelper.MmPerFoot;
        public double DeltaYFt => DeltaYMm / ProfileWallHelper.MmPerFoot;

        public ProfileWallLateralCompensationResult(
            bool needsTranslation,
            double lateralDriftMm,
            double deltaXMm,
            double deltaYMm,
            double normalX,
            double normalY,
            double expectedNormalMm,
            double actualNormalMm)
        {
            NeedsTranslation = needsTranslation;
            LateralDriftMm = lateralDriftMm;
            DeltaXMm = deltaXMm;
            DeltaYMm = deltaYMm;
            NormalX = normalX;
            NormalY = normalY;
            ExpectedNormalMm = expectedNormalMm;
            ActualNormalMm = actualNormalMm;
        }
    }

    /// <summary>
    /// Pure-managed constraint, join-policy, centerline-drift, and bounding-box verification helpers
    /// for Revit profiled walls (<c>Wall.Create(doc, profile, ...)</c>). Kept free of RevitAPI types
    /// so all rules are thoroughly covered by headless xUnit tests.
    /// </summary>
    internal static class ProfileWallHelper
    {
        internal const double MmPerFoot = 304.8;
        internal const double DefaultLocationCurveDriftToleranceMm = 1.0;
        internal const double DefaultBboxToleranceMm = 5.0;

        /// <summary>
        /// Computes the Revit constraint targets for a profiled wall without double-shifting its world-Z profile curves.
        /// Profiled walls always clear <c>WALL_HEIGHT_TYPE</c> (unconnected) so a previous wall's top-level constraint
        /// can never compress or clip the profile sketch.
        /// </summary>
        internal static ProfileWallConstraintTargets ComputeProfileWallConstraintTargets(
            double profileMinZMm,
            double profileMaxZMm,
            double levelElevMm,
            double? explicitBaseOffsetMm = null,
            double? explicitHeightMm = null)
        {
            bool hasValidSpan =
                !double.IsNaN(profileMinZMm) && !double.IsInfinity(profileMinZMm) &&
                !double.IsNaN(profileMaxZMm) && !double.IsInfinity(profileMaxZMm) &&
                !double.IsNaN(levelElevMm) && !double.IsInfinity(levelElevMm) &&
                (profileMaxZMm - profileMinZMm) > 1e-3;

            if (hasValidSpan)
            {
                double baseOffsetMm = profileMinZMm - levelElevMm;
                double heightMm = profileMaxZMm - profileMinZMm;
                return new ProfileWallConstraintTargets(
                    clearTopConstraint: true,
                    baseOffsetMm: baseOffsetMm,
                    heightMm: heightMm,
                    derivedFromProfile: true);
            }

            double fallbackBaseOffsetMm = (explicitBaseOffsetMm.HasValue &&
                                           !double.IsNaN(explicitBaseOffsetMm.Value) &&
                                           !double.IsInfinity(explicitBaseOffsetMm.Value))
                ? explicitBaseOffsetMm.Value
                : 0.0;

            double fallbackHeightMm = (explicitHeightMm.HasValue &&
                                       !double.IsNaN(explicitHeightMm.Value) &&
                                       !double.IsInfinity(explicitHeightMm.Value) &&
                                       explicitHeightMm.Value > 1e-3)
                ? explicitHeightMm.Value
                : 3000.0;

            return new ProfileWallConstraintTargets(
                clearTopConstraint: true,
                baseOffsetMm: fallbackBaseOffsetMm,
                heightMm: fallbackHeightMm,
                derivedFromProfile: false);
        }

        /// <summary>
        /// Computes constraint targets directly from sampled 3D profile points (in mm) and base level elevation (in mm).
        /// </summary>
        internal static ProfileWallConstraintTargets ComputeProfileWallConstraintTargets(
            IList<Point3Mm> profilePointsMm,
            double levelElevMm,
            double? explicitBaseOffsetMm = null,
            double? explicitHeightMm = null)
        {
            if (profilePointsMm == null || profilePointsMm.Count == 0)
            {
                return ComputeProfileWallConstraintTargets(
                    double.NaN,
                    double.NaN,
                    levelElevMm,
                    explicitBaseOffsetMm,
                    explicitHeightMm);
            }

            double minZ = double.PositiveInfinity;
            double maxZ = double.NegativeInfinity;
            for (int i = 0; i < profilePointsMm.Count; i++)
            {
                double z = profilePointsMm[i].Z;
                if (double.IsNaN(z) || double.IsInfinity(z))
                    continue;
                if (z < minZ) minZ = z;
                if (z > maxZ) maxZ = z;
            }

            if (double.IsInfinity(minZ) || double.IsInfinity(maxZ))
            {
                return ComputeProfileWallConstraintTargets(
                    double.NaN,
                    double.NaN,
                    levelElevMm,
                    explicitBaseOffsetMm,
                    explicitHeightMm);
            }

            return ComputeProfileWallConstraintTargets(
                minZ,
                maxZ,
                levelElevMm,
                explicitBaseOffsetMm,
                explicitHeightMm);
        }

        /// <summary>
        /// Resolves wall end-join flags for profiled walls:
        /// 1. Explicit <c>join_ends</c> in IR sets both ends (create and update).
        /// 2. Explicit <c>extensions.bimcraft_join: false</c> (or top-level <c>bimcraft_join: false</c>) disallows both ends
        ///    on both create and update.
        /// 3. When omitted on update, preserves the existing wall's join flags (idempotent).
        /// 4. When omitted on creation, defaults to (false, false) so Revit auto-join does not elongate the profile sketch.
        /// </summary>
        internal static (bool Join0, bool Join1) ResolveProfileWallJoinEnds(
            Dictionary<string, object> el,
            bool? existingJoin0,
            bool? existingJoin1)
        {
            if (el != null && el.TryGetValue("join_ends", out var raw) && raw != null)
            {
                bool allow = JsonCodec.GetBool(el, "join_ends", false);
                return (allow, allow);
            }

            if (HasExplicitBimcraftJoinFalse(el))
                return (false, false);

            if (existingJoin0.HasValue && existingJoin1.HasValue)
                return (existingJoin0.Value, existingJoin1.Value);

            return (false, false);
        }

        private static bool HasExplicitBimcraftJoinFalse(Dictionary<string, object> el)
        {
            if (el == null)
                return false;

            var ext = JsonCodec.FindObject(el, "extensions");
            if (ext != null && ext.TryGetValue("bimcraft_join", out var extVal) && extVal != null)
            {
                if (!JsonCodec.GetBool(ext, "bimcraft_join", true))
                    return true;
            }

            if (el.TryGetValue("bimcraft_join", out var topVal) && topVal != null)
            {
                if (!JsonCodec.GetBool(el, "bimcraft_join", true))
                    return true;
            }

            return false;
        }

        /// <summary>
        /// Detects horizontal endpoint drift (such as 90-125 mm join elongation) between an expected IR centerline
        /// and a wall's actual <c>LocationCurve</c>, matching endpoints regardless of curve direction reversal.
        /// </summary>
        internal static LocationCurveDriftResult DoesLocationCurveDrift(
            (double X, double Y) expectedStartMm,
            (double X, double Y) expectedEndMm,
            (double X, double Y) actualStartMm,
            (double X, double Y) actualEndMm,
            double toleranceMm = DefaultLocationCurveDriftToleranceMm)
        {
            double directD0 = Dist2d(expectedStartMm, actualStartMm);
            double directD1 = Dist2d(expectedEndMm, actualEndMm);
            double directMax = Math.Max(directD0, directD1);

            double revD0 = Dist2d(expectedStartMm, actualEndMm);
            double revD1 = Dist2d(expectedEndMm, actualStartMm);
            double revMax = Math.Max(revD0, revD1);

            bool isReversed = revMax < directMax;
            double startDrift = isReversed ? revD0 : directD0;
            double endDrift = isReversed ? revD1 : directD1;
            double maxDrift = isReversed ? revMax : directMax;

            double expLen = Dist2d(expectedStartMm, expectedEndMm);
            double actLen = Dist2d(actualStartMm, actualEndMm);
            double lengthDelta = actLen - expLen;

            return new LocationCurveDriftResult(
                drifted: maxDrift > toleranceMm,
                isReversed: isReversed,
                maxDriftMm: maxDrift,
                startDriftMm: startDrift,
                endDriftMm: endDrift,
                lengthDeltaMm: lengthDelta,
                toleranceMm: toleranceMm);
        }

        /// <summary>
        /// Resolves the unit horizontal axis direction along a vertical planar wall profile.
        /// </summary>
        internal static (double Ux, double Uy) ResolveProfileAxisDirectionXy(
            IList<Point3Mm> profilePointsMm,
            (double X, double Y)? axisStartMm = null,
            (double X, double Y)? axisEndMm = null)
        {
            if (axisStartMm.HasValue && axisEndMm.HasValue)
            {
                double dx = axisEndMm.Value.X - axisStartMm.Value.X;
                double dy = axisEndMm.Value.Y - axisStartMm.Value.Y;
                double len = Math.Sqrt(dx * dx + dy * dy);
                if (len > 1e-6)
                    return (dx / len, dy / len);
            }

            if (profilePointsMm != null && profilePointsMm.Count >= 2)
            {
                var p0 = profilePointsMm[0];
                double bestDistSq = 0.0;
                double bestDx = 0.0;
                double bestDy = 0.0;
                for (int i = 1; i < profilePointsMm.Count; i++)
                {
                    double dx = profilePointsMm[i].X - p0.X;
                    double dy = profilePointsMm[i].Y - p0.Y;
                    double dSq = dx * dx + dy * dy;
                    if (dSq > bestDistSq)
                    {
                        bestDistSq = dSq;
                        bestDx = dx;
                        bestDy = dy;
                    }
                }

                if (bestDistSq > 1e-12)
                {
                    double len = Math.Sqrt(bestDistSq);
                    return (bestDx / len, bestDy / len);
                }
            }

            return (1.0, 0.0);
        }

        /// <summary>
        /// Derives the expected 2D horizontal centerline endpoints (in mm) of a planar profiled wall.
        /// Prefers explicit <paramref name="axisStartMm"/>/<paramref name="axisEndMm"/> when provided,
        /// and falls back to the min/max projection of <paramref name="profilePointsMm"/> along
        /// <see cref="ResolveProfileAxisDirectionXy"/> so profile-only walls without an IR <c>curve</c>
        /// still detect and restore join elongation drift.
        /// </summary>
        internal static bool TryDeriveProfileCenterlineXyMm(
            IList<Point3Mm> profilePointsMm,
            out (double X, double Y) startMm,
            out (double X, double Y) endMm,
            (double X, double Y)? axisStartMm = null,
            (double X, double Y)? axisEndMm = null)
        {
            startMm = (0.0, 0.0);
            endMm = (0.0, 0.0);

            if (axisStartMm.HasValue && axisEndMm.HasValue &&
                Dist2d(axisStartMm.Value, axisEndMm.Value) > 1e-3)
            {
                startMm = axisStartMm.Value;
                endMm = axisEndMm.Value;
                return true;
            }

            if (profilePointsMm == null || profilePointsMm.Count < 2)
                return false;

            var (ux, uy) = ResolveProfileAxisDirectionXy(profilePointsMm);
            double nx = -uy;
            double ny = ux;

            double minProj = double.PositiveInfinity;
            double maxProj = double.NegativeInfinity;
            double perpSum = 0.0;
            int validCount = 0;

            for (int i = 0; i < profilePointsMm.Count; i++)
            {
                var p = profilePointsMm[i];
                if (double.IsNaN(p.X) || double.IsInfinity(p.X) ||
                    double.IsNaN(p.Y) || double.IsInfinity(p.Y))
                    continue;

                double proj = p.X * ux + p.Y * uy;
                if (proj < minProj) minProj = proj;
                if (proj > maxProj) maxProj = proj;
                perpSum += p.X * nx + p.Y * ny;
                validCount++;
            }

            if (validCount < 2 || double.IsInfinity(minProj) || double.IsInfinity(maxProj) || (maxProj - minProj) <= 1e-3)
                return false;

            double avgPerp = perpSum / validCount;
            startMm = (minProj * ux + avgPerp * nx, minProj * uy + avgPerp * ny);
            endMm = (maxProj * ux + avgPerp * nx, maxProj * uy + avgPerp * ny);
            return true;
        }

        /// <summary>
        /// Extracts 3D sample points (in mm) from an IR <c>profile</c> curve list (<c>line</c>, <c>arc</c>, <c>nurbs</c>).
        /// </summary>
        internal static List<Point3Mm> ExtractProfilePointsMm(IList<object> rawProfile, double unitToMmFactor = 1.0)
        {
            var pts = new List<Point3Mm>();
            if (rawProfile == null)
                return pts;

            foreach (var item in rawProfile)
            {
                if (!(item is Dictionary<string, object> curve))
                    continue;

                TryAppendPoint3(curve, "start", unitToMmFactor, pts);
                TryAppendPoint3(curve, "mid", unitToMmFactor, pts);
                TryAppendPoint3(curve, "end", unitToMmFactor, pts);

                if (curve.TryGetValue("control_points", out var cpObj) && cpObj is IList<object> cpList)
                {
                    foreach (var cp in cpList)
                        TryAppendPointList(cp as IList<object>, unitToMmFactor, pts);
                }
            }

            return pts;
        }

        /// <summary>
        /// Computes the expected world-axis-aligned 3D bounding box (in mm) of a profiled wall from its 3D profile
        /// points expanded by half the wall thickness along the horizontal wall normal.
        /// </summary>
        internal static ProfileWallBboxMm ComputeExpectedProfileBboxMm(
            IList<Point3Mm> profilePointsMm,
            double wallThicknessMm,
            (double X, double Y)? axisStartMm = null,
            (double X, double Y)? axisEndMm = null)
        {
            if (profilePointsMm == null || profilePointsMm.Count == 0)
                return new ProfileWallBboxMm(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);

            var (ux, uy) = ResolveProfileAxisDirectionXy(profilePointsMm, axisStartMm, axisEndMm);
            double nx = -uy;
            double ny = ux;
            double halfT = Math.Max(0.0, wallThicknessMm) * 0.5;

            double minX = double.PositiveInfinity;
            double minY = double.PositiveInfinity;
            double minZ = double.PositiveInfinity;
            double maxX = double.NegativeInfinity;
            double maxY = double.NegativeInfinity;
            double maxZ = double.NegativeInfinity;
            double minProj = double.PositiveInfinity;
            double maxProj = double.NegativeInfinity;

            for (int i = 0; i < profilePointsMm.Count; i++)
            {
                var p = profilePointsMm[i];
                if (p.X < minX) minX = p.X;
                if (p.Y < minY) minY = p.Y;
                if (p.Z < minZ) minZ = p.Z;
                if (p.X > maxX) maxX = p.X;
                if (p.Y > maxY) maxY = p.Y;
                if (p.Z > maxZ) maxZ = p.Z;

                double proj = p.X * ux + p.Y * uy;
                if (proj < minProj) minProj = proj;
                if (proj > maxProj) maxProj = proj;
            }

            double padX = halfT * Math.Abs(nx);
            double padY = halfT * Math.Abs(ny);
            double horizontalSpan = maxProj >= minProj ? (maxProj - minProj) : 0.0;

            return new ProfileWallBboxMm(
                minX: minX - padX,
                minY: minY - padY,
                minZ: minZ,
                maxX: maxX + padX,
                maxY: maxY + padY,
                maxZ: maxZ,
                horizontalSpanMm: horizontalSpan);
        }

        /// <summary>
        /// Compares actual post-regenerate bounding box (and optional sketch/curve horizontal span) against
        /// the expected IR profile bounds using <paramref name="toleranceMm"/> (default 5 mm).
        /// When <paramref name="checkZAndSketchLengthOnly"/> is true (e.g. profiled curtain walls whose
        /// <c>Wall.Width == 0</c> while mullions extend along the wall normal), only vertical bounds and
        /// sketch/curve length are enforced so mullion depth never causes false-positive drift warnings.
        /// </summary>
        internal static ProfileWallBboxComparison CompareProfileWallBbox(
            ProfileWallBboxMm expected,
            ProfileWallBboxMm actual,
            double toleranceMm = DefaultBboxToleranceMm,
            double? actualSketchLengthMm = null,
            bool checkZAndSketchLengthOnly = false)
        {
            double minXDelta = actual.MinX - expected.MinX;
            double maxXDelta = actual.MaxX - expected.MaxX;
            double minYDelta = actual.MinY - expected.MinY;
            double maxYDelta = actual.MaxY - expected.MaxY;
            double minZDelta = actual.MinZ - expected.MinZ;
            double maxZDelta = actual.MaxZ - expected.MaxZ;
            double spanXDelta = actual.SpanX - expected.SpanX;
            double spanYDelta = actual.SpanY - expected.SpanY;
            double spanZDelta = actual.SpanZ - expected.SpanZ;

            double? sketchLengthDelta = null;
            if (actualSketchLengthMm.HasValue &&
                !double.IsNaN(actualSketchLengthMm.Value) &&
                !double.IsInfinity(actualSketchLengthMm.Value) &&
                expected.HorizontalSpanMm > 1e-3)
            {
                sketchLengthDelta = actualSketchLengthMm.Value - expected.HorizontalSpanMm;
            }

            double maxDev = 0.0;
            maxDev = Math.Max(maxDev, Math.Abs(minZDelta));
            maxDev = Math.Max(maxDev, Math.Abs(maxZDelta));
            maxDev = Math.Max(maxDev, Math.Abs(spanZDelta));
            if (!checkZAndSketchLengthOnly)
            {
                maxDev = Math.Max(maxDev, Math.Abs(minXDelta));
                maxDev = Math.Max(maxDev, Math.Abs(maxXDelta));
                maxDev = Math.Max(maxDev, Math.Abs(minYDelta));
                maxDev = Math.Max(maxDev, Math.Abs(maxYDelta));
                maxDev = Math.Max(maxDev, Math.Abs(spanXDelta));
                maxDev = Math.Max(maxDev, Math.Abs(spanYDelta));
            }
            if (sketchLengthDelta.HasValue)
                maxDev = Math.Max(maxDev, Math.Abs(sketchLengthDelta.Value));

            var reasons = new List<string>();
            if (Math.Abs(minZDelta) > toleranceMm)
                reasons.Add(FormatDeltaReason("min_z", minZDelta));
            if (Math.Abs(maxZDelta) > toleranceMm)
                reasons.Add(FormatDeltaReason("max_z", maxZDelta));
            if (Math.Abs(spanZDelta) > toleranceMm)
                reasons.Add(FormatDeltaReason("span_z", spanZDelta));
            if (!checkZAndSketchLengthOnly)
            {
                if (Math.Abs(minXDelta) > toleranceMm)
                    reasons.Add(FormatDeltaReason("min_x", minXDelta));
                if (Math.Abs(maxXDelta) > toleranceMm)
                    reasons.Add(FormatDeltaReason("max_x", maxXDelta));
                if (Math.Abs(spanXDelta) > toleranceMm)
                    reasons.Add(FormatDeltaReason("span_x", spanXDelta));
                if (Math.Abs(minYDelta) > toleranceMm)
                    reasons.Add(FormatDeltaReason("min_y", minYDelta));
                if (Math.Abs(maxYDelta) > toleranceMm)
                    reasons.Add(FormatDeltaReason("max_y", maxYDelta));
                if (Math.Abs(spanYDelta) > toleranceMm)
                    reasons.Add(FormatDeltaReason("span_y", spanYDelta));
            }
            if (sketchLengthDelta.HasValue && Math.Abs(sketchLengthDelta.Value) > toleranceMm)
                reasons.Add(FormatDeltaReason("sketch_length", sketchLengthDelta.Value));

            return new ProfileWallBboxComparison(
                hasDrift: maxDev > toleranceMm,
                toleranceMm: toleranceMm,
                maxDeviationMm: maxDev,
                minXDeltaMm: minXDelta,
                maxXDeltaMm: maxXDelta,
                minYDeltaMm: minYDelta,
                maxYDeltaMm: maxYDelta,
                minZDeltaMm: minZDelta,
                maxZDeltaMm: maxZDelta,
                spanXDeltaMm: spanXDelta,
                spanYDeltaMm: spanYDelta,
                spanZDeltaMm: spanZDelta,
                sketchLengthDeltaMm: sketchLengthDelta,
                expected: expected,
                actual: actual,
                reasons: reasons);
        }

        /// <summary>
        /// Builds the structured <c>profile_wall_verify</c> warning payload when <see cref="ProfileWallBboxComparison.HasDrift"/>
        /// is true, or returns null when the wall matches within tolerance.
        /// </summary>
        internal static Dictionary<string, object> BuildProfileWallVerifyWarning(
            string syncKey,
            long? elementId,
            ProfileWallBboxComparison cmp)
        {
            if (cmp == null || !cmp.HasDrift)
                return null;

            string key = syncKey ?? string.Empty;
            string idSuffix = elementId.HasValue ? $" (id={elementId.Value})" : string.Empty;
            string reasonsText = cmp.Reasons.Count > 0 ? string.Join(", ", cmp.Reasons) : "bbox deviation";
            string msg = string.Format(
                CultureInfo.InvariantCulture,
                "Profiled wall '{0}'{1} deviated up to {2:F1}mm from expected IR profile bounds ({3}); expected Z=[{4:F1}..{5:F1}]mm, actual Z=[{6:F1}..{7:F1}]mm.",
                key,
                idSuffix,
                cmp.MaxDeviationMm,
                reasonsText,
                cmp.Expected.MinZ,
                cmp.Expected.MaxZ,
                cmp.Actual.MinZ,
                cmp.Actual.MaxZ);

            var warning = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "profile_wall_verify",
                ["severity"] = "warning",
                ["code"] = "PROFILE_WALL_BBOX_DRIFT",
                ["sync_key"] = key,
                ["max_deviation_mm"] = Math.Round(cmp.MaxDeviationMm, 2),
                ["tolerance_mm"] = Math.Round(cmp.ToleranceMm, 2),
                ["expected_min_mm"] = new List<object>
                {
                    Math.Round(cmp.Expected.MinX, 2),
                    Math.Round(cmp.Expected.MinY, 2),
                    Math.Round(cmp.Expected.MinZ, 2)
                },
                ["expected_max_mm"] = new List<object>
                {
                    Math.Round(cmp.Expected.MaxX, 2),
                    Math.Round(cmp.Expected.MaxY, 2),
                    Math.Round(cmp.Expected.MaxZ, 2)
                },
                ["actual_min_mm"] = new List<object>
                {
                    Math.Round(cmp.Actual.MinX, 2),
                    Math.Round(cmp.Actual.MinY, 2),
                    Math.Round(cmp.Actual.MinZ, 2)
                },
                ["actual_max_mm"] = new List<object>
                {
                    Math.Round(cmp.Actual.MaxX, 2),
                    Math.Round(cmp.Actual.MaxY, 2),
                    Math.Round(cmp.Actual.MaxZ, 2)
                },
                ["delta_min_z_mm"] = Math.Round(cmp.MinZDeltaMm, 2),
                ["delta_max_z_mm"] = Math.Round(cmp.MaxZDeltaMm, 2),
                ["delta_span_x_mm"] = Math.Round(cmp.SpanXDeltaMm, 2),
                ["delta_span_y_mm"] = Math.Round(cmp.SpanYDeltaMm, 2),
                ["delta_span_z_mm"] = Math.Round(cmp.SpanZDeltaMm, 2),
                ["reasons"] = new List<string>(cmp.Reasons),
                ["message"] = msg
            };

            if (cmp.SketchLengthDeltaMm.HasValue)
                warning["sketch_length_delta_mm"] = Math.Round(cmp.SketchLengthDeltaMm.Value, 2);

            return warning;
        }

        /// <summary>
        /// Extracts raw IR inner opening curve loops (<c>profile_openings</c>) from a wall element (ARC-247).
        /// </summary>
        internal static List<IList<object>> ExtractProfileOpeningLoopsRaw(Dictionary<string, object> el)
        {
            var loops = new List<IList<object>>();
            if (el == null || !el.TryGetValue("profile_openings", out var raw) || !(raw is IList<object> arr))
                return loops;

            for (int i = 0; i < arr.Count; i++)
            {
                if (arr[i] is IList<object> loop && loop.Count > 0)
                    loops.Add(loop);
            }
            return loops;
        }

        /// <summary>
        /// Computes the signed perpendicular distance (mm) from the wall centerline to the given location line
        /// along the wall's exterior normal (+thickness/2 for finish_face_exterior, -thickness/2 for finish_face_interior, 0 for wall_centerline).
        /// </summary>
        internal static double ComputeLocationLineOffsetFromCenterlineMm(
            string locationLine,
            double wallThicknessMm,
            double? coreCenterOffsetFromWallCenterMm = null,
            double? coreThicknessMm = null)
        {
            if (string.IsNullOrWhiteSpace(locationLine) ||
                double.IsNaN(wallThicknessMm) || double.IsInfinity(wallThicknessMm) || wallThicknessMm <= 0.0)
            {
                return 0.0;
            }

            double coreCenter = coreCenterOffsetFromWallCenterMm ?? 0.0;
            double coreThick = (coreThicknessMm.HasValue && coreThicknessMm.Value > 0.0)
                ? coreThicknessMm.Value
                : wallThicknessMm;

            switch (locationLine.Trim().ToLowerInvariant())
            {
                case "wall_centerline":
                    return 0.0;
                case "finish_face_exterior":
                    return wallThicknessMm * 0.5;
                case "finish_face_interior":
                    return -wallThicknessMm * 0.5;
                case "core_centerline":
                    return coreCenter;
                case "core_face_exterior":
                    return coreCenter + coreThick * 0.5;
                case "core_face_interior":
                    return coreCenter - coreThick * 0.5;
                default:
                    return 0.0;
            }
        }

        /// <summary>
        /// Computes the lateral shift (mm) that Revit's <c>Wall.Flip()</c> would impose when flipping a wall
        /// whose <c>WALL_KEY_REF_PARAM</c> is set to <paramref name="locationLine"/> (ARC-253).
        /// Flipping across a face offset <c>d</c> from the wall centerline shifts the wall body by <c>2 * d</c>
        /// (e.g., +/- 200 mm for a 200 mm finish-face wall).
        /// </summary>
        internal static double ComputeFlipLateralShiftMm(
            string locationLine,
            double wallThicknessMm,
            bool currentFlipped,
            bool targetFlipped,
            double? coreCenterOffsetFromWallCenterMm = null,
            double? coreThicknessMm = null)
        {
            if (currentFlipped == targetFlipped)
                return 0.0;

            double offset = ComputeLocationLineOffsetFromCenterlineMm(
                locationLine,
                wallThicknessMm,
                coreCenterOffsetFromWallCenterMm,
                coreThicknessMm);

            double dirSign = currentFlipped ? -1.0 : 1.0;
            return 2.0 * offset * dirSign;
        }

        /// <summary>
        /// Measures the post-create / post-flip lateral normal drift of a profiled wall's physical bounding box
        /// relative to its expected IR profile plane and returns the exact XY translation vector needed to restore
        /// the physical body to within <paramref name="toleranceMm"/> (ARC-253).
        /// Because the XY footprint of any constant-thickness planar vertical wall is point-symmetric about its
        /// horizontal centerline regardless of Z-profile asymmetry or plan rotation, the AABB center's projection
        /// onto the wall normal equals the exact physical centerline along the normal.
        /// </summary>
        internal static ProfileWallLateralCompensationResult ComputeProfileWallLateralCompensationMm(
            IList<Point3Mm> profilePointsMm,
            ProfileWallBboxMm actualBboxMm,
            (double X, double Y)? axisStartMm = null,
            (double X, double Y)? axisEndMm = null,
            double toleranceMm = 0.5)
        {
            if (profilePointsMm == null || profilePointsMm.Count < 2)
            {
                return new ProfileWallLateralCompensationResult(
                    needsTranslation: false,
                    lateralDriftMm: 0.0,
                    deltaXMm: 0.0,
                    deltaYMm: 0.0,
                    normalX: 0.0,
                    normalY: 1.0,
                    expectedNormalMm: 0.0,
                    actualNormalMm: 0.0);
            }

            var (ux, uy) = ResolveProfileAxisDirectionXy(profilePointsMm, axisStartMm, axisEndMm);
            double nx = -uy;
            double ny = ux;

            double expNormalSum = 0.0;
            int validCount = 0;
            for (int i = 0; i < profilePointsMm.Count; i++)
            {
                var p = profilePointsMm[i];
                if (double.IsNaN(p.X) || double.IsInfinity(p.X) ||
                    double.IsNaN(p.Y) || double.IsInfinity(p.Y))
                    continue;
                expNormalSum += p.X * nx + p.Y * ny;
                validCount++;
            }

            if (validCount == 0)
            {
                return new ProfileWallLateralCompensationResult(
                    needsTranslation: false,
                    lateralDriftMm: 0.0,
                    deltaXMm: 0.0,
                    deltaYMm: 0.0,
                    normalX: nx,
                    normalY: ny,
                    expectedNormalMm: 0.0,
                    actualNormalMm: 0.0);
            }

            double expectedNormalMm = expNormalSum / validCount;
            double actualCenterX = (actualBboxMm.MinX + actualBboxMm.MaxX) * 0.5;
            double actualCenterY = (actualBboxMm.MinY + actualBboxMm.MaxY) * 0.5;
            double actualNormalMm = actualCenterX * nx + actualCenterY * ny;

            double driftMm = actualNormalMm - expectedNormalMm;
            bool needsMove = !double.IsNaN(driftMm) && !double.IsInfinity(driftMm) && Math.Abs(driftMm) > toleranceMm;
            double deltaXMm = needsMove ? -driftMm * nx : 0.0;
            double deltaYMm = needsMove ? -driftMm * ny : 0.0;

            return new ProfileWallLateralCompensationResult(
                needsTranslation: needsMove,
                lateralDriftMm: driftMm,
                deltaXMm: deltaXMm,
                deltaYMm: deltaYMm,
                normalX: nx,
                normalY: ny,
                expectedNormalMm: expectedNormalMm,
                actualNormalMm: actualNormalMm);
        }

        private static string FormatDeltaReason(string label, double deltaMm)
        {
            string sign = deltaMm >= 0.0 ? "+" : string.Empty;
            return string.Format(CultureInfo.InvariantCulture, "{0} {1}{2:F1}mm", label, sign, deltaMm);
        }

        private static double Dist2d((double X, double Y) a, (double X, double Y) b)
        {
            double dx = b.X - a.X;
            double dy = b.Y - a.Y;
            return Math.Sqrt(dx * dx + dy * dy);
        }

        private static void TryAppendPoint3(
            Dictionary<string, object> dict,
            string key,
            double unitToMmFactor,
            List<Point3Mm> output)
        {
            if (dict != null && dict.TryGetValue(key, out var raw) && raw is IList<object> list)
                TryAppendPointList(list, unitToMmFactor, output);
        }

        private static void TryAppendPointList(IList<object> list, double unitToMmFactor, List<Point3Mm> output)
        {
            if (list == null || list.Count < 3)
                return;

            if (TryToDouble(list[0], out double x) &&
                TryToDouble(list[1], out double y) &&
                TryToDouble(list[2], out double z))
            {
                output.Add(new Point3Mm(x * unitToMmFactor, y * unitToMmFactor, z * unitToMmFactor));
            }
        }

        internal static bool TryToDouble(object raw, out double value)
        {
            value = 0.0;
            if (raw == null) return false;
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
            if (double.TryParse(raw.ToString(), NumberStyles.Float, CultureInfo.InvariantCulture, out double parsed)
                && !double.IsNaN(parsed) && !double.IsInfinity(parsed))
            {
                value = parsed;
                return true;
            }
            return false;
        }

        /// <summary>
        /// Decides whether post-flip lateral compensation should run on a profiled wall.
        /// Skips curtain walls, walls without profile points, and walls whose flip state and
        /// location line did not change (avoiding unnecessary document regeneration).
        /// </summary>
        internal static bool ShouldRunProfileWallLateralCompensation(
            bool isCurtainWall,
            bool hasProfilePoints,
            bool flippedChanged,
            bool locationLineChanged)
        {
            if (isCurtainWall || !hasProfilePoints)
                return false;
            return flippedChanged || locationLineChanged;
        }

        /// <summary>
        /// Decides whether <c>Document.Regenerate()</c> is needed before reading a profiled wall's
        /// bounding box for lateral compensation, avoiding a redundant second regenerate right after
        /// <c>wall.Flip()</c> when <c>WALL_KEY_REF_PARAM</c> did not change.
        /// </summary>
        internal static bool NeedsRegenerateBeforeLateralCompensation(
            bool flippedChanged,
            bool locationLineChanged,
            bool alreadyRegeneratedAfterFlip)
        {
            if (locationLineChanged)
                return true;
            return flippedChanged && !alreadyRegeneratedAfterFlip;
        }
    }
}
