using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Wall builders: standard curve walls, profile walls, join-end controls, and geometry verification.
    /// </summary>
    internal static partial class BimBuilder
    {
        private static BimApplyItemResult UpsertWall(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var baseLevel = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var topLevelName = JsonCodec.GetString(el, "top_level");
            Level topLevel = !string.IsNullOrEmpty(topLevelName) ? ResolveLevel(b, topLevelName, syncKey) : null;

            bool hasCurtainLines = HasCurtainSpec(el);

            var wallType = ResolveWallType(b, JsonCodec.GetString(el, "type_name"), syncKey, preferCurtain: hasCurtainLines);
            bool structural = JsonCodec.GetBool(el, "structural", false);
            bool flipped = JsonCodec.GetBool(el, "flipped", false);
            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            double topOffsetFt = b.Ctx.ToFeet(GetDouble(el, "top_offset", 0.0));

            // Wall (Profile) path — RiR Add Wall (Profile): Wall.Create(doc, IList<Curve> profile, ...)
            // Supports outer profile + optional inner opening loops (profile_openings, ARC-247).
            // Attempts in-place SketchEditScope update on existing walls first so hosted doors/windows & tags survive.
            if (el.TryGetValue("profile", out var profObj) && profObj is IList<object> rawProfile && rawProfile.Count > 0)
            {
                var profileLoop = GeometryConverter.ToRevitCurveLoop(rawProfile, b.Ctx, b.ShortCurveTol);
                var profileCurves = profileLoop.ToList();
                var openingLoopsRaw = ProfileWallHelper.ExtractProfileOpeningLoopsRaw(el);
                var profileLoops = new List<CurveLoop>(1 + openingLoopsRaw.Count) { profileLoop };
                var allProfileCurves = new List<Curve>(profileCurves);
                foreach (var opRaw in openingLoopsRaw)
                {
                    var opLoop = GeometryConverter.ToRevitCurveLoop(opRaw, b.Ctx, b.ShortCurveTol);
                    profileLoops.Add(opLoop);
                    foreach (Curve c in opLoop)
                        allProfileCurves.Add(c);
                }

                var baseLevelId = baseLevel.Id;
                var wallTypeId = wallType.Id;
                var locLineProf = JsonCodec.GetString(el, "location_line");
                var profilePointsFt = SampleCurveLoopPointsFt(profileCurves);
                var irCenterlineLine = TryResolveProfileWallCenterline(el, profilePointsFt, b.Ctx, b.ShortCurveTol);
                var constraintTargets = ComputeProfileWallConstraintTargetsForRevit(
                    profilePointsFt,
                    baseLevel.ProjectElevation,
                    el,
                    b.Ctx);

                bool recreated = false;
                if (existing?.Element is Wall oldProfileWall && oldProfileWall.IsValidObject)
                {
                    var oldWallId = oldProfileWall.Id;
                    ElementId wallSketchId = oldProfileWall.SketchId;
                    if (b.TxContext != null && (wallSketchId == null || wallSketchId == ElementId.InvalidElementId) && oldProfileWall.CanHaveProfileSketch())
                    {
                        try
                        {
                            var createdSketch = oldProfileWall.CreateProfileSketch();
                            if (createdSketch != null)
                                wallSketchId = createdSketch.Id;
                        }
                        catch { }
                    }

                    if (b.TxContext != null && wallSketchId != null && wallSketchId != ElementId.InvalidElementId)
                    {
                        // Resolve target join flags from the pre-edit wall and disallow requested ends BEFORE
                        // SketchEditScope commits, so Revit cannot auto-join/elongate the wall during sketch edit.
                        bool curJoin0 = WallUtils.IsWallJoinAllowedAtEnd(oldProfileWall, 0);
                        bool curJoin1 = WallUtils.IsWallJoinAllowedAtEnd(oldProfileWall, 1);
                        var (targetJoin0, targetJoin1) = ProfileWallHelper.ResolveProfileWallJoinEnds(el, curJoin0, curJoin1);
                        if (!targetJoin0) WallUtils.DisallowWallJoinAtEnd(oldProfileWall, 0);
                        if (!targetJoin1) WallUtils.DisallowWallJoinAtEnd(oldProfileWall, 1);

                        // Normalize constraints before editing the profile sketch so a stale top constraint
                        // cannot clip or reject the updated profile geometry inside SketchEditScope.
                        ApplyProfileWallConstraints(b, oldProfileWall, baseLevelId, constraintTargets);

                        bool sketchOk = b.TxContext.RunOutsideTransaction(() =>
                            TryUpdateSketchInPlace(b.Doc, wallSketchId, profileLoops, syncKey, b.Warnings));

                        if (sketchOk)
                        {
                            var updatedWall = b.Doc.GetElement(oldWallId) as Wall;
                            if (updatedWall != null && updatedWall.IsValidObject)
                            {
                                if (updatedWall.GetTypeId() != wallTypeId)
                                    updatedWall.ChangeTypeId(wallTypeId);
                                ApplyProfileWallJoinEndsAndRestoreCenterline(
                                    b, updatedWall, targetJoin0, targetJoin1, irCenterlineLine, syncKey);
                                ApplyProfileWallConstraints(b, updatedWall, baseLevelId, constraintTargets);
                                var structParamProf = updatedWall.get_Parameter(BuiltInParameter.WALL_STRUCTURAL_SIGNIFICANT);
                                if (structParamProf != null && !structParamProf.IsReadOnly)
                                    structParamProf.Set(structural ? 1 : 0);
                                ApplyProfileWallFlipAndLocationLine(
                                    b, updatedWall, flipped, locLineProf, profilePointsFt, irCenterlineLine);
                                if (hasCurtainLines)
                                    SyncCurtainWall(b, updatedWall, el, syncKey);
                                RoomBoundingHelper.TryApplyToElement(updatedWall, el);
                                VerifyProfileWallBboxAndWarn(b, updatedWall, profilePointsFt, irCenterlineLine, syncKey);
                                SyncWallSweeps(b, updatedWall, el, syncKey);
                                return new BimApplyItemResult { Element = updatedWall, Action = "updated_in_place" };
                            }
                        }
                    }

                    if (b.Doc.GetElement(oldWallId) != null)
                    {
                        WarnIfHostedAnnotationsWillBeLost(b, oldWallId, syncKey);
                        b.Doc.Delete(oldWallId);
                    }
                    recreated = true;
                }

                var (createJoin0, createJoin1) = ProfileWallHelper.ResolveProfileWallJoinEnds(el, null, null);
                var profileWall = Wall.Create(b.Doc, allProfileCurves, wallTypeId, baseLevelId, structural);
                ApplyProfileWallJoinEndsAndRestoreCenterline(
                    b, profileWall, createJoin0, createJoin1, irCenterlineLine, syncKey);
                ApplyProfileWallConstraints(b, profileWall, baseLevelId, constraintTargets);
                ApplyProfileWallFlipAndLocationLine(
                    b, profileWall, flipped, locLineProf, profilePointsFt, irCenterlineLine);

                if (hasCurtainLines)
                    SyncCurtainWall(b, profileWall, el, syncKey);

                RoomBoundingHelper.TryApplyToElement(profileWall, el);
                VerifyProfileWallBboxAndWarn(b, profileWall, profilePointsFt, irCenterlineLine, syncKey);
                SyncWallSweeps(b, profileWall, el, syncKey);

                return new BimApplyItemResult { Element = profileWall, Action = recreated ? "recreated" : "created" };
            }

            var curve = GeometryConverter.ToRevitCurve(JsonCodec.GetObject(el, "curve"), b.Ctx, b.ShortCurveTol);

            double heightFt;
            if (el.TryGetValue("height", out var hObj) && hObj != null)
                heightFt = b.Ctx.ToFeet(Convert.ToDouble(hObj));
            else if (topLevel != null)
                heightFt = Math.Max(topLevel.ProjectElevation - baseLevel.ProjectElevation, b.Ctx.ToFeet(300.0));
            else
                heightFt = b.Ctx.ToFeet(3000.0);

            Wall wall;
            string action;

            if (existing?.Element is Wall existingWall)
            {
                wall = existingWall;
                if (wall.GetTypeId() != wallType.Id)
                    wall.ChangeTypeId(wallType.Id);

                if (wall.Location is LocationCurve lc)
                {
                    bool curJoin0 = WallUtils.IsWallJoinAllowedAtEnd(wall, 0);
                    bool curJoin1 = WallUtils.IsWallJoinAllowedAtEnd(wall, 1);
                    var (targetJoin0, targetJoin1) = ResolveWallJoinEnds(el, curJoin0, curJoin1);
                    WallUtils.DisallowWallJoinAtEnd(wall, 0);
                    WallUtils.DisallowWallJoinAtEnd(wall, 1);
                    lc.Curve = curve;
                    b.Doc.Regenerate();
                    if (targetJoin0) WallUtils.AllowWallJoinAtEnd(wall, 0);
                    if (targetJoin1) WallUtils.AllowWallJoinAtEnd(wall, 1);
                }

                var structParam = wall.get_Parameter(BuiltInParameter.WALL_STRUCTURAL_SIGNIFICANT);
                if (structParam != null && !structParam.IsReadOnly)
                    structParam.Set(structural ? 1 : 0);

                if (wall.Flipped != flipped)
                {
                    try { wall.Flip(); } catch { }
                }

                action = "updated_in_place";
            }
            else
            {
                bool recreated = false;
                if (existing?.Element is Wall existingWallRec)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existingWallRec, syncKey);
                    b.Doc.Delete(existingWallRec.Id);
                    recreated = true;
                }

                var (targetJoin0, targetJoin1) = ResolveWallJoinEnds(el, null, null);
                wall = Wall.Create(b.Doc, curve, wallType.Id, baseLevel.Id, heightFt, baseOffsetFt, flipped, structural);

                // Prevent Revit auto-join from shifting wall axes/endpoints during creation
                // (especially multi-layer facade walls placed face-to-face).
                if (!targetJoin0) WallUtils.DisallowWallJoinAtEnd(wall, 0);
                if (!targetJoin1) WallUtils.DisallowWallJoinAtEnd(wall, 1);
                if ((!targetJoin0 || !targetJoin1) && wall.Location is LocationCurve newLc)
                {
                    newLc.Curve = curve;
                    b.Doc.Regenerate();
                }
                if (targetJoin0) WallUtils.AllowWallJoinAtEnd(wall, 0);
                if (targetJoin1) WallUtils.AllowWallJoinAtEnd(wall, 1);

                action = recreated ? "recreated" : "created";
            }

            wall.get_Parameter(BuiltInParameter.WALL_BASE_CONSTRAINT)?.Set(baseLevel.Id);
            wall.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET)?.Set(baseOffsetFt);

            if (topLevel != null)
            {
                wall.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE)?.Set(topLevel.Id);
                wall.get_Parameter(BuiltInParameter.WALL_TOP_OFFSET)?.Set(topOffsetFt);
            }
            else
            {
                wall.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE)?.Set(ElementId.InvalidElementId);
                wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.Set(heightFt);
            }

            var locLine = JsonCodec.GetString(el, "location_line");
            if (!string.IsNullOrEmpty(locLine))
            {
                int? val = MapWallLocationLine(locLine);
                if (val.HasValue)
                    wall.get_Parameter(BuiltInParameter.WALL_KEY_REF_PARAM)?.Set(val.Value);
            }

            if (hasCurtainLines)
                SyncCurtainWall(b, wall, el, syncKey);

            RoomBoundingHelper.TryApplyToElement(wall, el);

            VerifyWallCurveAndWarn(b, wall, curve, syncKey);
            SyncWallSweeps(b, wall, el, syncKey);

            return new BimApplyItemResult { Element = wall, Action = action };
        }

        /// <summary>
        /// Pure-managed wall end-join policy resolver:
        /// - Explicit <c>join_ends</c> in IR sets both ends (create and update).
        /// - When omitted on creation (<paramref name="existingJoin0"/> == null), defaults to (false, false)
        ///   so Revit auto-join does not shift wall axes or endpoints.
        /// - When omitted on update, preserves the existing wall's join flags so repeated apply is idempotent.
        /// </summary>
        internal static (bool Join0, bool Join1) ResolveWallJoinEnds(
            Dictionary<string, object> el,
            bool? existingJoin0,
            bool? existingJoin1)
        {
            if (el != null && el.TryGetValue("join_ends", out var raw) && raw != null)
            {
                bool allow = JsonCodec.GetBool(el, "join_ends", false);
                return (allow, allow);
            }

            if (existingJoin0.HasValue && existingJoin1.HasValue)
                return (existingJoin0.Value, existingJoin1.Value);

            return (false, false);
        }

        internal static (bool ExceedsTolerance, double MaxDriftMm, double StartDriftMm, double EndDriftMm, double MidDriftMm)
            EvaluateWallCurveDeviationMm(
                (double X, double Y, double Z) expStartFt,
                (double X, double Y, double Z) expEndFt,
                (double X, double Y, double Z) actStartFt,
                (double X, double Y, double Z) actEndFt,
                (double X, double Y, double Z)? expMidFt = null,
                (double X, double Y, double Z)? actMidFt = null,
                double toleranceMm = 0.5)
        {
            const double MmPerFoot = 304.8;
            double DistXyMm((double X, double Y, double Z) a, (double X, double Y, double Z) b)
            {
                double dx = (b.X - a.X) * MmPerFoot;
                double dy = (b.Y - a.Y) * MmPerFoot;
                return Math.Sqrt(dx * dx + dy * dy);
            }

            double d0 = DistXyMm(expStartFt, actStartFt);
            double d1 = DistXyMm(expEndFt, actEndFt);
            double dm = (expMidFt.HasValue && actMidFt.HasValue) ? DistXyMm(expMidFt.Value, actMidFt.Value) : 0.0;
            double maxD = Math.Max(Math.Max(d0, d1), dm);
            return (maxD > toleranceMm, maxD, d0, d1, dm);
        }

        private static void VerifyWallCurveAndWarn(
            BimBuildContext b,
            Wall wall,
            Curve expectedCurve,
            string syncKey,
            double toleranceMm = 0.5)
        {
            if (b == null || wall == null || expectedCurve == null)
                return;

            b.Doc.Regenerate();
            if (!(wall.Location is LocationCurve lc) || lc.Curve == null)
                return;

            var actCurve = lc.Curve;
            var e0 = expectedCurve.GetEndPoint(0);
            var e1 = expectedCurve.GetEndPoint(1);
            var em = expectedCurve.Evaluate(0.5, true);
            var a0 = actCurve.GetEndPoint(0);
            var a1 = actCurve.GetEndPoint(1);
            var am = actCurve.Evaluate(0.5, true);

            var (exceeds, maxDrift, d0, d1, dm) = EvaluateWallCurveDeviationMm(
                (e0.X, e0.Y, e0.Z),
                (e1.X, e1.Y, e1.Z),
                (a0.X, a0.Y, a0.Z),
                (a1.X, a1.Y, a1.Z),
                (em.X, em.Y, em.Z),
                (am.X, am.Y, am.Z),
                toleranceMm);

            if (exceeds)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "placement_verifier",
                    ["severity"] = "warning",
                    ["code"] = "WALL_AXIS_DRIFT",
                    ["sync_key"] = syncKey,
                    ["max_drift_mm"] = Math.Round(maxDrift, 2),
                    ["start_drift_mm"] = Math.Round(d0, 2),
                    ["end_drift_mm"] = Math.Round(d1, 2),
                    ["mid_drift_mm"] = Math.Round(dm, 2),
                    ["message"] = $"Wall '{syncKey}' (id={wall.Id.Value}) axis/endpoints drifted {maxDrift:F1}mm from IR curve (start={d0:F1}mm, mid={dm:F1}mm, end={d1:F1}mm)."
                });
            }
        }

        private static List<XYZ> SampleCurveLoopPointsFt(IList<Curve> curves)
        {
            var pts = new List<XYZ>();
            if (curves == null)
                return pts;

            foreach (var c in curves)
            {
                if (c == null) continue;
                IList<XYZ> tess = null;
                try { tess = c.Tessellate(); } catch { }
                if (tess != null && tess.Count > 0)
                {
                    for (int i = 0; i < tess.Count; i++)
                        pts.Add(tess[i]);
                }
                else
                {
                    pts.Add(c.GetEndPoint(0));
                    pts.Add(c.GetEndPoint(1));
                }
            }

            return pts;
        }

        private static Line TryResolveProfileWallCenterline(
            Dictionary<string, object> el,
            IList<XYZ> profilePointsFt,
            CoordContext ctx,
            double shortCurveTol)
        {
            if (el != null && el.TryGetValue("curve", out var rawCurveObj) && rawCurveObj is Dictionary<string, object> curveDict)
            {
                string curveType = (JsonCodec.GetString(curveDict, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (curveType == "line")
                {
                    try
                    {
                        if (GeometryConverter.ToRevitCurve(curveDict, ctx, shortCurveTol) is Line explicitLine)
                            return explicitLine;
                    }
                    catch { }
                }
            }

            if (profilePointsFt == null || profilePointsFt.Count < 2)
                return null;

            double minZFt = double.PositiveInfinity;
            var ptsMm = new List<Point3Mm>(profilePointsFt.Count);
            for (int i = 0; i < profilePointsFt.Count; i++)
            {
                var p = profilePointsFt[i];
                if (p.Z < minZFt) minZFt = p.Z;
                ptsMm.Add(new Point3Mm(
                    p.X * ProfileWallHelper.MmPerFoot,
                    p.Y * ProfileWallHelper.MmPerFoot,
                    p.Z * ProfileWallHelper.MmPerFoot));
            }

            if (double.IsInfinity(minZFt))
                return null;

            if (!ProfileWallHelper.TryDeriveProfileCenterlineXyMm(ptsMm, out var startMm, out var endMm))
                return null;

            var p0 = new XYZ(startMm.X / ProfileWallHelper.MmPerFoot, startMm.Y / ProfileWallHelper.MmPerFoot, minZFt);
            var p1 = new XYZ(endMm.X / ProfileWallHelper.MmPerFoot, endMm.Y / ProfileWallHelper.MmPerFoot, minZFt);
            if (p0.DistanceTo(p1) <= shortCurveTol)
                return null;

            try { return Line.CreateBound(p0, p1); }
            catch { return null; }
        }

        private static ProfileWallConstraintTargets ComputeProfileWallConstraintTargetsForRevit(
            IList<XYZ> profilePointsFt,
            double levelElevFt,
            Dictionary<string, object> el,
            CoordContext ctx)
        {
            double? explicitBaseOffsetMm = null;
            if (el != null && el.TryGetValue("base_offset", out var boRaw) && ProfileWallHelper.TryToDouble(boRaw, out double boVal))
                explicitBaseOffsetMm = ctx.ToFeet(boVal) * ProfileWallHelper.MmPerFoot;

            double? explicitHeightMm = null;
            if (el != null && el.TryGetValue("height", out var hRaw) && ProfileWallHelper.TryToDouble(hRaw, out double hVal))
                explicitHeightMm = ctx.ToFeet(hVal) * ProfileWallHelper.MmPerFoot;

            var ptsMm = new List<Point3Mm>(profilePointsFt?.Count ?? 0);
            if (profilePointsFt != null)
            {
                for (int i = 0; i < profilePointsFt.Count; i++)
                {
                    var p = profilePointsFt[i];
                    ptsMm.Add(new Point3Mm(
                        p.X * ProfileWallHelper.MmPerFoot,
                        p.Y * ProfileWallHelper.MmPerFoot,
                        p.Z * ProfileWallHelper.MmPerFoot));
                }
            }

            return ProfileWallHelper.ComputeProfileWallConstraintTargets(
                ptsMm,
                levelElevFt * ProfileWallHelper.MmPerFoot,
                explicitBaseOffsetMm,
                explicitHeightMm);
        }

        private static void ApplyProfileWallConstraints(
            BimBuildContext b,
            Wall wall,
            ElementId baseLevelId,
            ProfileWallConstraintTargets targets)
        {
            // 1. Clear WALL_HEIGHT_TYPE to ElementId.InvalidElementId FIRST (unconnected), so raising
            //    WALL_BASE_CONSTRAINT to a level at or above a stale top constraint never triggers
            //    a transient Base >= Top rejection in Revit.
            var topConstraintParam = wall.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE);
            if (targets.ClearTopConstraint && topConstraintParam != null && !topConstraintParam.IsReadOnly &&
                topConstraintParam.AsElementId() != ElementId.InvalidElementId)
            {
                topConstraintParam.Set(ElementId.InvalidElementId);
            }

            // 2. Set WALL_BASE_CONSTRAINT to level.Id (if different)
            var baseConstraintParam = wall.get_Parameter(BuiltInParameter.WALL_BASE_CONSTRAINT);
            if (baseConstraintParam != null && !baseConstraintParam.IsReadOnly && baseConstraintParam.AsElementId() != baseLevelId)
                baseConstraintParam.Set(baseLevelId);

            // 3. Set WALL_BASE_OFFSET to baseOffsetFt
            var baseOffsetParam = wall.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET);
            if (baseOffsetParam != null && !baseOffsetParam.IsReadOnly &&
                Math.Abs(baseOffsetParam.AsDouble() - targets.BaseOffsetFt) > 1e-6)
            {
                baseOffsetParam.Set(targets.BaseOffsetFt);
            }

            // 4. Regenerate before applying unconnected height
            b.Doc.Regenerate();

            // 5. Set WALL_USER_HEIGHT_PARAM to heightFt (when positive and not read-only)
            if (targets.HeightFt > 1e-4)
            {
                var heightParam = wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM);
                if (heightParam != null && !heightParam.IsReadOnly &&
                    Math.Abs(heightParam.AsDouble() - targets.HeightFt) > 1e-6)
                {
                    heightParam.Set(targets.HeightFt);
                }
            }

            // 6. Regenerate after height update
            b.Doc.Regenerate();
        }

        private static void ApplyProfileWallJoinEndsAndRestoreCenterline(
            BimBuildContext b,
            Wall wall,
            bool targetJoin0,
            bool targetJoin1,
            Line irCenterlineLine,
            string syncKey)
        {
            if (!targetJoin0) WallUtils.DisallowWallJoinAtEnd(wall, 0);
            if (!targetJoin1) WallUtils.DisallowWallJoinAtEnd(wall, 1);

            b.Doc.Regenerate();

            if (irCenterlineLine != null && (!targetJoin0 || !targetJoin1) &&
                wall.Location is LocationCurve lc && lc.Curve is Line actLine)
            {
                var exp0 = irCenterlineLine.GetEndPoint(0);
                var exp1 = irCenterlineLine.GetEndPoint(1);
                var act0 = actLine.GetEndPoint(0);
                var act1 = actLine.GetEndPoint(1);

                var drift = ProfileWallHelper.DoesLocationCurveDrift(
                    (exp0.X * ProfileWallHelper.MmPerFoot, exp0.Y * ProfileWallHelper.MmPerFoot),
                    (exp1.X * ProfileWallHelper.MmPerFoot, exp1.Y * ProfileWallHelper.MmPerFoot),
                    (act0.X * ProfileWallHelper.MmPerFoot, act0.Y * ProfileWallHelper.MmPerFoot),
                    (act1.X * ProfileWallHelper.MmPerFoot, act1.Y * ProfileWallHelper.MmPerFoot),
                    toleranceMm: ProfileWallHelper.DefaultLocationCurveDriftToleranceMm);

                if (drift.Drifted)
                {
                    double zFt = act0.Z;
                    var p0 = new XYZ(exp0.X, exp0.Y, zFt);
                    var p1 = new XYZ(exp1.X, exp1.Y, zFt);
                    if (p0.DistanceTo(p1) > b.ShortCurveTol)
                    {
                        var restored = drift.IsReversed
                            ? Line.CreateBound(p1, p0)
                            : Line.CreateBound(p0, p1);
                        try
                        {
                            lc.Curve = restored;
                            b.Doc.Regenerate();
                        }
                        catch (Exception ex)
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "profile_wall_verify",
                                ["severity"] = "warning",
                                ["code"] = "PROFILE_WALL_CENTERLINE_RESTORE_FAILED",
                                ["sync_key"] = syncKey,
                                ["max_drift_mm"] = Math.Round(drift.MaxDriftMm, 2),
                                ["message"] = $"Profiled wall '{syncKey}' (id={wall.Id.Value}) LocationCurve drifted {drift.MaxDriftMm:F1}mm and centerline restoration failed: {ex.Message}"
                            });
                        }
                    }
                }
            }

            bool reallowed = false;
            if (targetJoin0 && !WallUtils.IsWallJoinAllowedAtEnd(wall, 0))
            {
                WallUtils.AllowWallJoinAtEnd(wall, 0);
                reallowed = true;
            }
            if (targetJoin1 && !WallUtils.IsWallJoinAllowedAtEnd(wall, 1))
            {
                WallUtils.AllowWallJoinAtEnd(wall, 1);
                reallowed = true;
            }
            if (reallowed)
                b.Doc.Regenerate();
        }

        private static double? TryReadActualProfileSketchLengthMm(Document doc, Wall wall, (double Ux, double Uy) axisDir)
        {
            if (doc != null && wall != null)
            {
                try
                {
                    var sketchId = wall.SketchId;
                    if (sketchId != null && sketchId != ElementId.InvalidElementId && doc.GetElement(sketchId) is Sketch sketch)
                    {
                        double minProj = double.PositiveInfinity;
                        double maxProj = double.NegativeInfinity;
                        var profileArr = sketch.Profile;
                        if (profileArr != null)
                        {
                            foreach (CurveArray arr in profileArr)
                            {
                                if (arr == null) continue;
                                foreach (Curve c in arr)
                                {
                                    if (c == null) continue;
                                    IList<XYZ> pts = null;
                                    try { pts = c.Tessellate(); } catch { }
                                    if (pts == null || pts.Count == 0)
                                        pts = new List<XYZ> { c.GetEndPoint(0), c.GetEndPoint(1) };

                                    for (int i = 0; i < pts.Count; i++)
                                    {
                                        double proj = pts[i].X * axisDir.Ux + pts[i].Y * axisDir.Uy;
                                        if (proj < minProj) minProj = proj;
                                        if (proj > maxProj) maxProj = proj;
                                    }
                                }
                            }
                        }

                        if (!double.IsInfinity(minProj) && !double.IsInfinity(maxProj) && maxProj > minProj)
                            return (maxProj - minProj) * ProfileWallHelper.MmPerFoot;
                    }
                }
                catch { }

                try
                {
                    if (wall.Location is LocationCurve lc && lc.Curve != null)
                        return lc.Curve.Length * ProfileWallHelper.MmPerFoot;
                }
                catch { }
            }

            return null;
        }

        private static void VerifyProfileWallBboxAndWarn(
            BimBuildContext b,
            Wall wall,
            IList<XYZ> profilePointsFt,
            Line irCenterlineLine,
            string syncKey,
            double toleranceMm = ProfileWallHelper.DefaultBboxToleranceMm)
        {
            if (b == null || wall == null || profilePointsFt == null || profilePointsFt.Count == 0)
                return;

            b.Doc.Regenerate();
            var bb = wall.get_BoundingBox(null);
            if (bb == null)
                return;

            // Subtract OriginFeet when unrotated so warning coordinates match IR mm;
            // when rotated, compare directly in Revit internal AABB axes.
            var originShift = Math.Abs(b.Ctx.RotationRad) <= 1e-9 ? b.Ctx.OriginFeet : XYZ.Zero;
            var ptsMm = new List<Point3Mm>(profilePointsFt.Count);
            for (int i = 0; i < profilePointsFt.Count; i++)
            {
                var p = profilePointsFt[i];
                ptsMm.Add(new Point3Mm(
                    (p.X - originShift.X) * ProfileWallHelper.MmPerFoot,
                    (p.Y - originShift.Y) * ProfileWallHelper.MmPerFoot,
                    (p.Z - originShift.Z) * ProfileWallHelper.MmPerFoot));
            }

            (double X, double Y)? axisStartMm = null;
            (double X, double Y)? axisEndMm = null;
            if (irCenterlineLine != null)
            {
                var s = irCenterlineLine.GetEndPoint(0);
                var e = irCenterlineLine.GetEndPoint(1);
                axisStartMm = ((s.X - originShift.X) * ProfileWallHelper.MmPerFoot, (s.Y - originShift.Y) * ProfileWallHelper.MmPerFoot);
                axisEndMm = ((e.X - originShift.X) * ProfileWallHelper.MmPerFoot, (e.Y - originShift.Y) * ProfileWallHelper.MmPerFoot);
            }

            double wallWidthFt = (!double.IsNaN(wall.Width) && !double.IsInfinity(wall.Width) && wall.Width > 1e-6)
                ? wall.Width
                : 0.0;
            double wallThicknessMm = wallWidthFt * ProfileWallHelper.MmPerFoot;

            var expectedBbox = ProfileWallHelper.ComputeExpectedProfileBboxMm(
                ptsMm,
                wallThicknessMm,
                axisStartMm,
                axisEndMm);

            var actualBbox = new ProfileWallBboxMm(
                minX: (bb.Min.X - originShift.X) * ProfileWallHelper.MmPerFoot,
                minY: (bb.Min.Y - originShift.Y) * ProfileWallHelper.MmPerFoot,
                minZ: (bb.Min.Z - originShift.Z) * ProfileWallHelper.MmPerFoot,
                maxX: (bb.Max.X - originShift.X) * ProfileWallHelper.MmPerFoot,
                maxY: (bb.Max.Y - originShift.Y) * ProfileWallHelper.MmPerFoot,
                maxZ: (bb.Max.Z - originShift.Z) * ProfileWallHelper.MmPerFoot);

            var axisDir = ProfileWallHelper.ResolveProfileAxisDirectionXy(ptsMm, axisStartMm, axisEndMm);
            double? actualSketchLengthMm = TryReadActualProfileSketchLengthMm(b.Doc, wall, axisDir);
            bool isCurtainWall = wall.WallType?.Kind == WallKind.Curtain;

            var cmp = ProfileWallHelper.CompareProfileWallBbox(
                expectedBbox,
                actualBbox,
                toleranceMm,
                actualSketchLengthMm,
                checkZAndSketchLengthOnly: isCurtainWall);

            var warning = ProfileWallHelper.BuildProfileWallVerifyWarning(syncKey, wall.Id.Value, cmp);
            if (warning != null)
                b.Warnings.Add(warning);
        }

        /// <summary>
        /// Aligns <c>Wall.Flipped</c> and <c>WALL_KEY_REF_PARAM</c> on a profiled wall without introducing
        /// a lateral thickness shift on non-centerline walls (ARC-253):
        /// 1. Switches <c>WALL_KEY_REF_PARAM</c> to <c>WallCenterline</c> before calling <c>Flip()</c>
        ///    so Revit pivots layers about the centerline instead of a finish/core face.
        /// 2. Applies the requested target <paramref name="locLineProf"/> (or restores the original key ref).
        /// 3. Measures the post-flip physical bounding box along the wall normal against the expected IR
        ///    profile plane and translates the wall back if any lateral drift (&gt; 0.5 mm) remains.
        /// </summary>
        private static void ApplyProfileWallFlipAndLocationLine(
            BimBuildContext b,
            Wall wall,
            bool targetFlipped,
            string locLineProf,
            IList<XYZ> profilePointsFt,
            Line irCenterlineLine)
        {
            if (b == null || wall == null || !wall.IsValidObject)
                return;

            var keyRefParam = wall.get_Parameter(BuiltInParameter.WALL_KEY_REF_PARAM);
            int? origKeyRef = (keyRefParam != null && keyRefParam.StorageType == StorageType.Integer)
                ? keyRefParam.AsInteger()
                : (int?)null;

            bool flippedChanged = false;
            bool regeneratedAfterFlip = false;
            if (wall.Flipped != targetFlipped)
            {
                if (keyRefParam != null && !keyRefParam.IsReadOnly &&
                    (!origKeyRef.HasValue || origKeyRef.Value != (int)WallLocationLine.WallCenterline))
                {
                    try { keyRefParam.Set((int)WallLocationLine.WallCenterline); } catch { }
                }
                try
                {
                    wall.Flip();
                    b.Doc.Regenerate();
                    flippedChanged = true;
                    regeneratedAfterFlip = true;
                }
                catch { }
            }

            bool locationLineChanged = false;
            int? targetKeyRef = !string.IsNullOrEmpty(locLineProf) ? MapWallLocationLine(locLineProf) : origKeyRef;
            if (targetKeyRef.HasValue && keyRefParam != null && !keyRefParam.IsReadOnly &&
                keyRefParam.AsInteger() != targetKeyRef.Value)
            {
                try
                {
                    keyRefParam.Set(targetKeyRef.Value);
                    locationLineChanged = true;
                }
                catch { }
            }

            bool isCurtainWall = wall.WallType?.Kind == WallKind.Curtain;
            bool hasProfilePoints = profilePointsFt != null && profilePointsFt.Count >= 2;
            if (!ProfileWallHelper.ShouldRunProfileWallLateralCompensation(
                    isCurtainWall, hasProfilePoints, flippedChanged, locationLineChanged))
                return;

            if (ProfileWallHelper.NeedsRegenerateBeforeLateralCompensation(
                    flippedChanged, locationLineChanged, regeneratedAfterFlip))
                b.Doc.Regenerate();

            var bb = wall.get_BoundingBox(null);
            if (bb == null)
                return;

            var ptsMm = new List<Point3Mm>(profilePointsFt.Count);
            for (int i = 0; i < profilePointsFt.Count; i++)
            {
                var p = profilePointsFt[i];
                ptsMm.Add(new Point3Mm(
                    p.X * ProfileWallHelper.MmPerFoot,
                    p.Y * ProfileWallHelper.MmPerFoot,
                    p.Z * ProfileWallHelper.MmPerFoot));
            }

            (double X, double Y)? axisStartMm = null;
            (double X, double Y)? axisEndMm = null;
            if (irCenterlineLine != null)
            {
                var s = irCenterlineLine.GetEndPoint(0);
                var e = irCenterlineLine.GetEndPoint(1);
                axisStartMm = (s.X * ProfileWallHelper.MmPerFoot, s.Y * ProfileWallHelper.MmPerFoot);
                axisEndMm = (e.X * ProfileWallHelper.MmPerFoot, e.Y * ProfileWallHelper.MmPerFoot);
            }

            var actualBbox = new ProfileWallBboxMm(
                minX: bb.Min.X * ProfileWallHelper.MmPerFoot,
                minY: bb.Min.Y * ProfileWallHelper.MmPerFoot,
                minZ: bb.Min.Z * ProfileWallHelper.MmPerFoot,
                maxX: bb.Max.X * ProfileWallHelper.MmPerFoot,
                maxY: bb.Max.Y * ProfileWallHelper.MmPerFoot,
                maxZ: bb.Max.Z * ProfileWallHelper.MmPerFoot);

            var comp = ProfileWallHelper.ComputeProfileWallLateralCompensationMm(
                ptsMm,
                actualBbox,
                axisStartMm,
                axisEndMm,
                toleranceMm: 0.5);

            if (comp.NeedsTranslation)
            {
                try
                {
                    ElementTransformUtils.MoveElement(b.Doc, wall.Id, new XYZ(comp.DeltaXFt, comp.DeltaYFt, 0.0));
                    b.Doc.Regenerate();
                }
                catch { }
            }
        }

        /// <summary>
        /// Creates or updates native Revit <c>WallSweep</c> / reveal instances hosted on <paramref name="wall"/>
        /// from IR <c>wall.sweeps</c> (ARC-246).
        /// </summary>
        private static void SyncWallSweeps(
            BimBuildContext b,
            Wall wall,
            Dictionary<string, object> el,
            string syncKey)
        {
            if (b == null || wall == null || !wall.IsValidObject || !WallSweepHelper.HasWallSweepsField(el))
                return;

            double unitToMm = b.Ctx != null ? (b.Ctx.ToFeet(1.0) * ProfileWallHelper.MmPerFoot) : 1.0;
            var specs = WallSweepHelper.ExtractWallSweeps(el, unitToMm);

            // Remove previously bimmux-managed sweeps/reveals hosted on this wall for idempotent re-apply.
            var staleIds = b.GetManagedWallSweepIds(wall.Id);
            if (staleIds.Count > 0)
            {
                try
                {
                    b.Doc.Delete(staleIds);
                    b.RemoveManagedWallSweepIds(wall.Id, staleIds);
                }
                catch
                {
                    b.InvalidateManagedWallSweepCache();
                }
            }

            if (specs.Count == 0)
                return;

            if (!WallSweep.WallAllowsWallSweep(wall))
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "wall_sweep",
                    ["severity"] = "warning",
                    ["code"] = "WALL_SWEEP_HOST_UNSUPPORTED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Wall '{syncKey}' (id={wall.Id.Value}) does not allow hosted WallSweeps; skipped {specs.Count} sweep(s)."
                });
                return;
            }

            foreach (var spec in specs)
            {
                try
                {
                    var curves = WallSweepHelper.NormalizeSweepProfileCurves(spec);
                    string sig = WallSweepHelper.ComputeProfileSignature(curves, spec.IsReveal);
                    FamilySymbol profileSym = ResolveOrBuildWallSweepProfileSymbol(b, spec, curves, sig, syncKey);
                    ElementId matId = !string.IsNullOrWhiteSpace(spec.MaterialName)
                        ? ResolveMaterialId(b, spec.MaterialName, syncKey)
                        : ElementId.InvalidElementId;
                    ElementId sweepTypeId = FindOrCreateWallSweepType(b, spec, sig, profileSym, matId, syncKey);
                    if (sweepTypeId == null || sweepTypeId == ElementId.InvalidElementId)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "wall_sweep",
                            ["severity"] = "warning",
                            ["code"] = "WALL_SWEEP_TYPE_MISSING",
                            ["sync_key"] = syncKey,
                            ["sweep_id"] = spec.Id,
                            ["message"] = $"No WallSweep/WallReveal type found in document for '{spec.Id}' on wall '{syncKey}'."
                        });
                        continue;
                    }

                    var sweepInfo = new WallSweepInfo(
                        spec.IsReveal ? WallSweepType.Reveal : WallSweepType.Sweep,
                        spec.IsVertical)
                    {
                        WallSide = spec.IsInterior ? WallSide.Interior : WallSide.Exterior,
                        Distance = spec.ElevationFt,
                        DistanceMeasuredFrom = DistanceMeasuredFrom.Base,
                        WallOffset = spec.RevitWallOffsetFt,
                        DefaultSetback = spec.SetbackFt,
                        IsCutByInserts = spec.Cuttable,
                        CutsWall = spec.CutsWall
                    };
                    if (profileSym != null)
                        sweepInfo.ProfileId = profileSym.Id;
                    if (matId != null && matId != ElementId.InvalidElementId)
                        sweepInfo.MaterialId = matId;

                    var created = WallSweep.Create(wall, sweepTypeId, sweepInfo);
                    if (created != null && created.IsValidObject)
                    {
                        var commentParam = created.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS);
                        if (commentParam != null && !commentParam.IsReadOnly)
                            commentParam.Set(spec.SweepTag);
                        b.RecordManagedWallSweep(wall.Id, created.Id);
                    }
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "wall_sweep",
                        ["severity"] = "warning",
                        ["code"] = "WALL_SWEEP_CREATE_FAILED",
                        ["sync_key"] = syncKey,
                        ["sweep_id"] = spec.Id,
                        ["message"] = $"Failed creating wall sweep '{spec.Id}' on wall '{syncKey}': {ex.Message}"
                    });
                }
            }
        }

        private static FamilySymbol ResolveOrBuildWallSweepProfileSymbol(
            BimBuildContext b,
            WallSweepSpec spec,
            List<WallSweepCurve2d> curves,
            string profileSig,
            string syncKey)
        {
            if (!string.IsNullOrWhiteSpace(spec.ProfileName))
            {
                var byName = FindLoadedProfileSymbolByFamilyName(b.Doc, spec.ProfileName);
                if (byName != null)
                    return byName;
            }

            if (curves == null || curves.Count < 2)
                return null;

            string famName = WallSweepHelper.BuildProfileFamilyName(spec.Name, spec.IsReveal, profileSig);
            var existing = FindLoadedProfileSymbolByFamilyName(b.Doc, famName);
            if (existing != null)
                return existing;

            string revitVer = b.Doc?.Application?.VersionNumber ?? "2024";
            string appPath = null;
            try { appPath = b.Doc?.Application?.FamilyTemplatePath; } catch { }
            string envOverride = Environment.GetEnvironmentVariable("BIMMUX_FAMILY_TEMPLATES_DIR");
            string commonData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);

            var candidates = WallSweepHelper.FindWallSweepProfileTemplateCandidates(
                revitVer, appPath, envOverride, commonData);
            string rftPath = candidates.FirstOrDefault(File.Exists);
            if (string.IsNullOrEmpty(rftPath))
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "wall_sweep",
                    ["severity"] = "warning",
                    ["code"] = "WALL_SWEEP_PROFILE_TEMPLATE_MISSING",
                    ["sync_key"] = syncKey,
                    ["sweep_id"] = spec.Id,
                    ["message"] = $"No metric profile template (Metric Profile-Hosted.rft / Metric Profile.rft) found for wall sweep '{spec.Id}' on wall '{syncKey}'; falling back to default sweep profile."
                });
                return null;
            }

            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_wsweep_prof_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            string rfaPath = Path.Combine(tempDir, famName + ".rfa");
            try
            {
                bool BuildOutside()
                {
                    Document famDoc = null;
                    string tempRftCopy = null;
                    bool saved = false;
                    try
                    {
                        famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out tempRftCopy);
                        using (var tx = new Transaction(famDoc, "bimmux: build wall sweep profile " + famName))
                        {
                            var prep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                            var opts = tx.GetFailureHandlingOptions();
                            opts.SetFailuresPreprocessor(prep);
                            opts.SetClearAfterRollback(true);
                            tx.SetFailureHandlingOptions(opts);
                            tx.Start();

                            var usageParam = famDoc.OwnerFamily?.get_Parameter(BuiltInParameter.FAM_PROFILE_USAGE);
                            if (usageParam != null && !usageParam.IsReadOnly)
                            {
                                usageParam.Set((int)(spec.IsReveal
                                    ? ProfileFamilyUsage.Reveal
                                    : ProfileFamilyUsage.WallSweep));
                            }

                            var plan = new FilteredElementCollector(famDoc)
                                .OfClass(typeof(View))
                                .Cast<View>()
                                .FirstOrDefault(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan);
                            if (plan == null)
                                throw new InvalidOperationException("Profile template has no FloorPlan view.");

                            foreach (var seg in curves)
                            {
                                var p0 = new XYZ(seg.Start[0] / ProfileWallHelper.MmPerFoot, seg.Start[1] / ProfileWallHelper.MmPerFoot, 0.0);
                                var p1 = new XYZ(seg.End[0] / ProfileWallHelper.MmPerFoot, seg.End[1] / ProfileWallHelper.MmPerFoot, 0.0);
                                Curve curve;
                                if (string.Equals(seg.Type, "arc", StringComparison.OrdinalIgnoreCase) && seg.Mid != null && seg.Mid.Length >= 2)
                                {
                                    var pm = new XYZ(seg.Mid[0] / ProfileWallHelper.MmPerFoot, seg.Mid[1] / ProfileWallHelper.MmPerFoot, 0.0);
                                    curve = Arc.Create(p0, p1, pm);
                                }
                                else
                                {
                                    curve = Line.CreateBound(p0, p1);
                                }
                                famDoc.FamilyCreate.NewDetailCurve(plan, curve);
                            }

                            famDoc.Regenerate();
                            if (tx.Commit() != TransactionStatus.Committed)
                                throw new InvalidOperationException($"Revit rejected wall sweep profile curves for '{famName}'.");
                        }

                        famDoc.SaveAs(rfaPath, new SaveAsOptions { OverwriteExistingFile = true });
                        saved = true;
                        return true;
                    }
                    finally
                    {
                        CloseFamilyDocumentSafe(famDoc, saved, tempRftCopy);
                    }
                }

                if (b.TxContext != null)
                    b.TxContext.RunOutsideTransaction(BuildOutside);
                else
                    BuildOutside();

                b.Doc.LoadFamily(rfaPath, new BimmuxFamilyLoadOptions(overwriteParameterValues: false), out Family loadedFam);
                Family fam = loadedFam ?? FindLoadedFamilyByName(b.Doc, famName);
                if (fam != null)
                {
                    foreach (var sid in fam.GetFamilySymbolIds())
                    {
                        if (b.Doc.GetElement(sid) is FamilySymbol sym)
                            return sym;
                    }
                }
                return FindLoadedProfileSymbolByFamilyName(b.Doc, famName);
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "wall_sweep",
                    ["severity"] = "warning",
                    ["code"] = "WALL_SWEEP_PROFILE_BUILD_FAILED",
                    ["sync_key"] = syncKey,
                    ["sweep_id"] = spec.Id,
                    ["message"] = $"Failed generating profile family for wall sweep '{spec.Id}' ({ex.Message}); falling back to default sweep profile."
                });
                return null;
            }
            finally
            {
                try { Directory.Delete(tempDir, true); } catch { }
            }
        }

        private static ElementId FindOrCreateWallSweepType(
            BimBuildContext b,
            WallSweepSpec spec,
            string profileSig,
            FamilySymbol profileSym,
            ElementId matId,
            string syncKey)
        {
            var allTypes = b.GetWallSweepTypes(spec.IsReveal);

            if (allTypes.Count == 0)
                return ElementId.InvalidElementId;

            string desiredTypeName = WallSweepHelper.BuildSweepTypeName(spec.Name, spec.IsReveal, profileSig, spec.MaterialName);
            ElementType targetType = allTypes.FirstOrDefault(t =>
                string.Equals(t.Name, desiredTypeName, StringComparison.OrdinalIgnoreCase));
            bool matchedExistingOwned = targetType != null;
            bool duplicatedNew = false;

            if (targetType == null)
            {
                try
                {
                    targetType = allTypes[0].Duplicate(desiredTypeName);
                    duplicatedNew = targetType != null;
                    if (duplicatedNew)
                        allTypes.Add(targetType);
                }
                catch (Exception ex)
                {
                    targetType = allTypes[0];
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "wall_sweep",
                        ["severity"] = "warning",
                        ["code"] = "WALL_SWEEP_TYPE_DUPLICATE_FAILED",
                        ["sync_key"] = syncKey,
                        ["sweep_id"] = spec.Id,
                        ["message"] = $"Failed duplicating WallSweep/Reveal type '{desiredTypeName}' on wall '{syncKey}' ({ex.Message}); reusing native type '{allTypes[0].Name}' without modifying its parameters."
                    });
                }
            }

            if (WallSweepHelper.ShouldMutateSweepTypeParameters(matchedExistingOwned, duplicatedNew))
            {
                if (profileSym != null)
                {
                    var profParam = targetType.get_Parameter(spec.IsReveal
                        ? BuiltInParameter.REVEAL_PROFILE_PARAM
                        : BuiltInParameter.WALL_SWEEP_PROFILE_PARAM)
                        ?? targetType.get_Parameter(BuiltInParameter.WALL_SWEEP_PROFILE_PARAM);
                    if (profParam != null && !profParam.IsReadOnly)
                    {
                        try { profParam.Set(profileSym.Id); } catch { }
                    }
                }
                if (matId != null && matId != ElementId.InvalidElementId)
                {
                    var matParam = targetType.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                    if (matParam != null && !matParam.IsReadOnly)
                    {
                        try { matParam.Set(matId); } catch { }
                    }
                }
                var sbParam = targetType.get_Parameter(BuiltInParameter.WALL_SWEEP_DEFAULT_SETBACK_PARAM);
                if (sbParam != null && !sbParam.IsReadOnly)
                {
                    try { sbParam.Set(spec.SetbackFt); } catch { }
                }
                var cutsParam = targetType.get_Parameter(BuiltInParameter.WALL_SWEEP_CUTS_WALL_PARAM);
                if (cutsParam != null && !cutsParam.IsReadOnly)
                {
                    try { cutsParam.Set(spec.CutsWall ? 1 : 0); } catch { }
                }
                var cutByParam = targetType.get_Parameter(BuiltInParameter.WALL_SWEEP_CUT_BY_INSERTS_PARAM);
                if (cutByParam != null && !cutByParam.IsReadOnly)
                {
                    try { cutByParam.Set(spec.Cuttable ? 1 : 0); } catch { }
                }
            }

            return targetType.Id;
        }

        private static int? MapWallLocationLine(string locLine)
        {
            switch (locLine.Trim().ToLowerInvariant())
            {
                case "wall_centerline": return (int)WallLocationLine.WallCenterline;
                case "core_centerline": return (int)WallLocationLine.CoreCenterline;
                case "finish_face_exterior": return (int)WallLocationLine.FinishFaceExterior;
                case "finish_face_interior": return (int)WallLocationLine.FinishFaceInterior;
                case "core_face_exterior": return (int)WallLocationLine.CoreExterior;
                case "core_face_interior": return (int)WallLocationLine.CoreInterior;
                default: return null;
            }
        }
    }
}
