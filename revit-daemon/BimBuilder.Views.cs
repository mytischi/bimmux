using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    internal sealed class DrawingViewApplyResult
    {
        public View View { get; set; }
        public string Action { get; set; } // created, updated_in_place, adopted, recreated, noop
        public bool Adopted { get; set; }
        public string FrameJson { get; set; }
        public DrawingViewFrame Frame { get; set; }
    }

    /// <summary>
    /// Concrete Revit view projection frame bridging IR v0.4 2D view-local coordinates and Revit XYZ (feet).
    /// All core linear algebra delegates to pure-managed <see cref="ViewCoordProjector"/>.
    /// </summary>
    internal sealed class DrawingViewFrame
    {
        public View View { get; set; }
        public string Kind { get; set; }
        public string DetailCoordMode { get; set; } // "plan" or "section" when Kind == "detail"
        public double LevelElevFt { get; set; }
        public (double X, double Y, double Z) StartWorldFt { get; set; }
        public (double X, double Y, double Z) EndWorldFt { get; set; }
        public (double X, double Y, double Z) RightUnit { get; set; }
        public (double X, double Y, double Z) ViewOriginFt { get; set; }
        public (double X, double Y, double Z) ViewDirUnit { get; set; }
        public (double X, double Y, double Z) ViewRightUnit { get; set; }
        public (double X, double Y, double Z) ViewUpUnit { get; set; }
        public double SheetOriginXFt { get; set; }
        public double SheetOriginYFt { get; set; }

        public bool IsPlanLike =>
            Kind == "floor_plan" || Kind == "ceiling_plan" ||
            (Kind == "detail" && string.Equals(DetailCoordMode, "plan", StringComparison.OrdinalIgnoreCase));

        public bool IsSectionLike =>
            Kind == "section" || Kind == "elevation" ||
            (Kind == "detail" && string.Equals(DetailCoordMode, "section", StringComparison.OrdinalIgnoreCase));

        public XYZ ProjectPoint(double u, double v, CoordContext ctx)
        {
            if (IsPlanLike)
            {
                var p = ViewCoordProjector.PlanToWorldFeet(
                    u, v, ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad, LevelElevFt);
                return new XYZ(p.X, p.Y, p.Z);
            }
            if (IsSectionLike)
            {
                var p = ViewCoordProjector.SectionToWorldFeet(
                    u, v, ctx.ToFeetFactor, StartWorldFt, RightUnit, ctx.OriginFeet.Z, ViewOriginFt, ViewDirUnit);
                return new XYZ(p.X, p.Y, p.Z);
            }
            if (Kind == "sheet")
            {
                var p = ViewCoordProjector.SheetMmToWorldFeet(u, v, SheetOriginXFt, SheetOriginYFt);
                return new XYZ(p.X, p.Y, p.Z);
            }
            var dp = ViewCoordProjector.DraftingToWorldFeet(
                u, v, ctx.ToFeetFactor, ViewOriginFt, ViewRightUnit, ViewUpUnit);
            return new XYZ(dp.X, dp.Y, dp.Z);
        }

        public (double U, double V) UnprojectPoint(XYZ pt, CoordContext ctx)
        {
            if (IsPlanLike)
            {
                return ViewCoordProjector.WorldFeetToPlan(
                    pt.X, pt.Y, ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
            }
            if (IsSectionLike)
            {
                return ViewCoordProjector.WorldFeetToSection(
                    pt.X, pt.Y, pt.Z, ctx.ToFeetFactor, StartWorldFt, RightUnit, ctx.OriginFeet.Z);
            }
            if (Kind == "sheet")
            {
                return ViewCoordProjector.WorldFeetToSheetMm(pt.X, pt.Y, SheetOriginXFt, SheetOriginYFt);
            }
            return ViewCoordProjector.WorldFeetToDrafting(
                pt.X, pt.Y, pt.Z, ctx.ToFeetFactor, ViewOriginFt, ViewRightUnit, ViewUpUnit);
        }

        public double ProjectAngleToRevitRad(double angleIrDeg, CoordContext ctx)
        {
            if (IsPlanLike)
            {
                return ViewCoordProjector.ProjectPlanAngleToRevitRad(
                    angleIrDeg, ctx.RotationRad, ViewRightUnit.X, ViewRightUnit.Y, ViewUpUnit.X, ViewUpUnit.Y);
            }
            return angleIrDeg * (Math.PI / 180.0);
        }

        public double UnprojectAngleFromRevitDeg(double angleRevitRad, CoordContext ctx)
        {
            if (IsPlanLike)
            {
                return ViewCoordProjector.ProjectPlanAngleFromRevitDeg(
                    angleRevitRad, ctx.RotationRad, ViewRightUnit.X, ViewRightUnit.Y, ViewUpUnit.X, ViewUpUnit.Y);
            }
            double deg = angleRevitRad * (180.0 / Math.PI);
            while (deg <= -180.0) deg += 360.0;
            while (deg > 180.0) deg -= 360.0;
            if (Math.Abs(deg) < 1e-9) deg = 0.0;
            return deg;
        }

        public XYZ GetPlaneNormal()
        {
            if (IsPlanLike || Kind == "sheet")
                return XYZ.BasisZ;
            var n = new XYZ(ViewDirUnit.X, ViewDirUnit.Y, ViewDirUnit.Z);
            return n.GetLength() > 1e-6 ? n.Normalize() : XYZ.BasisZ;
        }

        public XYZ GetPlaneRight(CoordContext ctx)
        {
            if (IsPlanLike)
            {
                var (rx, ry) = ViewCoordProjector.Rotate2D(1.0, 0.0, ctx.RotationRad);
                return new XYZ(rx, ry, 0.0);
            }
            if (IsSectionLike)
                return new XYZ(RightUnit.X, RightUnit.Y, RightUnit.Z);
            if (Kind == "sheet")
                return XYZ.BasisX;
            var r = new XYZ(ViewRightUnit.X, ViewRightUnit.Y, ViewRightUnit.Z);
            return r.GetLength() > 1e-6 ? r.Normalize() : XYZ.BasisX;
        }

        public XYZ GetPlaneUp(CoordContext ctx)
        {
            if (IsPlanLike)
            {
                var (ux, uy) = ViewCoordProjector.Rotate2D(0.0, 1.0, ctx.RotationRad);
                return new XYZ(ux, uy, 0.0);
            }
            if (IsSectionLike)
                return XYZ.BasisZ;
            if (Kind == "sheet")
                return XYZ.BasisY;
            var u = new XYZ(ViewUpUnit.X, ViewUpUnit.Y, ViewUpUnit.Z);
            return u.GetLength() > 1e-6 ? u.Normalize() : XYZ.BasisY;
        }

        public double UnitsToFeet(CoordContext ctx)
        {
            return Kind == "sheet" ? ViewCoordProjector.FeetPerMm : ctx.ToFeetFactor;
        }
    }

    internal static partial class BimBuilder
    {
        internal static readonly HashSet<string> SupportedDrawingViewKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "floor_plan",
            "ceiling_plan",
            "section",
            "elevation",
            "detail",
            "drafting",
            "sheet"
        };

        internal static bool IsSupportedDrawingViewKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && SupportedDrawingViewKinds.Contains(kind.Trim());
        }

        internal static string SerializeSectionFrameJson(
            SectionBoxMath box,
            double nearIr,
            string kind = "section",
            long? markerId = null,
            (double X, double Y)? markWorldFt = null,
            string hostViewKey = null,
            long? hostViewId = null)
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = string.IsNullOrWhiteSpace(kind) ? "section" : kind.Trim().ToLowerInvariant(),
                ["start_w_ft"] = new List<object> { box.StartWorldFeet.X, box.StartWorldFeet.Y, box.StartWorldFeet.Z },
                ["end_w_ft"] = new List<object> { box.EndWorldFeet.X, box.EndWorldFeet.Y, box.EndWorldFeet.Z },
                ["right"] = new List<object> { box.BasisX.X, box.BasisX.Y, box.BasisX.Z },
                ["near_ir"] = nearIr,
                ["cut_origin_ft"] = new List<object> { box.CutPlaneOriginFeet.X, box.CutPlaneOriginFeet.Y, box.CutPlaneOriginFeet.Z }
            };
            if (markerId.HasValue && markerId.Value > 0)
                dict["marker_id"] = markerId.Value;
            if (markWorldFt.HasValue)
                dict["mark_ft"] = new List<object> { markWorldFt.Value.X, markWorldFt.Value.Y };
            if (!string.IsNullOrWhiteSpace(hostViewKey))
                dict["host_view_key"] = hostViewKey.Trim();
            if (hostViewId.HasValue && hostViewId.Value > 0)
                dict["host_view_id"] = hostViewId.Value;
            return JsonCodec.Serialize(dict);
        }

        internal static string SerializeDetailFrameJson(DrawingViewFrame parentFrame, string parentViewKey)
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "detail",
                ["coord_mode"] = parentFrame != null && parentFrame.IsPlanLike ? "plan" : "section",
                ["parent_view_key"] = parentViewKey ?? string.Empty
            };
            if (parentFrame != null)
            {
                if (parentFrame.IsPlanLike)
                {
                    dict["level_elev_ft"] = parentFrame.LevelElevFt;
                }
                else
                {
                    dict["start_w_ft"] = new List<object> { parentFrame.StartWorldFt.X, parentFrame.StartWorldFt.Y, parentFrame.StartWorldFt.Z };
                    dict["end_w_ft"] = new List<object> { parentFrame.EndWorldFt.X, parentFrame.EndWorldFt.Y, parentFrame.EndWorldFt.Z };
                    dict["right"] = new List<object> { parentFrame.RightUnit.X, parentFrame.RightUnit.Y, parentFrame.RightUnit.Z };
                }
            }
            return JsonCodec.Serialize(dict);
        }

        internal static string SerializeSheetFrameJson(double originXFt, double originYFt)
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "sheet",
                ["origin_ft"] = new List<object> { originXFt, originYFt }
            };
            return JsonCodec.Serialize(dict);
        }

        internal static bool TryParseSectionFrameJson(
            string frameJson,
            out (double X, double Y, double Z) startWorldFt,
            out (double X, double Y, double Z) endWorldFt,
            out (double X, double Y, double Z) rightUnit,
            out double nearIr)
        {
            startWorldFt = default;
            endWorldFt = default;
            rightUnit = default;
            nearIr = 0.0;
            if (string.IsNullOrWhiteSpace(frameJson))
                return false;

            try
            {
                var obj = JsonCodec.DeserializeObject(frameJson);
                string kind = JsonCodec.GetString(obj, "kind", string.Empty);
                if (!string.Equals(kind, "section", StringComparison.OrdinalIgnoreCase) &&
                    !string.Equals(kind, "elevation", StringComparison.OrdinalIgnoreCase) &&
                    !string.Equals(kind, "detail", StringComparison.OrdinalIgnoreCase))
                    return false;
                if (!TryReadDouble3(obj, "start_w_ft", out startWorldFt) ||
                    !TryReadDouble3(obj, "end_w_ft", out endWorldFt) ||
                    !TryReadDouble3(obj, "right", out rightUnit))
                    return false;
                if (obj.TryGetValue("near_ir", out var nearObj) && nearObj != null)
                    nearIr = Convert.ToDouble(nearObj, CultureInfo.InvariantCulture);
                return true;
            }
            catch
            {
                return false;
            }
        }

        internal static bool TryReadFrameJsonLong(string frameJson, string key, out long value)
        {
            value = -1;
            if (string.IsNullOrWhiteSpace(frameJson) || string.IsNullOrWhiteSpace(key))
                return false;
            try
            {
                var obj = JsonCodec.DeserializeObject(frameJson);
                if (obj != null && obj.TryGetValue(key, out var raw) && raw != null)
                {
                    value = Convert.ToInt64(raw, CultureInfo.InvariantCulture);
                    return true;
                }
            }
            catch { }
            return false;
        }

        internal static string TryReadFrameJsonString(string frameJson, string key)
        {
            if (string.IsNullOrWhiteSpace(frameJson) || string.IsNullOrWhiteSpace(key))
                return null;
            try
            {
                var obj = JsonCodec.DeserializeObject(frameJson);
                return JsonCodec.GetString(obj, key);
            }
            catch
            {
                return null;
            }
        }

        private static bool TryReadFrameJsonDouble(string frameJson, string key, out double value)
        {
            value = 0.0;
            if (string.IsNullOrWhiteSpace(frameJson) || string.IsNullOrWhiteSpace(key))
                return false;
            try
            {
                var obj = JsonCodec.DeserializeObject(frameJson);
                if (obj != null && obj.TryGetValue(key, out var raw) && raw != null)
                {
                    value = Convert.ToDouble(raw, CultureInfo.InvariantCulture);
                    return !double.IsNaN(value) && !double.IsInfinity(value);
                }
            }
            catch { }
            return false;
        }

        internal static bool TryReadFrameJsonPoint2(string frameJson, string key, out double x, out double y)
        {
            x = 0.0;
            y = 0.0;
            if (string.IsNullOrWhiteSpace(frameJson) || string.IsNullOrWhiteSpace(key))
                return false;
            try
            {
                var obj = JsonCodec.DeserializeObject(frameJson);
                if (obj != null && obj.TryGetValue(key, out var raw))
                    return TryReadPoint2(raw, out x, out y);
            }
            catch { }
            return false;
        }

        private static bool TryReadFrameJsonDouble3(string frameJson, string key, out (double X, double Y, double Z) value)
        {
            value = default;
            if (string.IsNullOrWhiteSpace(frameJson) || string.IsNullOrWhiteSpace(key))
                return false;
            try
            {
                var obj = JsonCodec.DeserializeObject(frameJson);
                return TryReadDouble3(obj, key, out value);
            }
            catch
            {
                return false;
            }
        }

        private static bool TryReadDouble3(Dictionary<string, object> obj, string key, out (double X, double Y, double Z) val)
        {
            val = default;
            if (obj == null || !obj.TryGetValue(key, out var raw) || !(raw is IList<object> list) || list.Count != 3)
                return false;
            val = (
                Convert.ToDouble(list[0], CultureInfo.InvariantCulture),
                Convert.ToDouble(list[1], CultureInfo.InvariantCulture),
                Convert.ToDouble(list[2], CultureInfo.InvariantCulture));
            return true;
        }

        internal static bool TryReadPoint2(object raw, out double x, out double y)
        {
            x = 0.0;
            y = 0.0;
            if (!(raw is IList<object> list) || list.Count != 2)
                return false;
            x = Convert.ToDouble(list[0], CultureInfo.InvariantCulture);
            y = Convert.ToDouble(list[1], CultureInfo.InvariantCulture);
            return !double.IsNaN(x) && !double.IsInfinity(x) && !double.IsNaN(y) && !double.IsInfinity(y);
        }

        internal static FamilyInstance FindSheetTitleBlockInstance(Document doc, ViewSheet sheet)
        {
            if (doc == null || sheet == null || !sheet.IsValidObject)
                return null;

            return new FilteredElementCollector(doc, sheet.Id)
                .OfCategory(BuiltInCategory.OST_TitleBlocks)
                .WhereElementIsNotElementType()
                .OfType<FamilyInstance>()
                .FirstOrDefault(fi => fi != null && fi.IsValidObject);
        }

        internal static (double OriginXFt, double OriginYFt) ComputeSheetOriginFeet(Document doc, ViewSheet sheet, string frameJson = null)
        {
            var tb = FindSheetTitleBlockInstance(doc, sheet);
            if (tb != null)
            {
                var bb = tb.get_BoundingBox(sheet);
                if (bb != null)
                    return (bb.Min.X, bb.Min.Y);
            }
            if (TryReadFrameJsonPoint2(frameJson, "origin_ft", out double fx, out double fy))
                return (fx, fy);
            return (0.0, 0.0);
        }

        internal static DrawingViewFrame BuildDrawingViewFrame(View view, string kind, CoordContext ctx, string frameJson = null)
        {
            if (view == null)
                throw new ArgumentNullException(nameof(view));

            string normKind = (kind ?? string.Empty).Trim().ToLowerInvariant();
            if (string.IsNullOrEmpty(normKind))
            {
                if (view.ViewType == ViewType.FloorPlan) normKind = "floor_plan";
                else if (view.ViewType == ViewType.CeilingPlan) normKind = "ceiling_plan";
                else if (view.ViewType == ViewType.Section) normKind = "section";
                else if (view.ViewType == ViewType.Elevation) normKind = "elevation";
                else if (view.ViewType == ViewType.Detail) normKind = "detail";
                else if (view.ViewType == ViewType.DrawingSheet) normKind = "sheet";
                else normKind = "drafting";
            }

            var origin = view.Origin;
            var viewDir = view.ViewDirection;
            var rightDir = view.RightDirection;
            var upDir = view.UpDirection;

            var frame = new DrawingViewFrame
            {
                View = view,
                Kind = normKind,
                LevelElevFt = view.GenLevel != null ? view.GenLevel.ProjectElevation : ctx.OriginFeet.Z,
                ViewOriginFt = (origin.X, origin.Y, origin.Z),
                ViewDirUnit = viewDir.GetLength() > 1e-6 ? (viewDir.X, viewDir.Y, viewDir.Z) : (0.0, 0.0, 1.0),
                ViewRightUnit = rightDir.GetLength() > 1e-6 ? (rightDir.X, rightDir.Y, rightDir.Z) : (1.0, 0.0, 0.0),
                ViewUpUnit = upDir.GetLength() > 1e-6 ? (upDir.X, upDir.Y, upDir.Z) : (0.0, 1.0, 0.0),
                RightUnit = rightDir.GetLength() > 1e-6 ? (rightDir.X, rightDir.Y, rightDir.Z) : (1.0, 0.0, 0.0)
            };

            if (normKind == "detail")
            {
                string storedMode = TryReadFrameJsonString(frameJson, "coord_mode");
                if (string.Equals(storedMode, "plan", StringComparison.OrdinalIgnoreCase) ||
                    string.Equals(storedMode, "section", StringComparison.OrdinalIgnoreCase))
                {
                    frame.DetailCoordMode = storedMode.Trim().ToLowerInvariant();
                }
                else
                {
                    frame.DetailCoordMode = Math.Abs(frame.ViewDirUnit.Z) > 0.5 ? "plan" : "section";
                }

                if (frame.DetailCoordMode == "plan" && TryReadFrameJsonDouble(frameJson, "level_elev_ft", out double storedElev))
                    frame.LevelElevFt = storedElev;
            }

            if (normKind == "sheet" && view is ViewSheet sheet)
            {
                var (ox, oy) = ComputeSheetOriginFeet(view.Document, sheet, frameJson);
                frame.SheetOriginXFt = ox;
                frame.SheetOriginYFt = oy;
            }

            if (frame.IsSectionLike)
            {
                if (TryParseSectionFrameJson(frameJson, out var sw, out var ew, out var ru, out _))
                {
                    frame.StartWorldFt = sw;
                    frame.EndWorldFt = ew;
                    frame.RightUnit = ru;
                }
                else
                {
                    var cb = view.CropBox;
                    if (cb != null && cb.Transform != null)
                    {
                        var xf = cb.Transform;
                        var pStart = xf.OfPoint(new XYZ(cb.Min.X, 0.0, cb.Max.Z));
                        var pEnd = xf.OfPoint(new XYZ(cb.Max.X, 0.0, cb.Max.Z));
                        frame.StartWorldFt = (pStart.X, pStart.Y, ctx.OriginFeet.Z);
                        frame.EndWorldFt = (pEnd.X, pEnd.Y, ctx.OriginFeet.Z);
                        var bx = xf.BasisX;
                        double blen = bx.GetLength();
                        if (blen > 1e-9)
                            frame.RightUnit = (bx.X / blen, bx.Y / blen, 0.0);
                    }
                    else
                    {
                        frame.StartWorldFt = (origin.X, origin.Y, ctx.OriginFeet.Z);
                        frame.EndWorldFt = (origin.X + frame.ViewRightUnit.X, origin.Y + frame.ViewRightUnit.Y, ctx.OriginFeet.Z);
                    }
                }
            }

            return frame;
        }

        internal static ViewPlan TryFindSafeAdoptablePlanView(
            Document doc,
            Level level,
            ViewType expectedViewType,
            string requestedName,
            bool isPrimary,
            HashSet<long> alreadyClaimedViewIds)
        {
            if (!isPrimary || doc == null || level == null || string.IsNullOrWhiteSpace(requestedName))
                return null;

            var matches = new List<ViewPlan>();
            foreach (ViewPlan vp in new FilteredElementCollector(doc).OfClass(typeof(ViewPlan)))
            {
                if (vp == null || !vp.IsValidObject || vp.IsTemplate)
                    continue;
                if (vp.ViewType != expectedViewType)
                    continue;
                if (vp.GenLevel == null || vp.GenLevel.Id != level.Id)
                    continue;
                if (!string.Equals(vp.Name, requestedName.Trim(), StringComparison.OrdinalIgnoreCase))
                    continue;
                if (alreadyClaimedViewIds != null && alreadyClaimedViewIds.Contains(vp.Id.Value))
                    continue;
                if (ElementTracker.TryRead(vp) != null)
                    continue;
                matches.Add(vp);
            }

            return matches.Count == 1 ? matches[0] : null;
        }

        internal static bool HasUntrackedViewSpecificElements(Document doc, View view)
        {
            if (doc == null || view == null || !view.IsValidObject)
                return false;

            bool isSheet = view is ViewSheet;
            if (view is ViewSheet sheet)
            {
                var vpIds = sheet.GetAllViewports();
                if (vpIds != null)
                {
                    foreach (var vpId in vpIds)
                    {
                        var vp = doc.GetElement(vpId);
                        if (vp != null && vp.IsValidObject && ElementTracker.TryRead(vp) == null)
                            return true;
                    }
                }

                foreach (ScheduleSheetInstance ssi in new FilteredElementCollector(doc, sheet.Id).OfClass(typeof(ScheduleSheetInstance)))
                {
                    if (ssi == null || !ssi.IsValidObject || ssi.IsTitleblockRevisionSchedule)
                        continue;
                    if (ElementTracker.TryRead(ssi) == null)
                        return true;
                }
            }

            var collector = new FilteredElementCollector(doc, view.Id)
                .WhereElementIsNotElementType();

            foreach (Element e in collector)
            {
                if (e == null || !e.IsValidObject)
                    continue;
                if (e.Id == view.Id)
                    continue;
                if (!e.ViewSpecific || e.OwnerViewId != view.Id)
                    continue;
                if (e.Category == null)
                    continue;

                long catId = e.Category.Id.Value;
                if (catId == (long)BuiltInCategory.OST_Viewers ||
                    catId == (long)BuiltInCategory.OST_Cameras ||
                    catId == (long)BuiltInCategory.OST_SectionBox ||
                    catId == (long)BuiltInCategory.OST_CLines ||
                    catId == (long)BuiltInCategory.OST_WeakDims)
                    continue;

                if (isSheet && catId == (long)BuiltInCategory.OST_TitleBlocks)
                    continue;

                if (ElementTracker.TryRead(e) == null)
                    return true;
            }

            return false;
        }

        internal static DrawingViewApplyResult UpsertDrawingView(
            BimBuildContext b,
            Dictionary<string, object> viewObj,
            TrackRecord existingTrack,
            HashSet<long> claimedViewIds,
            string drawingsSourceId,
            string contentHash,
            Dictionary<string, DrawingViewFrame> viewFramesByKey = null)
        {
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string kind = (JsonCodec.GetString(viewObj, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (!IsSupportedDrawingViewKind(kind))
            {
                throw new BimmuxException(
                    "DRAWING_UNSUPPORTED",
                    $"Drawing view kind '{kind}' is not supported (supported: floor_plan, ceiling_plan, section, elevation, detail, drafting, sheet).",
                    hint: "Use one of the IR v0.4 drawing view kinds: floor_plan, ceiling_plan, section, elevation, detail, drafting, or sheet.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "kind");
            }

            var doc = b.Doc;
            View targetView = existingTrack?.Element as View;
            bool adopted = false;
            string action = "updated_in_place";
            string frameJson = null;

            if (targetView != null && (!targetView.IsValidObject || targetView.IsTemplate))
                targetView = null;

            if (targetView != null)
            {
                var priorMeta = ElementTracker.TryReadDrawingMeta(targetView);
                adopted = priorMeta?.Adopted == true;
                frameJson = priorMeta?.FrameJson;
            }
            else
            {
                // Try UniqueId adoption hint when present
                string uid = SyncEngine.ExtractAdoptionUniqueId(viewObj);
                if (!string.IsNullOrWhiteSpace(uid))
                {
                    Element byUid = doc.GetElement(uid);
                    if (byUid is View candidate && candidate.IsValidObject && !candidate.IsTemplate &&
                        !claimedViewIds.Contains(candidate.Id.Value) &&
                        IsRevitViewCompatibleWithKind(candidate, kind))
                    {
                        targetView = candidate;
                        var priorMeta = ElementTracker.TryReadDrawingMeta(candidate);
                        adopted = priorMeta?.Adopted == true || ElementTracker.TryRead(candidate) == null;
                        frameJson = priorMeta?.FrameJson;
                        action = adopted ? "adopted" : "updated_in_place";
                    }
                }
            }

            if (kind == "floor_plan" || kind == "ceiling_plan")
            {
                var expectedViewType = kind == "floor_plan" ? ViewType.FloorPlan : ViewType.CeilingPlan;
                var expectedViewFamily = kind == "floor_plan" ? ViewFamily.FloorPlan : ViewFamily.CeilingPlan;
                string name = JsonCodec.GetString(viewObj, "name", string.Empty)?.Trim() ?? string.Empty;
                string levelRef = JsonCodec.GetString(viewObj, "level", string.Empty);
                bool primary = JsonCodec.GetBool(viewObj, "primary", false);
                var level = ResolveLevel(b, levelRef, syncKey);

                if (targetView == null)
                {
                    var adoptable = TryFindSafeAdoptablePlanView(doc, level, expectedViewType, name, primary, claimedViewIds);
                    if (adoptable != null)
                    {
                        targetView = adoptable;
                        adopted = true;
                        action = "adopted";
                    }
                    else
                    {
                        var vft = FindViewFamilyType(doc, expectedViewFamily, syncKey);
                        targetView = ViewPlan.Create(doc, vft.Id, level.Id);
                        adopted = false;
                        action = "created";
                    }
                }

                // Never rename adopted views; explicit IR crop is applied in ApplyPlanViewProperties when provided.
                if (!adopted)
                {
                    if (!string.IsNullOrWhiteSpace(name) && !string.Equals(targetView.Name, name, StringComparison.Ordinal))
                        TrySetUniqueViewName(doc, targetView, name, syncKey, b.Warnings);
                }

                ApplyPlanViewProperties(b, targetView, viewObj, level, adopted, syncKey);

                string originOwner = adopted ? ElementTracker.OriginOwnerAdoptedNative : ElementTracker.OriginOwnerBimmuxCreated;
                ElementTracker.Write(targetView, syncKey, drawingsSourceId, contentHash, originOwner);
                ElementTracker.WriteDrawingMeta(targetView, adopted, frameJson);
                claimedViewIds.Add(targetView.Id.Value);

                var frame = BuildDrawingViewFrame(targetView, kind, b.Ctx, frameJson);
                return new DrawingViewApplyResult
                {
                    View = targetView,
                    Action = action,
                    Adopted = adopted,
                    FrameJson = frameJson,
                    Frame = frame
                };
            }

            switch (kind)
            {
                case "section":
                    return UpsertSectionView(b, viewObj, targetView, adopted, frameJson, claimedViewIds, drawingsSourceId, contentHash);
                case "elevation":
                    return UpsertElevationView(b, viewObj, targetView, adopted, frameJson, claimedViewIds, drawingsSourceId, contentHash, viewFramesByKey);
                case "detail":
                    return UpsertDetailView(b, viewObj, targetView, adopted, frameJson, claimedViewIds, drawingsSourceId, contentHash, viewFramesByKey);
                case "drafting":
                    return UpsertDraftingView(b, viewObj, targetView, adopted, claimedViewIds, drawingsSourceId, contentHash);
                case "sheet":
                    return UpsertSheetView(b, viewObj, targetView, adopted, frameJson, claimedViewIds, drawingsSourceId, contentHash);
                default:
                    throw new BimmuxException("DRAWING_UNSUPPORTED", $"Unsupported drawing view kind '{kind}'.", syncKey: syncKey, field: "kind");
            }
        }

        private static bool IsRevitViewCompatibleWithKind(View v, string kind)
        {
            if (v == null || v.IsTemplate) return false;
            switch (kind)
            {
                case "floor_plan": return v.ViewType == ViewType.FloorPlan;
                case "ceiling_plan": return v.ViewType == ViewType.CeilingPlan;
                case "section": return v.ViewType == ViewType.Section;
                case "elevation": return v.ViewType == ViewType.Elevation;
                case "detail":
                    return v.ViewType == ViewType.Detail ||
                           v.ViewType == ViewType.Section ||
                           v.ViewType == ViewType.FloorPlan ||
                           v.ViewType == ViewType.CeilingPlan ||
                           v.ViewType == ViewType.Elevation;
                case "drafting": return v.ViewType == ViewType.DraftingView;
                case "sheet": return v.ViewType == ViewType.DrawingSheet;
                default: return false;
            }
        }

        private static ViewFamilyType FindViewFamilyType(Document doc, ViewFamily viewFamily, string syncKey)
        {
            var vft = new FilteredElementCollector(doc)
                .OfClass(typeof(ViewFamilyType))
                .Cast<ViewFamilyType>()
                .FirstOrDefault(t => t.ViewFamily == viewFamily);

            if (vft == null)
            {
                throw new BimmuxException(
                    "MISSING_VIEW_FAMILY_TYPE",
                    $"Document has no ViewFamilyType for '{viewFamily}'.",
                    hint: "Open a project template that includes FloorPlan, CeilingPlan, and Section view family types.",
                    retryable: false,
                    syncKey: syncKey);
            }
            return vft;
        }

        private static void TrySetUniqueViewName(
            Document doc,
            View view,
            string desiredName,
            string syncKey,
            List<Dictionary<string, object>> warnings)
        {
            if (string.IsNullOrWhiteSpace(desiredName))
                return;

            var existingNames = new HashSet<string>(
                new FilteredElementCollector(doc)
                    .OfClass(typeof(View))
                    .Cast<View>()
                    .Where(v => v != null && v.IsValidObject && v.Id != view.Id && !v.IsTemplate)
                    .Select(v => v.Name ?? string.Empty),
                StringComparer.OrdinalIgnoreCase);

            string candidate = desiredName.Trim();
            if (!existingNames.Contains(candidate))
            {
                view.Name = candidate;
                return;
            }

            for (int suffix = 2; suffix <= 99; suffix++)
            {
                string alt = $"{candidate} ({suffix})";
                if (!existingNames.Contains(alt))
                {
                    view.Name = alt;
                    warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_VIEW_RENAMED",
                        ["sync_key"] = syncKey,
                        ["message"] = $"View name '{candidate}' was already in use; named '{alt}' instead."
                    });
                    return;
                }
            }
        }

        /// <summary>
        /// Pure-managed decision helper for plan view crop application:
        /// returns <c>false</c> when a View Template locks crop or when an adopted view has no explicit IR crop;
        /// returns <c>true</c> whenever IR explicitly provides crop bounds (including on adopted plan views!)
        /// or for non-adopted views where <c>crop: null</c> may deactivate cropping.
        /// </summary>
        internal static bool ShouldApplyPlanCrop(bool adopted, bool hasExplicitCrop, bool hasViewTemplate)
        {
            if (hasViewTemplate)
                return false;
            if (adopted && !hasExplicitCrop)
                return false;
            return true;
        }

        internal static bool TryReadPlanCropBounds(
            object cropObj,
            out double u0,
            out double v0,
            out double u1,
            out double v1)
        {
            u0 = v0 = u1 = v1 = 0.0;
            if (cropObj == null)
                return false;

            if (cropObj is IList<object> bbox && bbox.Count == 2 &&
                TryReadPoint2(bbox[0], out u0, out v0) &&
                TryReadPoint2(bbox[1], out u1, out v1))
            {
                return true;
            }

            if (cropObj is Dictionary<string, object> dict &&
                dict.TryGetValue("min", out var minRaw) && TryReadPoint2(minRaw, out u0, out v0) &&
                dict.TryGetValue("max", out var maxRaw) && TryReadPoint2(maxRaw, out u1, out v1))
            {
                return true;
            }

            return false;
        }

        private static void ApplyPlanViewProperties(
            BimBuildContext b,
            View view,
            Dictionary<string, object> viewObj,
            Level level,
            bool adopted,
            string syncKey)
        {
            bool hasTemplate = view.ViewTemplateId != null && view.ViewTemplateId != ElementId.InvalidElementId;
            if (hasTemplate)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "VIEW_TEMPLATE_LOCKED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"View '{view.Name}' has an assigned View Template; skipped template-controlled properties (scale/crop)."
                });
                return;
            }

            if (viewObj.TryGetValue("scale", out var scaleObj) && scaleObj != null)
            {
                int scaleInt = Math.Max(1, (int)Math.Round(Convert.ToDouble(scaleObj, CultureInfo.InvariantCulture)));
                if (view.Scale != scaleInt)
                    view.Scale = scaleInt;
            }

            double u0 = 0.0, v0 = 0.0, u1 = 0.0, v1 = 0.0;
            bool hasCropKey = viewObj.TryGetValue("crop", out var cropObj);
            bool hasExplicitCrop = hasCropKey && TryReadPlanCropBounds(cropObj, out u0, out v0, out u1, out v1);

            if (!ShouldApplyPlanCrop(adopted, hasExplicitCrop, hasTemplate))
                return;

            if (hasExplicitCrop)
            {
                view.CropBoxActive = true;
                var corners = ViewCoordProjector.PlanCropCornersWorldFeet(
                    u0, v0, u1, v1,
                    b.Ctx.ToFeetFactor, b.Ctx.OriginFeet.X, b.Ctx.OriginFeet.Y,
                    b.Ctx.RotationRad, level.ProjectElevation);

                var csm = view.GetCropRegionShapeManager();
                if (csm != null && csm.CanHaveShape)
                {
                    var loop = new CurveLoop();
                    for (int i = 0; i < 4; i++)
                    {
                        var a = corners[i];
                        var c = corners[(i + 1) % 4];
                        loop.Append(Line.CreateBound(new XYZ(a.X, a.Y, a.Z), new XYZ(c.X, c.Y, c.Z)));
                    }
                    csm.SetCropShape(loop);
                }
                else
                {
                    var cb = view.CropBox;
                    double minX = corners.Min(p => p.X);
                    double maxX = corners.Max(p => p.X);
                    double minY = corners.Min(p => p.Y);
                    double maxY = corners.Max(p => p.Y);
                    cb.Min = new XYZ(minX, minY, cb.Min.Z);
                    cb.Max = new XYZ(maxX, maxY, cb.Max.Z);
                    view.CropBox = cb;
                }
            }
            else if (hasCropKey && cropObj == null)
            {
                if (view.CropBoxActive)
                    view.CropBoxActive = false;
            }

            if (viewObj.TryGetValue("crop_visible", out var cvObj) && cvObj != null)
            {
                bool cropVis = Convert.ToBoolean(cvObj, CultureInfo.InvariantCulture);
                if (view.CropBoxVisible != cropVis)
                    view.CropBoxVisible = cropVis;
            }
        }

        private static (double ZMinIr, double ZMaxIr) ComputeFallbackSectionZRangeIr(Document doc, CoordContext ctx)
        {
            double padIr = 1000.0 * ViewCoordProjector.FeetPerMm / ctx.ToFeetFactor;
            double? minZFt = null;
            double? maxZFt = null;

            foreach (Level lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)))
            {
                double z = lvl.ProjectElevation;
                if (!minZFt.HasValue || z < minZFt.Value) minZFt = z;
                if (!maxZFt.HasValue || z > maxZFt.Value) maxZFt = z;
            }

            if (minZFt.HasValue && maxZFt.HasValue)
            {
                double lo = (minZFt.Value - ctx.OriginFeet.Z) / ctx.ToFeetFactor - padIr;
                double hi = (maxZFt.Value - ctx.OriginFeet.Z) / ctx.ToFeetFactor + (4000.0 * ViewCoordProjector.FeetPerMm / ctx.ToFeetFactor);
                if (hi <= lo + padIr) hi = lo + 4.0 * padIr;
                return (lo, hi);
            }

            return (-padIr, 10.0 * padIr);
        }

        private static DrawingViewApplyResult UpsertSectionView(
            BimBuildContext b,
            Dictionary<string, object> viewObj,
            View existingView,
            bool adopted,
            string priorFrameJson,
            HashSet<long> claimedViewIds,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string name = JsonCodec.GetString(viewObj, "name", string.Empty)?.Trim() ?? string.Empty;
            string number = JsonCodec.GetString(viewObj, "number");

            var lineObj = JsonCodec.FindObject(viewObj, "line");
            if (lineObj == null ||
                !lineObj.TryGetValue("start", out var sRaw) || !TryReadPoint2(sRaw, out double sx, out double sy) ||
                !lineObj.TryGetValue("end", out var eRaw) || !TryReadPoint2(eRaw, out double ex, out double ey))
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"Section '{syncKey}' requires valid line.start and line.end 2D points.",
                    syncKey: syncKey,
                    field: "line");
            }

            double nearIr = 0.0;
            if (viewObj.TryGetValue("near", out var nearObj) && nearObj != null)
                nearIr = Convert.ToDouble(nearObj, CultureInfo.InvariantCulture);

            bool hasFar = viewObj.TryGetValue("far", out var farObj) && farObj != null;
            double lenIr = Math.Sqrt((ex - sx) * (ex - sx) + (ey - sy) * (ey - sy));
            double defaultFarIr = Math.Max(100000.0 * ViewCoordProjector.FeetPerMm / b.Ctx.ToFeetFactor, lenIr * 2.0);
            double farIr = hasFar ? Convert.ToDouble(farObj, CultureInfo.InvariantCulture) : (nearIr + defaultFarIr);

            double zMinIr = 0.0, zMaxIr = 0.0;
            bool hasZRange = viewObj.TryGetValue("z_range", out var zrObj) && zrObj != null &&
                             TryReadPoint2(zrObj, out zMinIr, out zMaxIr);
            if (!hasZRange)
            {
                var fb = ComputeFallbackSectionZRangeIr(doc, b.Ctx);
                zMinIr = fb.ZMinIr;
                zMaxIr = fb.ZMaxIr;
            }

            var box = ViewCoordProjector.ComputeSectionBox(
                sx, sy, ex, ey,
                nearIr, farIr, zMinIr, zMaxIr,
                b.Ctx.ToFeetFactor,
                b.Ctx.OriginFeet.X, b.Ctx.OriginFeet.Y, b.Ctx.OriginFeet.Z,
                b.Ctx.RotationRad);

            string newFrameJson = SerializeSectionFrameJson(box, nearIr);
            string action = "updated_in_place";
            ViewSection targetSection = existingView as ViewSection;

            // Check whether existing section's cut plane and orientation still match within tolerance
            bool needsRecreate = false;
            if (targetSection != null)
            {
                var expectedDir = new XYZ(box.BasisZ.X, box.BasisZ.Y, box.BasisZ.Z);
                var expectedRight = new XYZ(box.BasisX.X, box.BasisX.Y, box.BasisX.Z);
                var expectedCut = new XYZ(box.CutPlaneOriginFeet.X, box.CutPlaneOriginFeet.Y, box.CutPlaneOriginFeet.Z);
                double dirDot = targetSection.ViewDirection.DotProduct(expectedDir);
                double rightDot = targetSection.RightDirection.DotProduct(expectedRight);
                double planeShiftFt = Math.Abs((targetSection.Origin - expectedCut).DotProduct(expectedDir));
                if (dirDot < 0.999 || rightDot < 0.999 || planeShiftFt > 1.0 * ViewCoordProjector.FeetPerMm)
                {
                    if (adopted)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawings",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_VIEW_KEPT",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Adopted section '{targetSection.Name}' cut plane differs from IR; keeping adopted view in place."
                        });
                    }
                    else
                    {
                        needsRecreate = true;
                    }
                }
            }

            if (needsRecreate && targetSection != null)
            {
                doc.Delete(targetSection.Id);
                targetSection = null;
                action = "recreated";
            }

            if (targetSection == null)
            {
                // ViewSection.CreateSection expects BasisZ = lookDir (into model, Min.Z = near, Max.Z = far)
                // and BasisX = -Right, then exposes the created ViewSection in canonical viewer-facing
                // coordinates (Right, Up, -lookDir).
                var createXf = Transform.Identity;
                createXf.Origin = new XYZ(box.OriginFeet.X, box.OriginFeet.Y, box.OriginFeet.Z);
                createXf.BasisX = new XYZ(box.CreateBasisX.X, box.CreateBasisX.Y, box.CreateBasisX.Z);
                createXf.BasisY = new XYZ(box.CreateBasisY.X, box.CreateBasisY.Y, box.CreateBasisY.Z);
                createXf.BasisZ = new XYZ(box.CreateBasisZ.X, box.CreateBasisZ.Y, box.CreateBasisZ.Z);

                var createBbox = new BoundingBoxXYZ
                {
                    Transform = createXf,
                    Min = new XYZ(box.CreateMinFeet.X, box.CreateMinFeet.Y, box.CreateMinFeet.Z),
                    Max = new XYZ(box.CreateMaxFeet.X, box.CreateMaxFeet.Y, box.CreateMaxFeet.Z)
                };

                var vft = FindViewFamilyType(doc, ViewFamily.Section, syncKey);
                targetSection = ViewSection.CreateSection(doc, vft.Id, createBbox);
                doc.Regenerate();

                // Read-back verification per spec section 3
                var expectedDir = new XYZ(box.BasisZ.X, box.BasisZ.Y, box.BasisZ.Z);
                var expectedRight = new XYZ(box.BasisX.X, box.BasisX.Y, box.BasisX.Z);
                var expectedCut = new XYZ(box.CutPlaneOriginFeet.X, box.CutPlaneOriginFeet.Y, box.CutPlaneOriginFeet.Z);
                double dirDot = targetSection.ViewDirection.DotProduct(expectedDir);
                double rightDot = targetSection.RightDirection.DotProduct(expectedRight);
                double cutShiftFt = Math.Abs((targetSection.Origin - expectedCut).DotProduct(expectedDir));
                if (dirDot < 0.999 || rightDot < 0.999 || cutShiftFt > 2.0 * ViewCoordProjector.FeetPerMm)
                {
                    throw new BimmuxException(
                        "DRAWING_SECTION_VERIFY_FAILED",
                        $"Created section '{syncKey}' read-back failed (dirDot={dirDot:F5}, rightDot={rightDot:F5}, cutShiftMm={cutShiftFt * 304.8:F2}).",
                        hint: "Verify section line endpoints and near/far clipping distances.",
                        retryable: false,
                        syncKey: syncKey);
                }

                adopted = false;
                if (action != "recreated")
                    action = "created";
            }

            bool hasTemplate = targetSection.ViewTemplateId != null && targetSection.ViewTemplateId != ElementId.InvalidElementId;
            if (!adopted)
            {
                if (!string.IsNullOrWhiteSpace(name) && !string.Equals(targetSection.Name, name, StringComparison.Ordinal))
                    TrySetUniqueViewName(doc, targetSection, name, syncKey, b.Warnings);

                if (!string.IsNullOrWhiteSpace(number))
                {
                    var detNumParam = targetSection.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER);
                    if (detNumParam != null && !detNumParam.IsReadOnly)
                        detNumParam.Set(number.Trim());
                }
            }

            if (hasTemplate)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "VIEW_TEMPLATE_LOCKED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Section '{targetSection.Name}' has an assigned View Template; skipped template-controlled properties (scale/crop/clip)."
                });
            }
            else
            {
                if (viewObj.TryGetValue("scale", out var scaleObj) && scaleObj != null)
                {
                    int scaleInt = Math.Max(1, (int)Math.Round(Convert.ToDouble(scaleObj, CultureInfo.InvariantCulture)));
                    if (targetSection.Scale != scaleInt)
                        targetSection.Scale = scaleInt;
                }

                if (!adopted)
                {
                    if (action == "updated_in_place")
                    {
                        var currentCrop = targetSection.CropBox;
                        if (currentCrop != null && currentCrop.Transform != null)
                        {
                            var curXf = currentCrop.Transform;
                            var (reMin, reMax) = ViewCoordProjector.ReexpressBoxBoundsIntoExistingFrame(
                                box.OriginFeet, box.BasisX, box.BasisY, box.BasisZ, box.MinFeet, box.MaxFeet,
                                (curXf.Origin.X, curXf.Origin.Y, curXf.Origin.Z),
                                (curXf.BasisX.X, curXf.BasisX.Y, curXf.BasisX.Z),
                                (curXf.BasisY.X, curXf.BasisY.Y, curXf.BasisY.Z),
                                (curXf.BasisZ.X, curXf.BasisZ.Y, curXf.BasisZ.Z));
                            currentCrop.Min = new XYZ(reMin.X, reMin.Y, reMin.Z);
                            currentCrop.Max = new XYZ(reMax.X, reMax.Y, reMax.Z);
                            targetSection.CropBox = currentCrop;
                        }
                        else
                        {
                            var canonicalXf = Transform.Identity;
                            canonicalXf.Origin = new XYZ(box.OriginFeet.X, box.OriginFeet.Y, box.OriginFeet.Z);
                            canonicalXf.BasisX = new XYZ(box.BasisX.X, box.BasisX.Y, box.BasisX.Z);
                            canonicalXf.BasisY = new XYZ(box.BasisY.X, box.BasisY.Y, box.BasisY.Z);
                            canonicalXf.BasisZ = new XYZ(box.BasisZ.X, box.BasisZ.Y, box.BasisZ.Z);
                            targetSection.CropBox = new BoundingBoxXYZ
                            {
                                Transform = canonicalXf,
                                Min = new XYZ(box.MinFeet.X, box.MinFeet.Y, box.MinFeet.Z),
                                Max = new XYZ(box.MaxFeet.X, box.MaxFeet.Y, box.MaxFeet.Z)
                            };
                        }
                    }

                    var farClipParam = targetSection.get_Parameter(BuiltInParameter.VIEWER_BOUND_FAR_CLIPPING);
                    if (farClipParam != null && !farClipParam.IsReadOnly)
                    {
                        int wantClip = hasFar ? 1 : 0;
                        if (farClipParam.AsInteger() != wantClip)
                        {
                            farClipParam.Set(wantClip);
                            if (hasFar)
                                doc.Regenerate();
                        }
                    }

                    if (hasFar)
                    {
                        var farOffsetParam = targetSection.get_Parameter(BuiltInParameter.VIEWER_BOUND_OFFSET_FAR);
                        if (farOffsetParam != null && !farOffsetParam.IsReadOnly)
                        {
                            var secOrig = targetSection.Origin;
                            double fallbackDepthFt = (farIr - nearIr) * b.Ctx.ToFeetFactor;
                            double offsetFt = ViewCoordProjector.ComputeRevitFarClipOffsetFeet(
                                box.StartWorldFeet,
                                box.LookDirection,
                                (secOrig.X, secOrig.Y, secOrig.Z),
                                farIr * b.Ctx.ToFeetFactor,
                                fallbackDepthFt);
                            if (offsetFt > 1e-4)
                                farOffsetParam.Set(offsetFt);
                        }
                    }

                    targetSection.CropBoxActive = hasZRange;

                    if (viewObj.TryGetValue("crop_visible", out var cvObj) && cvObj != null)
                    {
                        bool cropVis = Convert.ToBoolean(cvObj, CultureInfo.InvariantCulture);
                        if (targetSection.CropBoxVisible != cropVis)
                            targetSection.CropBoxVisible = cropVis;
                    }
                }
            }

            string storedFrameJson = adopted && !string.IsNullOrWhiteSpace(priorFrameJson) ? priorFrameJson : newFrameJson;
            string originOwner = adopted ? ElementTracker.OriginOwnerAdoptedNative : ElementTracker.OriginOwnerBimmuxCreated;
            ElementTracker.Write(targetSection, syncKey, drawingsSourceId, contentHash, originOwner);
            ElementTracker.WriteDrawingMeta(targetSection, adopted, storedFrameJson);
            claimedViewIds.Add(targetSection.Id.Value);

            var frame = BuildDrawingViewFrame(targetSection, "section", b.Ctx, storedFrameJson);
            return new DrawingViewApplyResult
            {
                View = targetSection,
                Action = action,
                Adopted = adopted,
                FrameJson = storedFrameJson,
                Frame = frame
            };
        }

        // ------------------------------------------------------------------
        // Phase 2b Views: elevation, detail, drafting, sheet
        // ------------------------------------------------------------------

        internal static void TryDeleteEmptyElevationMarker(Document doc, string frameJson)
        {
            if (doc == null || !TryReadFrameJsonLong(frameJson, "marker_id", out long markerId) || markerId <= 0)
                return;
            try
            {
                var marker = doc.GetElement(new ElementId(markerId)) as ElevationMarker;
                if (marker != null && marker.IsValidObject && marker.CurrentViewCount == 0)
                    doc.Delete(marker.Id);
            }
            catch
            {
                // Best-effort cleanup of empty ElevationMarker
            }
        }

        private static ViewPlan ResolveHostPlanForElevation(
            Document doc,
            string hostViewKey,
            Dictionary<string, DrawingViewFrame> viewFramesByKey,
            string syncKey)
        {
            if (!string.IsNullOrWhiteSpace(hostViewKey))
            {
                string key = hostViewKey.Trim();
                if (viewFramesByKey != null &&
                    viewFramesByKey.TryGetValue(key, out var hostFrame) &&
                    hostFrame?.View is ViewPlan vp &&
                    vp.IsValidObject && !vp.IsTemplate)
                {
                    return vp;
                }

                throw new BimmuxException(
                    "DRAWING_VIEW_MISSING",
                    $"Elevation '{syncKey}' references missing or non-plan host_view_key '{key}'.",
                    hint: "Define the host floor_plan or ceiling_plan view in drawings.views[] before referencing it from an elevation.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "host_view_key");
            }

            // Fall back to the first non-template FloorPlan (preferring lowest level elevation), then any ViewPlan
            var plans = new FilteredElementCollector(doc)
                .OfClass(typeof(ViewPlan))
                .Cast<ViewPlan>()
                .Where(vp => vp != null && vp.IsValidObject && !vp.IsTemplate)
                .ToList();

            var floorPlan = plans
                .Where(vp => vp.ViewType == ViewType.FloorPlan)
                .OrderBy(vp => vp.GenLevel != null ? vp.GenLevel.ProjectElevation : double.MaxValue)
                .ThenBy(vp => vp.Id.Value)
                .FirstOrDefault();

            if (floorPlan != null)
                return floorPlan;

            var anyPlan = plans.OrderBy(vp => vp.Id.Value).FirstOrDefault();
            if (anyPlan != null)
                return anyPlan;

            throw new BimmuxException(
                "DRAWING_VIEW_MISSING",
                $"Elevation '{syncKey}' requires a host ViewPlan in the document, but none were found.",
                hint: "Add a floor_plan view in drawings.views[] or ensure the Revit document contains at least one plan view.",
                retryable: false,
                syncKey: syncKey,
                field: "host_view_key");
        }

        private static DrawingViewApplyResult UpsertElevationView(
            BimBuildContext b,
            Dictionary<string, object> viewObj,
            View existingView,
            bool adopted,
            string priorFrameJson,
            HashSet<long> claimedViewIds,
            string drawingsSourceId,
            string contentHash,
            Dictionary<string, DrawingViewFrame> viewFramesByKey)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string name = JsonCodec.GetString(viewObj, "name", string.Empty)?.Trim() ?? string.Empty;
            string number = JsonCodec.GetString(viewObj, "number");
            string hostViewKey = JsonCodec.GetString(viewObj, "host_view_key");

            var lineObj = JsonCodec.FindObject(viewObj, "line");
            if (lineObj == null ||
                !lineObj.TryGetValue("start", out var sRaw) || !TryReadPoint2(sRaw, out double sx, out double sy) ||
                !lineObj.TryGetValue("end", out var eRaw) || !TryReadPoint2(eRaw, out double ex, out double ey))
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"Elevation '{syncKey}' requires valid line.start and line.end 2D points.",
                    syncKey: syncKey,
                    field: "line");
            }

            double nearIr = 0.0;
            if (viewObj.TryGetValue("near", out var nearObj) && nearObj != null)
                nearIr = Convert.ToDouble(nearObj, CultureInfo.InvariantCulture);

            bool hasFar = viewObj.TryGetValue("far", out var farObj) && farObj != null;
            double lenIr = Math.Sqrt((ex - sx) * (ex - sx) + (ey - sy) * (ey - sy));
            double defaultFarIr = Math.Max(100000.0 * ViewCoordProjector.FeetPerMm / b.Ctx.ToFeetFactor, lenIr * 2.0);
            double farIr = hasFar ? Convert.ToDouble(farObj, CultureInfo.InvariantCulture) : (nearIr + defaultFarIr);

            double zMinIr = 0.0, zMaxIr = 0.0;
            bool hasZRange = viewObj.TryGetValue("z_range", out var zrObj) && zrObj != null &&
                             TryReadPoint2(zrObj, out zMinIr, out zMaxIr);
            if (!hasZRange)
            {
                var fb = ComputeFallbackSectionZRangeIr(doc, b.Ctx);
                zMinIr = fb.ZMinIr;
                zMaxIr = fb.ZMaxIr;
            }

            var box = ViewCoordProjector.ComputeSectionBox(
                sx, sy, ex, ey,
                nearIr, farIr, zMinIr, zMaxIr,
                b.Ctx.ToFeetFactor,
                b.Ctx.OriginFeet.X, b.Ctx.OriginFeet.Y, b.Ctx.OriginFeet.Z,
                b.Ctx.RotationRad);

            var expectedDir = new XYZ(box.BasisZ.X, box.BasisZ.Y, box.BasisZ.Z);
            var expectedRight = new XYZ(box.BasisX.X, box.BasisX.Y, box.BasisX.Z);

            double markX = 0.0, markY = 0.0;
            bool hasExplicitMark = viewObj.TryGetValue("mark", out var markRaw) && markRaw != null &&
                                   TryReadPoint2(markRaw, out markX, out markY);
            (double X, double Y)? newMarkWorldFt = null;
            if (hasExplicitMark)
            {
                var mp = ViewCoordProjector.PlanToWorldFeet(
                    markX, markY, b.Ctx.ToFeetFactor, b.Ctx.OriginFeet.X, b.Ctx.OriginFeet.Y, b.Ctx.RotationRad, b.Ctx.OriginFeet.Z);
                newMarkWorldFt = (mp.X, mp.Y);
            }

            string action = "updated_in_place";
            ViewSection targetElev = existingView as ViewSection;
            long? markerId = TryReadFrameJsonLong(priorFrameJson, "marker_id", out long existingMarkerId)
                ? (long?)existingMarkerId
                : null;
            string resolvedHostViewKey = !string.IsNullOrWhiteSpace(hostViewKey)
                ? hostViewKey.Trim()
                : TryReadFrameJsonString(priorFrameJson, "host_view_key");
            long? resolvedHostViewId = TryReadFrameJsonLong(priorFrameJson, "host_view_id", out long existingHostId)
                ? (long?)existingHostId
                : null;

            bool needsRecreate = false;
            if (targetElev != null)
            {
                (double X, double Y, double Z)? priorCutOriginFt = null;
                if (TryReadFrameJsonDouble3(priorFrameJson, "cut_origin_ft", out var parsedCut))
                {
                    priorCutOriginFt = parsedCut;
                }
                else if (TryParseSectionFrameJson(priorFrameJson, out var priorStart, out var priorEnd, out var priorRight, out double priorNearIr))
                {
                    double priorNearFt = priorNearIr * b.Ctx.ToFeetFactor;
                    double priorLookX = -priorRight.Y;
                    double priorLookY = priorRight.X;
                    priorCutOriginFt = (
                        0.5 * (priorStart.X + priorEnd.X) + priorNearFt * priorLookX,
                        0.5 * (priorStart.Y + priorEnd.Y) + priorNearFt * priorLookY,
                        priorStart.Z);
                }

                (double X, double Y)? priorMarkWorldFt = TryReadFrameJsonPoint2(priorFrameJson, "mark_ft", out double pmx, out double pmy)
                    ? ((double X, double Y)?)(pmx, pmy)
                    : null;

                var liveDir = targetElev.ViewDirection;
                var liveRight = targetElev.RightDirection;
                if (ViewCoordProjector.ShouldRecreateElevationView(
                    (liveDir.X, liveDir.Y, liveDir.Z),
                    (liveRight.X, liveRight.Y, liveRight.Z),
                    box.BasisZ,
                    box.BasisX,
                    priorCutOriginFt,
                    box.CutPlaneOriginFeet,
                    priorMarkWorldFt,
                    newMarkWorldFt))
                {
                    if (adopted)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawings",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_VIEW_KEPT",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Adopted elevation '{targetElev.Name}' orientation/plane differs from IR; keeping adopted view in place."
                        });
                    }
                    else
                    {
                        needsRecreate = true;
                    }
                }
            }

            if (needsRecreate && targetElev != null)
            {
                doc.Delete(targetElev.Id);
                doc.Regenerate();
                TryDeleteEmptyElevationMarker(doc, priorFrameJson);
                targetElev = null;
                markerId = null;
                action = "recreated";
            }

            if (targetElev == null)
            {
                var hostPlan = ResolveHostPlanForElevation(doc, hostViewKey, viewFramesByKey, syncKey);
                resolvedHostViewId = hostPlan.Id.Value;
                if (string.IsNullOrWhiteSpace(resolvedHostViewKey))
                {
                    var hostTrack = ElementTracker.TryRead(hostPlan);
                    if (!string.IsNullOrWhiteSpace(hostTrack?.SyncKey))
                        resolvedHostViewKey = hostTrack.SyncKey.Trim();
                }
                double hostZFt = hostPlan.GenLevel != null ? hostPlan.GenLevel.ProjectElevation : b.Ctx.OriginFeet.Z;

                XYZ markerPos;
                if (hasExplicitMark)
                {
                    var mp = ViewCoordProjector.PlanToWorldFeet(
                        markX, markY, b.Ctx.ToFeetFactor, b.Ctx.OriginFeet.X, b.Ctx.OriginFeet.Y, b.Ctx.RotationRad, hostZFt);
                    markerPos = new XYZ(mp.X, mp.Y, mp.Z);
                }
                else
                {
                    markerPos = new XYZ(box.CutPlaneOriginFeet.X, box.CutPlaneOriginFeet.Y, hostZFt);
                }

                int initScale = viewObj.TryGetValue("scale", out var initScaleObj) && initScaleObj != null
                    ? Math.Max(1, (int)Math.Round(Convert.ToDouble(initScaleObj, CultureInfo.InvariantCulture)))
                    : 100;

                var elevVft = FindViewFamilyType(doc, ViewFamily.Elevation, syncKey);
                var marker = ElevationMarker.CreateElevationMarker(doc, elevVft.Id, markerPos, initScale);
                targetElev = marker.CreateElevation(doc, hostPlan.Id, 0);
                doc.Regenerate();

                // Compute exact signed rotation delta from actual initial ViewDirection to expectedDir (-lookDir)
                var curDir = targetElev.ViewDirection;
                double rotRad = ViewCoordProjector.ComputeElevationMarkerRotationRad(
                    (curDir.X, curDir.Y, curDir.Z),
                    box.BasisZ);
                if (Math.Abs(rotRad) > 1e-6)
                {
                    var rotAxis = Line.CreateBound(markerPos, markerPos + XYZ.BasisZ);
                    ElementTransformUtils.RotateElement(doc, marker.Id, rotAxis, rotRad);
                    doc.Regenerate();
                }

                double dirDot = targetElev.ViewDirection.DotProduct(expectedDir);
                double rightDot = targetElev.RightDirection.DotProduct(expectedRight);
                if (dirDot < 0.999 || rightDot < 0.999)
                {
                    throw new BimmuxException(
                        "DRAWING_ELEVATION_VERIFY_FAILED",
                        $"Created elevation '{syncKey}' read-back failed (dirDot={dirDot:F5}, rightDot={rightDot:F5}).",
                        hint: "Verify elevation line endpoints and host plan view.",
                        retryable: false,
                        syncKey: syncKey);
                }

                markerId = marker.Id.Value;
                adopted = false;
                if (action != "recreated")
                    action = "created";
            }

            bool hasTemplate = targetElev.ViewTemplateId != null && targetElev.ViewTemplateId != ElementId.InvalidElementId;
            if (!adopted)
            {
                if (!string.IsNullOrWhiteSpace(name) && !string.Equals(targetElev.Name, name, StringComparison.Ordinal))
                    TrySetUniqueViewName(doc, targetElev, name, syncKey, b.Warnings);

                if (!string.IsNullOrWhiteSpace(number))
                {
                    var detNumParam = targetElev.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER);
                    if (detNumParam != null && !detNumParam.IsReadOnly)
                        detNumParam.Set(number.Trim());
                }
            }

            if (hasTemplate)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "VIEW_TEMPLATE_LOCKED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Elevation '{targetElev.Name}' has an assigned View Template; skipped template-controlled properties (scale/crop/clip)."
                });
            }
            else
            {
                if (viewObj.TryGetValue("scale", out var scaleObj) && scaleObj != null)
                {
                    int scaleInt = Math.Max(1, (int)Math.Round(Convert.ToDouble(scaleObj, CultureInfo.InvariantCulture)));
                    if (targetElev.Scale != scaleInt)
                        targetElev.Scale = scaleInt;
                }

                if (!adopted)
                {
                    targetElev.CropBoxActive = true;
                    var currentCrop = targetElev.CropBox;
                    if (currentCrop != null && currentCrop.Transform != null)
                    {
                        var curXf = currentCrop.Transform;
                        var (reMin, reMax) = ViewCoordProjector.ReexpressBoxBoundsIntoExistingFrame(
                            box.OriginFeet, box.BasisX, box.BasisY, box.BasisZ, box.MinFeet, box.MaxFeet,
                            (curXf.Origin.X, curXf.Origin.Y, curXf.Origin.Z),
                            (curXf.BasisX.X, curXf.BasisX.Y, curXf.BasisX.Z),
                            (curXf.BasisY.X, curXf.BasisY.Y, curXf.BasisY.Z),
                            (curXf.BasisZ.X, curXf.BasisZ.Y, curXf.BasisZ.Z));
                        currentCrop.Min = new XYZ(reMin.X, reMin.Y, reMin.Z);
                        currentCrop.Max = new XYZ(reMax.X, reMax.Y, reMax.Z);
                        targetElev.CropBox = currentCrop;
                    }

                    var farClipParam = targetElev.get_Parameter(BuiltInParameter.VIEWER_BOUND_FAR_CLIPPING);
                    if (farClipParam != null && !farClipParam.IsReadOnly)
                    {
                        int wantClip = hasFar ? 1 : 0;
                        if (farClipParam.AsInteger() != wantClip)
                        {
                            farClipParam.Set(wantClip);
                            if (hasFar)
                                doc.Regenerate();
                        }
                    }

                    if (hasFar)
                    {
                        var farOffsetParam = targetElev.get_Parameter(BuiltInParameter.VIEWER_BOUND_OFFSET_FAR);
                        if (farOffsetParam != null && !farOffsetParam.IsReadOnly)
                        {
                            var elevOrig = targetElev.Origin;
                            double fallbackDepthFt = (farIr - nearIr) * b.Ctx.ToFeetFactor;
                            double offsetFt = ViewCoordProjector.ComputeRevitFarClipOffsetFeet(
                                box.StartWorldFeet,
                                box.LookDirection,
                                (elevOrig.X, elevOrig.Y, elevOrig.Z),
                                farIr * b.Ctx.ToFeetFactor,
                                fallbackDepthFt);
                            if (offsetFt > 1e-4)
                                farOffsetParam.Set(offsetFt);
                        }
                    }

                    if (viewObj.TryGetValue("crop_visible", out var cvObj) && cvObj != null)
                    {
                        bool cropVis = Convert.ToBoolean(cvObj, CultureInfo.InvariantCulture);
                        if (targetElev.CropBoxVisible != cropVis)
                            targetElev.CropBoxVisible = cropVis;
                    }
                }
            }

            string newFrameJson = SerializeSectionFrameJson(
                box,
                nearIr,
                kind: "elevation",
                markerId: markerId,
                markWorldFt: newMarkWorldFt,
                hostViewKey: resolvedHostViewKey,
                hostViewId: resolvedHostViewId);
            string storedFrameJson = adopted && !string.IsNullOrWhiteSpace(priorFrameJson) ? priorFrameJson : newFrameJson;
            string originOwner = adopted ? ElementTracker.OriginOwnerAdoptedNative : ElementTracker.OriginOwnerBimmuxCreated;
            ElementTracker.Write(targetElev, syncKey, drawingsSourceId, contentHash, originOwner);
            ElementTracker.WriteDrawingMeta(targetElev, adopted, storedFrameJson);
            claimedViewIds.Add(targetElev.Id.Value);

            var frame = BuildDrawingViewFrame(targetElev, "elevation", b.Ctx, storedFrameJson);
            return new DrawingViewApplyResult
            {
                View = targetElev,
                Action = action,
                Adopted = adopted,
                FrameJson = storedFrameJson,
                Frame = frame
            };
        }

        private static List<QaCalloutObstacleInfo> CollectParentViewCalloutObstaclesIr(
            Document doc,
            DrawingViewFrame parentFrame,
            CoordContext ctx)
        {
            var obstacles = new List<QaCalloutObstacleInfo>();
            View parentView = parentFrame?.View;
            if (doc == null || parentView == null || !parentView.IsValidObject || ctx == null)
                return obstacles;

            Rect2D? ProjectBBoxIr(BoundingBoxXYZ bb)
            {
                if (bb == null || bb.Min == null || bb.Max == null)
                    return null;
                double minU = double.PositiveInfinity, minV = double.PositiveInfinity;
                double maxU = double.NegativeInfinity, maxV = double.NegativeInfinity;
                double[] xs = { bb.Min.X, bb.Max.X };
                double[] ys = { bb.Min.Y, bb.Max.Y };
                double[] zs = { bb.Min.Z, bb.Max.Z };
                var xf = bb.Transform;
                bool hasXf = xf != null && !xf.IsIdentity;
                for (int ix = 0; ix < 2; ix++)
                for (int iy = 0; iy < 2; iy++)
                for (int iz = 0; iz < 2; iz++)
                {
                    var pt = new XYZ(xs[ix], ys[iy], zs[iz]);
                    if (hasXf) pt = xf.OfPoint(pt);
                    var (u, v) = parentFrame.UnprojectPoint(pt, ctx);
                    if (double.IsNaN(u) || double.IsInfinity(u) || double.IsNaN(v) || double.IsInfinity(v))
                        continue;
                    if (u < minU) minU = u;
                    if (v < minV) minV = v;
                    if (u > maxU) maxU = u;
                    if (v > maxV) maxV = v;
                }
                if (double.IsInfinity(minU) || double.IsInfinity(minV))
                    return null;
                return new Rect2D(minU, minV, maxU, maxV);
            }

            try
            {
                foreach (Wall wall in new FilteredElementCollector(doc, parentView.Id).OfClass(typeof(Wall)))
                {
                    if (wall == null || !wall.IsValidObject)
                        continue;
                    BoundingBoxXYZ wbb = null;
                    try { wbb = wall.get_BoundingBox(parentView) ?? wall.get_BoundingBox(null); } catch { }
                    var rect = ProjectBBoxIr(wbb);
                    if (!rect.HasValue)
                        continue;

                    var obs = new QaCalloutObstacleInfo
                    {
                        ElementId = wall.Id.Value,
                        Kind = "wall",
                        PaperBoxMm = rect.Value
                    };
                    if (parentFrame.IsPlanLike && wall.Location is LocationCurve wlc && wlc.Curve is Line wline && wline.IsBound)
                    {
                        var (u0, v0) = parentFrame.UnprojectPoint(wline.GetEndPoint(0), ctx);
                        var (u1, v1) = parentFrame.UnprojectPoint(wline.GetEndPoint(1), ctx);
                        double thickIr = Math.Max(1e-3, wall.Width / ctx.ToFeetFactor);
                        obs.SegmentMm = (u0, v0, u1, v1);
                        obs.SegmentThicknessMm = thickIr;
                    }
                    obstacles.Add(obs);
                }

                foreach (Element el in new FilteredElementCollector(doc, parentView.Id).WhereElementIsNotElementType())
                {
                    if (el == null || !el.IsValidObject || !el.ViewSpecific || el.OwnerViewId != parentView.Id)
                        continue;
                    if (!(el is RevisionCloud) && !(el is TextNote) && !(el is IndependentTag) &&
                        !(el is RoomTag) && !(el is AreaTag) && !(el is SpotDimension))
                    {
                        continue;
                    }
                    BoundingBoxXYZ ebb = null;
                    try { ebb = el.get_BoundingBox(parentView); } catch { }
                    var rect = ProjectBBoxIr(ebb);
                    if (!rect.HasValue || (rect.Value.Width <= 1e-4 && rect.Value.Height <= 1e-4))
                        continue;
                    obstacles.Add(new QaCalloutObstacleInfo
                    {
                        ElementId = el.Id.Value,
                        Kind = el is RevisionCloud ? "revision_cloud" : "annotation",
                        PaperBoxMm = rect.Value
                    });
                }
            }
            catch
            {
                // Best-effort obstacle collection; fall back cleanly to default diagonal
            }

            return obstacles;
        }

        private static DrawingViewApplyResult UpsertDetailView(
            BimBuildContext b,
            Dictionary<string, object> viewObj,
            View existingView,
            bool adopted,
            string priorFrameJson,
            HashSet<long> claimedViewIds,
            string drawingsSourceId,
            string contentHash,
            Dictionary<string, DrawingViewFrame> viewFramesByKey)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string name = JsonCodec.GetString(viewObj, "name", string.Empty)?.Trim() ?? string.Empty;
            string number = JsonCodec.GetString(viewObj, "number");
            string parentViewKey = JsonCodec.GetString(viewObj, "parent_view_key", string.Empty)?.Trim() ?? string.Empty;

            if (string.IsNullOrEmpty(parentViewKey) || viewFramesByKey == null ||
                !viewFramesByKey.TryGetValue(parentViewKey, out var parentFrame) ||
                parentFrame?.View == null || !parentFrame.View.IsValidObject)
            {
                throw new BimmuxException(
                    "DRAWING_VIEW_MISSING",
                    $"Detail callout '{syncKey}' references unresolved parent_view_key '{parentViewKey}'.",
                    hint: "Define the parent floor_plan, ceiling_plan, section, elevation, or detail view in drawings.views[].",
                    retryable: false,
                    syncKey: syncKey,
                    field: "parent_view_key");
            }

            View parentView = parentFrame.View;
            if (parentView.ViewType != ViewType.FloorPlan &&
                parentView.ViewType != ViewType.CeilingPlan &&
                parentView.ViewType != ViewType.Section &&
                parentView.ViewType != ViewType.Elevation &&
                parentView.ViewType != ViewType.Detail)
            {
                throw new BimmuxException(
                    "DRAWING_INVALID_VIEW",
                    $"Detail callout '{syncKey}' parent view '{parentView.Name}' has unsupported ViewType '{parentView.ViewType}'.",
                    hint: "Detail callouts must reference a FloorPlan, CeilingPlan, Section, Elevation, or Detail parent view.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "parent_view_key");
            }

            if (!viewObj.TryGetValue("region", out var regObj) || !(regObj is IList<object> regList) || regList.Count != 2 ||
                !TryReadPoint2(regList[0], out double u0, out double v0) ||
                !TryReadPoint2(regList[1], out double u1, out double v1))
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"Detail callout '{syncKey}' requires valid 'region' [[u0, v0], [u1, v1]].",
                    syncKey: syncKey,
                    field: "region");
            }

            double minU = Math.Min(u0, u1);
            double maxU = Math.Max(u0, u1);
            double minV = Math.Min(v0, v1);
            double maxV = Math.Max(v0, v1);
            if (maxU - minU <= 1e-6 || maxV - minV <= 1e-6)
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"Detail callout '{syncKey}' region has zero width or height.",
                    syncKey: syncKey,
                    field: "region");
            }

            // Select the best opposing corner diagonal (pt1 -> pt2) for ViewSection.CreateCallout:
            // all 4 diagonals produce the exact same crop rectangle [minU..maxU, minV..maxV], while
            // favoring IR `mark` (when provided) or the corner whose projected head zone has the
            // least overlap with host walls and annotations. Note: Revit's public API (2024-2026)
            // does not expose moving a callout head bubble or leader elbow independently of its crop
            // boundary after creation, so DrawingQa (R8 / DRAWING_QA_CALLOUT_HEAD_OVERLAP) also
            // detects and reports any remaining overlap on host views.
            (double U, double V)? preferredMark = null;
            if (viewObj.TryGetValue("mark", out var markRaw) && markRaw != null &&
                TryReadPoint2(markRaw, out double markU, out double markV))
            {
                preferredMark = (markU, markV);
            }

            var regionRectIr = new Rect2D(minU, minV, maxU, maxV);
            var hostObstacles = preferredMark.HasValue
                ? null
                : CollectParentViewCalloutObstaclesIr(doc, parentFrame, b.Ctx);
            double parentScale = Math.Max(1.0, (double)parentView.Scale);
            double headReachIr = (12.0 * parentScale) * ViewCoordProjector.FeetPerMm / b.Ctx.ToFeetFactor;
            var (diagPt1, diagPt2) = DrawingQaEngine.SelectBestCalloutDiagonalCorner(
                regionRectIr, hostObstacles, preferredMark, headReachIr);

            XYZ pt1 = parentFrame.ProjectPoint(diagPt1.U, diagPt1.V, b.Ctx);
            XYZ pt2 = parentFrame.ProjectPoint(diagPt2.U, diagPt2.V, b.Ctx);

            View targetDetail = existingView;
            string action = "updated_in_place";

            if (targetDetail != null)
            {
                long? liveParentId = null;
                try
                {
                    var pid = targetDetail.GetCalloutParentId();
                    if (pid != null && pid != ElementId.InvalidElementId)
                        liveParentId = pid.Value;
                }
                catch { }

                string priorParentKey = TryReadFrameJsonString(priorFrameJson, "parent_view_key");
                var detDir = targetDetail.ViewDirection;
                var parDir = parentView.ViewDirection;

                if (ViewCoordProjector.ShouldRecreateDetailView(
                    (detDir.X, detDir.Y, detDir.Z),
                    (parDir.X, parDir.Y, parDir.Z),
                    liveParentId,
                    parentView.Id.Value,
                    priorParentKey,
                    parentViewKey))
                {
                    if (adopted)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawings",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_VIEW_KEPT",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Adopted detail view '{targetDetail.Name}' parent or orientation differs from IR; keeping adopted view in place."
                        });
                    }
                    else
                    {
                        doc.Delete(targetDetail.Id);
                        targetDetail = null;
                        action = "recreated";
                    }
                }
            }

            if (targetDetail == null)
            {
                var detailVft = new FilteredElementCollector(doc)
                    .OfClass(typeof(ViewFamilyType))
                    .Cast<ViewFamilyType>()
                    .FirstOrDefault(t => t.ViewFamily == ViewFamily.Detail);

                ElementId primaryVftId = detailVft != null ? detailVft.Id : parentView.GetTypeId();
                try
                {
                    targetDetail = ViewSection.CreateCallout(doc, parentView.Id, primaryVftId, pt1, pt2);
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException) when (primaryVftId != parentView.GetTypeId())
                {
                    targetDetail = ViewSection.CreateCallout(doc, parentView.Id, parentView.GetTypeId(), pt1, pt2);
                }

                doc.Regenerate();
                adopted = false;
                if (action != "recreated")
                    action = "created";
            }

            bool hasTemplate = targetDetail.ViewTemplateId != null && targetDetail.ViewTemplateId != ElementId.InvalidElementId;
            if (!adopted)
            {
                if (!string.IsNullOrWhiteSpace(name) && !string.Equals(targetDetail.Name, name, StringComparison.Ordinal))
                    TrySetUniqueViewName(doc, targetDetail, name, syncKey, b.Warnings);

                if (!string.IsNullOrWhiteSpace(number))
                {
                    var detNumParam = targetDetail.get_Parameter(BuiltInParameter.VIEWER_DETAIL_NUMBER);
                    if (detNumParam != null && !detNumParam.IsReadOnly)
                        detNumParam.Set(number.Trim());
                }
            }

            if (hasTemplate)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "VIEW_TEMPLATE_LOCKED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Detail view '{targetDetail.Name}' has an assigned View Template; skipped template-controlled properties (scale/crop)."
                });
            }
            else
            {
                if (viewObj.TryGetValue("scale", out var scaleObj) && scaleObj != null)
                {
                    int scaleInt = Math.Max(1, (int)Math.Round(Convert.ToDouble(scaleObj, CultureInfo.InvariantCulture)));
                    if (targetDetail.Scale != scaleInt)
                        targetDetail.Scale = scaleInt;
                }

                if (!adopted && action == "updated_in_place")
                {
                    targetDetail.CropBoxActive = true;
                    var cb = targetDetail.CropBox;
                    if (cb != null && cb.Transform != null)
                    {
                        var inv = cb.Transform.Inverse;
                        var p00 = inv.OfPoint(parentFrame.ProjectPoint(minU, minV, b.Ctx));
                        var p10 = inv.OfPoint(parentFrame.ProjectPoint(maxU, minV, b.Ctx));
                        var p11 = inv.OfPoint(parentFrame.ProjectPoint(maxU, maxV, b.Ctx));
                        var p01 = inv.OfPoint(parentFrame.ProjectPoint(minU, maxV, b.Ctx));
                        var localPts = new[] { p00, p10, p11, p01 };
                        cb.Min = new XYZ(localPts.Min(p => p.X), localPts.Min(p => p.Y), cb.Min.Z);
                        cb.Max = new XYZ(localPts.Max(p => p.X), localPts.Max(p => p.Y), cb.Max.Z);
                        targetDetail.CropBox = cb;
                    }
                }
            }

            string newFrameJson = SerializeDetailFrameJson(parentFrame, parentViewKey);
            string storedFrameJson = adopted && !string.IsNullOrWhiteSpace(priorFrameJson) ? priorFrameJson : newFrameJson;
            string originOwner = adopted ? ElementTracker.OriginOwnerAdoptedNative : ElementTracker.OriginOwnerBimmuxCreated;
            ElementTracker.Write(targetDetail, syncKey, drawingsSourceId, contentHash, originOwner);
            ElementTracker.WriteDrawingMeta(targetDetail, adopted, storedFrameJson);
            claimedViewIds.Add(targetDetail.Id.Value);

            var frame = BuildDrawingViewFrame(targetDetail, "detail", b.Ctx, storedFrameJson);
            return new DrawingViewApplyResult
            {
                View = targetDetail,
                Action = action,
                Adopted = adopted,
                FrameJson = storedFrameJson,
                Frame = frame
            };
        }

        private static DrawingViewApplyResult UpsertDraftingView(
            BimBuildContext b,
            Dictionary<string, object> viewObj,
            View existingView,
            bool adopted,
            HashSet<long> claimedViewIds,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string name = JsonCodec.GetString(viewObj, "name", string.Empty)?.Trim() ?? string.Empty;

            ViewDrafting targetDrafting = existingView as ViewDrafting;
            string action = "updated_in_place";
            if (targetDrafting == null)
            {
                var vft = FindViewFamilyType(doc, ViewFamily.Drafting, syncKey);
                targetDrafting = ViewDrafting.Create(doc, vft.Id);
                adopted = false;
                action = "created";
            }

            if (!adopted && !string.IsNullOrWhiteSpace(name) && !string.Equals(targetDrafting.Name, name, StringComparison.Ordinal))
                TrySetUniqueViewName(doc, targetDrafting, name, syncKey, b.Warnings);

            bool hasTemplate = targetDrafting.ViewTemplateId != null && targetDrafting.ViewTemplateId != ElementId.InvalidElementId;
            if (hasTemplate)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "VIEW_TEMPLATE_LOCKED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Drafting view '{targetDrafting.Name}' has an assigned View Template; skipped template-controlled scale."
                });
            }
            else if (viewObj.TryGetValue("scale", out var scaleObj) && scaleObj != null)
            {
                int scaleInt = Math.Max(1, (int)Math.Round(Convert.ToDouble(scaleObj, CultureInfo.InvariantCulture)));
                if (targetDrafting.Scale != scaleInt)
                    targetDrafting.Scale = scaleInt;
            }

            const string frameJson = "{\"kind\":\"drafting\"}";
            string originOwner = adopted ? ElementTracker.OriginOwnerAdoptedNative : ElementTracker.OriginOwnerBimmuxCreated;
            ElementTracker.Write(targetDrafting, syncKey, drawingsSourceId, contentHash, originOwner);
            ElementTracker.WriteDrawingMeta(targetDrafting, adopted, frameJson);
            claimedViewIds.Add(targetDrafting.Id.Value);

            var frame = BuildDrawingViewFrame(targetDrafting, "drafting", b.Ctx, frameJson);
            return new DrawingViewApplyResult
            {
                View = targetDrafting,
                Action = action,
                Adopted = adopted,
                FrameJson = frameJson,
                Frame = frame
            };
        }

        private static List<(FamilySymbol Symbol, TitleBlockCandidate Candidate)> CollectLoadedTitleBlocks(Document doc)
        {
            var symbols = new FilteredElementCollector(doc)
                .OfCategory(BuiltInCategory.OST_TitleBlocks)
                .OfClass(typeof(FamilySymbol))
                .Cast<FamilySymbol>()
                .Where(fs => fs != null && fs.IsValidObject)
                .ToList();

            // Pre-scan any placed titleblock instances in the doc to get exact paper dimensions for their symbols
            var placedDimsBySymbolId = new Dictionary<long, (double WidthMm, double HeightMm)>();
            foreach (FamilyInstance fi in new FilteredElementCollector(doc)
                .OfCategory(BuiltInCategory.OST_TitleBlocks)
                .WhereElementIsNotElementType()
                .OfType<FamilyInstance>())
            {
                if (fi?.Symbol == null || placedDimsBySymbolId.ContainsKey(fi.Symbol.Id.Value))
                    continue;
                var ownerView = fi.OwnerViewId != null && fi.OwnerViewId != ElementId.InvalidElementId
                    ? doc.GetElement(fi.OwnerViewId) as View
                    : null;
                var bb = fi.get_BoundingBox(ownerView) ?? fi.get_BoundingBox(null);
                if (bb != null)
                {
                    double wMm = (bb.Max.X - bb.Min.X) * ViewCoordProjector.MmPerFoot;
                    double hMm = (bb.Max.Y - bb.Min.Y) * ViewCoordProjector.MmPerFoot;
                    if (wMm > 10.0 && hMm > 10.0)
                        placedDimsBySymbolId[fi.Symbol.Id.Value] = (wMm, hMm);
                }
            }

            var list = new List<(FamilySymbol, TitleBlockCandidate)>(symbols.Count);
            foreach (var sym in symbols)
            {
                double wMm = 0.0;
                double hMm = 0.0;

                if (placedDimsBySymbolId.TryGetValue(sym.Id.Value, out var placed))
                {
                    wMm = placed.WidthMm;
                    hMm = placed.HeightMm;
                }
                else
                {
                    var pw = sym.get_Parameter(BuiltInParameter.SHEET_WIDTH) ?? sym.LookupParameter("Sheet Width") ?? sym.LookupParameter("Width");
                    var ph = sym.get_Parameter(BuiltInParameter.SHEET_HEIGHT) ?? sym.LookupParameter("Sheet Height") ?? sym.LookupParameter("Height");
                    if (pw != null && pw.HasValue && pw.StorageType == StorageType.Double &&
                        ph != null && ph.HasValue && ph.StorageType == StorageType.Double)
                    {
                        wMm = pw.AsDouble() * ViewCoordProjector.MmPerFoot;
                        hMm = ph.AsDouble() * ViewCoordProjector.MmPerFoot;
                    }
                    else if (ViewCoordProjector.TryInferPaperSizeMmFromName($"{sym.FamilyName} {sym.Name}", out double infW, out double infH))
                    {
                        wMm = infW;
                        hMm = infH;
                    }
                }

                list.Add((sym, new TitleBlockCandidate(sym.Id.Value, sym.FamilyName, sym.Name, wMm, hMm)));
            }

            return list;
        }

        private static ElementId ResolveTitleBlockSymbolId(
            BimBuildContext b,
            Dictionary<string, object> titleblockObj,
            double widthMm,
            double heightMm,
            string syncKey)
        {
            var loaded = CollectLoadedTitleBlocks(b.Doc);
            string reqFamily = JsonCodec.GetString(titleblockObj, "family_name")?.Trim();
            string reqType = JsonCodec.GetString(titleblockObj, "type_name")?.Trim();

            if (!string.IsNullOrEmpty(reqFamily) || !string.IsNullOrEmpty(reqType))
            {
                var exact = loaded.FirstOrDefault(x =>
                    (string.IsNullOrEmpty(reqFamily) || string.Equals(x.Symbol.FamilyName, reqFamily, StringComparison.OrdinalIgnoreCase)) &&
                    (string.IsNullOrEmpty(reqType) || string.Equals(x.Symbol.Name, reqType, StringComparison.OrdinalIgnoreCase)));

                if (exact.Symbol != null)
                {
                    if (!exact.Symbol.IsActive)
                    {
                        exact.Symbol.Activate();
                        b.Doc.Regenerate();
                    }
                    return exact.Symbol.Id;
                }

                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_TITLEBLOCK_MISSING",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Requested titleblock '{reqFamily}:{reqType}' is not loaded in the Revit document; falling back by paper size ({widthMm:F0}x{heightMm:F0} mm) or blank sheet."
                });
            }

            if (loaded.Count > 0 && widthMm > 0.0 && heightMm > 0.0)
            {
                var candidates = loaded.Select(x => x.Candidate).ToList();
                int bestIdx = ViewCoordProjector.MatchTitleBlockByPaperSize(candidates, widthMm, heightMm);
                if (bestIdx >= 0 && bestIdx < loaded.Count)
                {
                    var matchedSym = loaded[bestIdx].Symbol;
                    if (!matchedSym.IsActive)
                    {
                        matchedSym.Activate();
                        b.Doc.Regenerate();
                    }
                    return matchedSym.Id;
                }
            }

            return ElementId.InvalidElementId;
        }

        private static void TrySetUniqueSheetNumber(
            Document doc,
            ViewSheet sheet,
            string desiredNumber,
            string syncKey,
            List<Dictionary<string, object>> warnings)
        {
            if (string.IsNullOrWhiteSpace(desiredNumber))
                return;

            string candidate = desiredNumber.Trim();
            if (string.Equals(sheet.SheetNumber, candidate, StringComparison.Ordinal))
                return;

            var existingNumbers = new HashSet<string>(
                new FilteredElementCollector(doc)
                    .OfClass(typeof(ViewSheet))
                    .Cast<ViewSheet>()
                    .Where(s => s != null && s.IsValidObject && s.Id != sheet.Id)
                    .Select(s => s.SheetNumber ?? string.Empty),
                StringComparer.OrdinalIgnoreCase);

            if (!existingNumbers.Contains(candidate))
            {
                sheet.SheetNumber = candidate;
                return;
            }

            for (int suffix = 2; suffix <= 99; suffix++)
            {
                string alt = $"{candidate} ({suffix})";
                if (!existingNumbers.Contains(alt))
                {
                    sheet.SheetNumber = alt;
                    warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_SHEET_NUMBER_CONFLICT",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Sheet number '{candidate}' is already used by another sheet; assigned '{alt}' instead."
                    });
                    return;
                }
            }

            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "drawings",
                ["severity"] = "warning",
                ["code"] = "DRAWING_SHEET_NUMBER_CONFLICT",
                ["sync_key"] = syncKey,
                ["message"] = $"Sheet number '{candidate}' conflicts with existing sheets; kept '{sheet.SheetNumber}'."
            });
        }

        private static DrawingViewApplyResult UpsertSheetView(
            BimBuildContext b,
            Dictionary<string, object> viewObj,
            View existingView,
            bool adopted,
            string priorFrameJson,
            HashSet<long> claimedViewIds,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string number = JsonCodec.GetString(viewObj, "number", string.Empty)?.Trim() ?? string.Empty;
            string name = JsonCodec.GetString(viewObj, "name", string.Empty)?.Trim() ?? string.Empty;
            double widthMm = viewObj.TryGetValue("width_mm", out var wObj) && wObj != null
                ? Convert.ToDouble(wObj, CultureInfo.InvariantCulture)
                : 420.0;
            double heightMm = viewObj.TryGetValue("height_mm", out var hObj) && hObj != null
                ? Convert.ToDouble(hObj, CultureInfo.InvariantCulture)
                : 297.0;
            var titleblockObj = JsonCodec.FindObject(viewObj, "titleblock");

            ElementId tbTypeId = ResolveTitleBlockSymbolId(b, titleblockObj, widthMm, heightMm, syncKey);

            ViewSheet sheet = existingView as ViewSheet;
            string action = "updated_in_place";
            if (sheet == null)
            {
                sheet = ViewSheet.Create(doc, tbTypeId);
                adopted = false;
                action = "created";
                doc.Regenerate();
            }

            if (!adopted)
            {
                if (!string.IsNullOrWhiteSpace(number))
                    TrySetUniqueSheetNumber(doc, sheet, number, syncKey, b.Warnings);

                if (!string.IsNullOrWhiteSpace(name) && !string.Equals(sheet.Name, name, StringComparison.Ordinal))
                    sheet.Name = name;

                // Update titleblock type in place without destroying viewports
                if (action == "updated_in_place" && tbTypeId != ElementId.InvalidElementId)
                {
                    var placedTb = FindSheetTitleBlockInstance(doc, sheet);
                    if (placedTb != null && placedTb.GetTypeId() != tbTypeId)
                    {
                        placedTb.ChangeTypeId(tbTypeId);
                        doc.Regenerate();
                    }
                }
            }

            // Write writable parameters to both ViewSheet and its placed TitleBlock FamilyInstance
            if (viewObj.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> paramMap && paramMap.Count > 0)
            {
                var placedTb = FindSheetTitleBlockInstance(doc, sheet);
                foreach (var kv in paramMap)
                {
                    if (kv.Value == null) continue;

                    // Map standard English sheet parameter keys to language-independent BuiltInParameters
                    // (e.g. "Drawn By" -> SHEET_DRAWN_BY) so localized Revit UIs resolve without warning.
                    string sheetBipName = ViewCoordProjector.ResolveSheetBuiltInParameterName(kv.Key);
                    if (!string.IsNullOrEmpty(sheetBipName) &&
                        Enum.TryParse<BuiltInParameter>(sheetBipName, ignoreCase: true, out var sheetBip))
                    {
                        var bipParam = sheet.get_Parameter(sheetBip);
                        if (bipParam != null && !bipParam.IsReadOnly)
                        {
                            TrySetParameter(b, sheet, "bip:" + sheetBipName, kv.Value, syncKey, isInstance: true);
                            continue;
                        }
                    }

                    var sheetParam = ResolveElementParameter(sheet, kv.Key, kv.Value, b.SharedParams);
                    var tbParam = placedTb != null ? ResolveElementParameter(placedTb, kv.Key, kv.Value, b.SharedParams) : null;

                    bool wroteAny = false;
                    if (sheetParam != null && !sheetParam.IsReadOnly)
                    {
                        TrySetParameter(b, sheet, kv.Key, kv.Value, syncKey, isInstance: true);
                        wroteAny = true;
                    }
                    if (tbParam != null && !tbParam.IsReadOnly)
                    {
                        TrySetParameter(b, placedTb, kv.Key, kv.Value, syncKey, isInstance: true);
                        wroteAny = true;
                    }
                    if (!wroteAny)
                    {
                        // Still invoke TrySetParameter on sheet so shared-param binding or standard warning fires
                        TrySetParameter(b, sheet, kv.Key, kv.Value, syncKey, isInstance: true);
                    }
                }
            }

            doc.Regenerate();
            var (originXFt, originYFt) = ComputeSheetOriginFeet(doc, sheet, priorFrameJson);
            string frameJson = SerializeSheetFrameJson(originXFt, originYFt);

            string originOwner = adopted ? ElementTracker.OriginOwnerAdoptedNative : ElementTracker.OriginOwnerBimmuxCreated;
            ElementTracker.Write(sheet, syncKey, drawingsSourceId, contentHash, originOwner);
            ElementTracker.WriteDrawingMeta(sheet, adopted, frameJson);
            claimedViewIds.Add(sheet.Id.Value);

            var frame = BuildDrawingViewFrame(sheet, "sheet", b.Ctx, frameJson);
            return new DrawingViewApplyResult
            {
                View = sheet,
                Action = action,
                Adopted = adopted,
                FrameJson = frameJson,
                Frame = frame
            };
        }
    }
}
