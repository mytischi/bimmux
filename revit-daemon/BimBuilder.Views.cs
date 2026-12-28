using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;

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

        public XYZ ProjectPoint(double u, double v, CoordContext ctx)
        {
            if (Kind == "floor_plan" || Kind == "ceiling_plan")
            {
                var p = ViewCoordProjector.PlanToWorldFeet(
                    u, v, ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad, LevelElevFt);
                return new XYZ(p.X, p.Y, p.Z);
            }
            if (Kind == "section" || Kind == "elevation")
            {
                var p = ViewCoordProjector.SectionToWorldFeet(
                    u, v, ctx.ToFeetFactor, StartWorldFt, RightUnit, ctx.OriginFeet.Z, ViewOriginFt, ViewDirUnit);
                return new XYZ(p.X, p.Y, p.Z);
            }
            if (Kind == "sheet")
            {
                var p = ViewCoordProjector.SheetMmToPaperFeet(u, v, SheetOriginXFt, SheetOriginYFt);
                return new XYZ(p.X, p.Y, p.Z);
            }
            var dp = ViewCoordProjector.DraftingToWorldFeet(
                u, v, ctx.ToFeetFactor, ViewOriginFt, ViewRightUnit, ViewUpUnit);
            return new XYZ(dp.X, dp.Y, dp.Z);
        }

        public (double U, double V) UnprojectPoint(XYZ pt, CoordContext ctx)
        {
            if (Kind == "floor_plan" || Kind == "ceiling_plan")
            {
                return ViewCoordProjector.WorldFeetToPlan(
                    pt.X, pt.Y, ctx.ToFeetFactor, ctx.OriginFeet.X, ctx.OriginFeet.Y, ctx.RotationRad);
            }
            if (Kind == "section" || Kind == "elevation")
            {
                return ViewCoordProjector.WorldFeetToSection(
                    pt.X, pt.Y, pt.Z, ctx.ToFeetFactor, StartWorldFt, RightUnit, ctx.OriginFeet.Z);
            }
            if (Kind == "sheet")
            {
                return ViewCoordProjector.PaperFeetToSheetMm(pt.X, pt.Y, SheetOriginXFt, SheetOriginYFt);
            }
            return ViewCoordProjector.WorldFeetToDrafting(
                pt.X, pt.Y, pt.Z, ctx.ToFeetFactor, ViewOriginFt, ViewRightUnit, ViewUpUnit);
        }

        public double ProjectAngleToRevitRad(double angleIrDeg, CoordContext ctx)
        {
            if (Kind == "floor_plan" || Kind == "ceiling_plan")
            {
                return ViewCoordProjector.ProjectPlanAngleToRevitRad(
                    angleIrDeg, ctx.RotationRad, ViewRightUnit.X, ViewRightUnit.Y, ViewUpUnit.X, ViewUpUnit.Y);
            }
            return angleIrDeg * (Math.PI / 180.0);
        }

        public double UnprojectAngleFromRevitDeg(double angleRevitRad, CoordContext ctx)
        {
            if (Kind == "floor_plan" || Kind == "ceiling_plan")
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
            if (Kind == "floor_plan" || Kind == "ceiling_plan" || Kind == "sheet")
                return XYZ.BasisZ;
            return new XYZ(ViewDirUnit.X, ViewDirUnit.Y, ViewDirUnit.Z);
        }

        public XYZ GetPlaneRight(CoordContext ctx)
        {
            if (Kind == "floor_plan" || Kind == "ceiling_plan")
            {
                var (rx, ry) = ViewCoordProjector.Rotate2D(1.0, 0.0, ctx.RotationRad);
                return new XYZ(rx, ry, 0.0);
            }
            if (Kind == "section" || Kind == "elevation")
                return new XYZ(RightUnit.X, RightUnit.Y, RightUnit.Z);
            if (Kind == "sheet")
                return XYZ.BasisX;
            return new XYZ(ViewRightUnit.X, ViewRightUnit.Y, ViewRightUnit.Z);
        }

        public XYZ GetPlaneUp(CoordContext ctx)
        {
            if (Kind == "floor_plan" || Kind == "ceiling_plan")
            {
                var (ux, uy) = ViewCoordProjector.Rotate2D(0.0, 1.0, ctx.RotationRad);
                return new XYZ(ux, uy, 0.0);
            }
            if (Kind == "section" || Kind == "elevation")
                return XYZ.BasisZ;
            if (Kind == "sheet")
                return XYZ.BasisY;
            return new XYZ(ViewUpUnit.X, ViewUpUnit.Y, ViewUpUnit.Z);
        }

        public double UnitsToFeet(CoordContext ctx)
        {
            return Kind == "sheet" ? ViewCoordProjector.FeetPerMm : ctx.ToFeetFactor;
        }
    }

    internal static partial class BimBuilder
    {
        internal static readonly HashSet<string> SupportedPhase1ViewKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "floor_plan",
            "ceiling_plan",
            "section"
        };

        internal static bool IsSupportedPhase1ViewKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && SupportedPhase1ViewKinds.Contains(kind.Trim());
        }

        internal static string SerializeSectionFrameJson(SectionBoxMath box, double nearIr)
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "section",
                ["start_w_ft"] = new List<object> { box.StartWorldFeet.X, box.StartWorldFeet.Y, box.StartWorldFeet.Z },
                ["end_w_ft"] = new List<object> { box.EndWorldFeet.X, box.EndWorldFeet.Y, box.EndWorldFeet.Z },
                ["right"] = new List<object> { box.BasisX.X, box.BasisX.Y, box.BasisX.Z },
                ["near_ir"] = nearIr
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
                if (!string.Equals(JsonCodec.GetString(obj, "kind"), "section", StringComparison.OrdinalIgnoreCase))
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
                ViewDirUnit = (viewDir.X, viewDir.Y, viewDir.Z),
                ViewRightUnit = (rightDir.X, rightDir.Y, rightDir.Z),
                ViewUpUnit = (upDir.X, upDir.Y, upDir.Z),
                RightUnit = (rightDir.X, rightDir.Y, rightDir.Z)
            };

            if (normKind == "section" || normKind == "elevation")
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
                        frame.EndWorldFt = (origin.X + rightDir.X, origin.Y + rightDir.Y, ctx.OriginFeet.Z);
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
            string contentHash)
        {
            string syncKey = JsonCodec.GetString(viewObj, "sync_key", string.Empty);
            string kind = (JsonCodec.GetString(viewObj, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (!IsSupportedPhase1ViewKind(kind))
            {
                throw new BimmuxException(
                    "DRAWING_UNSUPPORTED",
                    $"Drawing view kind '{kind}' is not supported in Phase 1 (supported: floor_plan, ceiling_plan, section).",
                    hint: "Phase 2 view kinds (elevation, detail, drafting, sheet) are not yet supported by this daemon build.",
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

                // Never rename or re-crop adopted views!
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

            // Section view
            return UpsertSectionView(b, viewObj, targetView, adopted, frameJson, claimedViewIds, drawingsSourceId, contentHash);
        }

        private static bool IsRevitViewCompatibleWithKind(View v, string kind)
        {
            if (v == null || v.IsTemplate) return false;
            switch (kind)
            {
                case "floor_plan": return v.ViewType == ViewType.FloorPlan;
                case "ceiling_plan": return v.ViewType == ViewType.CeilingPlan;
                case "section": return v.ViewType == ViewType.Section;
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

            if (adopted)
                return;

            if (viewObj.TryGetValue("crop", out var cropObj))
            {
                if (cropObj == null)
                {
                    if (view.CropBoxActive)
                        view.CropBoxActive = false;
                }
                else if (cropObj is IList<object> bbox && bbox.Count == 2 &&
                         TryReadPoint2(bbox[0], out double u0, out double v0) &&
                         TryReadPoint2(bbox[1], out double u1, out double v1))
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
                        farClipParam.Set(hasFar ? 1 : 0);

                    if (hasFar)
                    {
                        var farOffsetParam = targetSection.get_Parameter(BuiltInParameter.VIEWER_BOUND_OFFSET_FAR);
                        if (farOffsetParam != null && !farOffsetParam.IsReadOnly)
                        {
                            double depthFt = (farIr - nearIr) * b.Ctx.ToFeetFactor;
                            if (depthFt > 1e-4)
                                farOffsetParam.Set(depthFt);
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
    }
}
