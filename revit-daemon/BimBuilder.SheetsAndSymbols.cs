using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal static partial class BimBuilder
    {
        internal static ViewportRotation ToRevitViewportRotation(SemanticViewportRotation rot)
        {
            switch (rot)
            {
                case SemanticViewportRotation.Clockwise: return ViewportRotation.Clockwise;
                case SemanticViewportRotation.Counterclockwise: return ViewportRotation.Counterclockwise;
                default: return ViewportRotation.None;
            }
        }

        internal static SemanticViewportRotation FromRevitViewportRotation(ViewportRotation rot)
        {
            switch (rot)
            {
                case ViewportRotation.Clockwise: return SemanticViewportRotation.Clockwise;
                case ViewportRotation.Counterclockwise: return SemanticViewportRotation.Counterclockwise;
                default: return SemanticViewportRotation.None;
            }
        }

        /// <summary>
        /// Computes the projected sheet-space center (in Revit paper feet, <c>Z = 0</c>) of
        /// <paramref name="placedView"/>'s active model <c>CropBox</c> on its sheet using Revit's
        /// exact <c>View.GetModelToProjectionTransforms()</c> and
        /// <c>Viewport.GetProjectionToSheetTransform()</c> (available in Revit 2023+ / 2024–2026).
        /// Returns <c>false</c> for drafting views, uncropped views, or views without viewport transforms,
        /// in which case callers fall back cleanly to <c>Viewport.GetBoxCenter()</c>.
        /// </summary>
        internal static bool TryGetProjectedCropCenterSheetFeet(
            Viewport vp,
            View placedView,
            out XYZ sheetCenterFt)
        {
            sheetCenterFt = null;
            if (vp == null || !vp.IsValidObject || placedView == null || !placedView.IsValidObject)
                return false;

            if (!ViewCoordProjector.IsCropRegisteredViewportViewType(placedView.ViewType.ToString()))
                return false;

            bool cropActive = false;
            try { cropActive = placedView.CropBoxActive; } catch { }
            if (!cropActive)
                return false;

            try
            {
                if (!vp.HasViewportTransforms() || !placedView.HasViewTransforms())
                    return false;

                Transform projToSheet = vp.GetProjectionToSheetTransform();
                if (projToSheet == null)
                    return false;

                IList<TransformWithBoundary> m2pList = placedView.GetModelToProjectionTransforms();
                if (m2pList == null || m2pList.Count == 0)
                    return false;

                // Collect projected sheet-space vertices from crop boundary CurveLoop(s) when present
                // (handles rotated plan crops, non-rectangular crops, and split crop regions accurately).
                var boundarySheetPts = new List<(double X, double Y)>();
                foreach (var twb in m2pList)
                {
                    if (twb == null) continue;
                    Transform modelToProj = twb.GetModelToProjectionTransform();
                    CurveLoop boundary = twb.GetBoundary();
                    if (modelToProj == null || boundary == null)
                        continue;

                    foreach (Curve c in boundary)
                    {
                        if (c == null || !c.IsBound) continue;
                        IList<XYZ> pts = null;
                        try { pts = c.Tessellate(); } catch { }
                        if (pts != null && pts.Count > 0)
                        {
                            for (int i = 0; i < pts.Count; i++)
                            {
                                XYZ sp = projToSheet.OfPoint(modelToProj.OfPoint(pts[i]));
                                boundarySheetPts.Add((sp.X, sp.Y));
                            }
                        }
                        else
                        {
                            XYZ sp0 = projToSheet.OfPoint(modelToProj.OfPoint(c.GetEndPoint(0)));
                            XYZ sp1 = projToSheet.OfPoint(modelToProj.OfPoint(c.GetEndPoint(1)));
                            boundarySheetPts.Add((sp0.X, sp0.Y));
                            boundarySheetPts.Add((sp1.X, sp1.Y));
                        }
                    }
                }

                if (ViewCoordProjector.TryCompute2DBoundsCenter(boundarySheetPts, out double bx, out double by))
                {
                    sheetCenterFt = new XYZ(bx, by, 0.0);
                    return true;
                }

                // Fallback for single unsplit crop when GetBoundary() is null: transform CropBox midpoint directly
                if (m2pList.Count == 1)
                {
                    Transform modelToProj = m2pList[0]?.GetModelToProjectionTransform();
                    BoundingBoxXYZ cb = placedView.CropBox;
                    if (modelToProj != null && cb != null && cb.Min != null && cb.Max != null)
                    {
                        XYZ localCenter = new XYZ(
                            0.5 * (cb.Min.X + cb.Max.X),
                            0.5 * (cb.Min.Y + cb.Max.Y),
                            0.5 * (cb.Min.Z + cb.Max.Z));
                        XYZ modelCenter = cb.Transform != null ? cb.Transform.OfPoint(localCenter) : localCenter;
                        XYZ sp = projToSheet.OfPoint(modelToProj.OfPoint(modelCenter));
                        if (!double.IsNaN(sp.X) && !double.IsInfinity(sp.X) &&
                            !double.IsNaN(sp.Y) && !double.IsInfinity(sp.Y))
                        {
                            sheetCenterFt = new XYZ(sp.X, sp.Y, 0.0);
                            return true;
                        }
                    }
                }

                return false;
            }
            catch
            {
                sheetCenterFt = null;
                return false;
            }
        }

        /// <summary>
        /// Returns the canonical sheet registration center (in Revit paper feet) for <paramref name="vp"/>:
        /// the projected model <c>CropBox</c> center for cropped 2D model views (plans, sections,
        /// elevations, details) so grid bubbles and level heads never skew sheet registration, falling
        /// back to <c>vp.GetBoxCenter()</c> for drafting or uncropped views.
        /// </summary>
        internal static XYZ GetViewportRegistrationCenterSheetFeet(Viewport vp, View placedView)
        {
            if (TryGetProjectedCropCenterSheetFeet(vp, placedView, out XYZ cropCenterFt))
                return cropCenterFt;
            return vp.GetBoxCenter();
        }

        private static void AlignViewportToTargetSheetCenter(
            Document doc,
            Viewport vp,
            View placedView,
            XYZ targetCenterFt,
            bool fallbackSetBoxCenter)
        {
            if (TryGetProjectedCropCenterSheetFeet(vp, placedView, out XYZ currentCropCenterFt))
            {
                XYZ currentBoxCenterFt = vp.GetBoxCenter();
                var (adjX, adjY) = ViewCoordProjector.ComputeAdjustedViewportBoxCenter(
                    (currentBoxCenterFt.X, currentBoxCenterFt.Y),
                    (currentCropCenterFt.X, currentCropCenterFt.Y),
                    (targetCenterFt.X, targetCenterFt.Y));
                if (Math.Abs(adjX - currentBoxCenterFt.X) > 1e-6 || Math.Abs(adjY - currentBoxCenterFt.Y) > 1e-6)
                {
                    vp.SetBoxCenter(new XYZ(adjX, adjY, 0.0));
                    doc.Regenerate();
                }
            }
            else if (fallbackSetBoxCenter)
            {
                vp.SetBoxCenter(targetCenterFt);
            }
        }

        // ------------------------------------------------------------------
        // Phase 2b Item: viewport
        // ------------------------------------------------------------------

        internal static DrawingItemApplyResult UpsertViewportItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            Dictionary<string, DrawingViewFrame> viewFramesByKey,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash,
            bool forceRecreate)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string sheetKey = JsonCodec.GetString(itemObj, "sheet_key", string.Empty)?.Trim() ?? string.Empty;
            string viewKey = JsonCodec.GetString(itemObj, "view_key", string.Empty)?.Trim() ?? string.Empty;

            if (string.IsNullOrEmpty(sheetKey) || viewFramesByKey == null ||
                !viewFramesByKey.TryGetValue(sheetKey, out var sheetFrame) ||
                !(sheetFrame?.View is ViewSheet sheet) || !sheet.IsValidObject)
            {
                throw new BimmuxException(
                    "DRAWING_VIEW_MISSING",
                    $"Viewport '{syncKey}' references unresolved or non-sheet sheet_key '{sheetKey}'.",
                    hint: "Ensure the target sheet is defined in drawings.views[] with kind='sheet' and succeeded before viewports run.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "sheet_key");
            }

            if (string.IsNullOrEmpty(viewKey) ||
                !viewFramesByKey.TryGetValue(viewKey, out var targetFrame) ||
                targetFrame?.View == null || !targetFrame.View.IsValidObject)
            {
                throw new BimmuxException(
                    "DRAWING_VIEW_MISSING",
                    $"Viewport '{syncKey}' references unresolved view_key '{viewKey}'.",
                    hint: "Ensure the placed view is defined in drawings.views[] and succeeded before viewports run.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "view_key");
            }

            View targetView = targetFrame.View;
            if (!itemObj.TryGetValue("center_mm", out var centerRaw) || !TryReadPoint2(centerRaw, out double cxMm, out double cyMm))
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"Viewport '{syncKey}' requires valid 'center_mm' [x, y].",
                    syncKey: syncKey,
                    field: "center_mm");
            }

            // Refresh live sheet origin P0 relative to titleblock Min
            var (originXFt, originYFt) = ComputeSheetOriginFeet(doc, sheet);
            var centerFt = ViewCoordProjector.SheetMmToWorldFeet(cxMm, cyMm, originXFt, originYFt);
            XYZ centerXyz = new XYZ(centerFt.X, centerFt.Y, 0.0);

            double rotDeg = itemObj.TryGetValue("rotation_deg", out var rotObj) && rotObj != null
                ? Convert.ToDouble(rotObj, CultureInfo.InvariantCulture)
                : 0.0;
            var semRot = ViewCoordProjector.MapViewportRotation(rotDeg, out bool isRotApprox);
            if (isRotApprox)
            {
                double snappedDeg = ViewCoordProjector.ViewportRotationToDegrees(semRot);
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_VIEWPORT_ROTATION_APPROX",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Viewport '{syncKey}' rotation_deg={rotDeg:F2} is not a Revit-supported orthogonal angle (0, 90, -90); approximated to {snappedDeg:F0} deg."
                });
            }
            var revitRot = ToRevitViewportRotation(semRot);

            // Apply optional view scale before viewport placement/box-centering so box extents reflect the requested scale
            if (itemObj.TryGetValue("scale", out var scaleObj) && scaleObj != null)
            {
                bool hasTemplate = targetView.ViewTemplateId != null && targetView.ViewTemplateId != ElementId.InvalidElementId;
                if (hasTemplate)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "VIEW_TEMPLATE_LOCKED",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Viewport '{syncKey}' target view '{targetView.Name}' has an assigned View Template; skipped scale update."
                    });
                }
                else
                {
                    int scaleInt = Math.Max(1, (int)Math.Round(Convert.ToDouble(scaleObj, CultureInfo.InvariantCulture)));
                    if (targetView.Scale != scaleInt)
                    {
                        targetView.Scale = scaleInt;
                        doc.Regenerate();
                    }
                }
            }

            tracked.TryGetValue(syncKey, out var existingRec);
            Viewport existingVp = existingRec?.Element as Viewport;
            if (existingVp != null && (!existingVp.IsValidObject || doc.GetElement(existingVp.Id) == null))
                existingVp = null;

            Viewport vp;
            string action;

            if (!forceRecreate && existingVp != null && existingVp.SheetId == sheet.Id && existingVp.ViewId == targetView.Id)
            {
                vp = existingVp;
                if (vp.Rotation != revitRot)
                {
                    vp.Rotation = revitRot;
                    doc.Regenerate();
                }
                AlignViewportToTargetSheetCenter(doc, vp, targetView, centerXyz, fallbackSetBoxCenter: true);
                action = "updated_in_place";
            }
            else
            {
                bool hadExisting = existingVp != null;
                if (hadExisting)
                {
                    doc.Delete(existingVp.Id);
                    doc.Regenerate();
                }

                if (!Viewport.CanAddViewToSheet(doc, sheet.Id, targetView.Id))
                {
                    throw new BimmuxException(
                        "DRAWING_VIEWPORT_CONFLICT",
                        $"Cannot place view '{targetView.Name}' ('{viewKey}') on sheet '{sheet.SheetNumber}' ('{sheetKey}'): Revit reports CanAddViewToSheet=false (the view may already be placed on another sheet or cannot be hosted in a viewport).",
                        hint: "Remove the view from its existing sheet or duplicate it before placing on another sheet.",
                        retryable: false,
                        syncKey: syncKey,
                        field: "view_key");
                }

                vp = Viewport.Create(doc, sheet.Id, targetView.Id, centerXyz);
                if (vp == null)
                {
                    throw new BimmuxException(
                        "DRAWING_VIEWPORT_CONFLICT",
                        $"Revit returned null placing viewport '{syncKey}' for view '{viewKey}' on sheet '{sheetKey}'.",
                        retryable: false,
                        syncKey: syncKey,
                        field: "view_key");
                }

                bool rotated = false;
                if (vp.Rotation != revitRot)
                {
                    vp.Rotation = revitRot;
                    rotated = true;
                }
                doc.Regenerate();
                AlignViewportToTargetSheetCenter(doc, vp, targetView, centerXyz, fallbackSetBoxCenter: rotated);

                action = hadExisting ? "recreated" : "created";
            }

            // Detail number (check sheet collisions before writing so Revit never rolls back the transaction on commit)
            if (itemObj.TryGetValue("detail_number", out var dnObj) && dnObj != null)
            {
                string detailNumStr = Convert.ToInt64(dnObj, CultureInfo.InvariantCulture).ToString(CultureInfo.InvariantCulture);
                var dnParam = vp.get_Parameter(BuiltInParameter.VIEWPORT_DETAIL_NUMBER);
                string currentNum = dnParam?.AsString()?.Trim();
                if (dnParam != null && !dnParam.IsReadOnly && !string.Equals(currentNum, detailNumStr, StringComparison.OrdinalIgnoreCase))
                {
                    var otherNumbers = new List<string>();
                    Viewport collidingVp = null;
                    var sheetVpIds = sheet.GetAllViewports();
                    if (sheetVpIds != null)
                    {
                        foreach (var otherId in sheetVpIds)
                        {
                            if (otherId == null || otherId == vp.Id)
                                continue;
                            if (!(doc.GetElement(otherId) is Viewport otherVp) || !otherVp.IsValidObject)
                                continue;
                            string otherNum = otherVp.get_Parameter(BuiltInParameter.VIEWPORT_DETAIL_NUMBER)?.AsString()?.Trim();
                            if (!string.IsNullOrEmpty(otherNum))
                            {
                                otherNumbers.Add(otherNum);
                                if (collidingVp == null && string.Equals(otherNum, detailNumStr, StringComparison.OrdinalIgnoreCase))
                                    collidingVp = otherVp;
                            }
                        }
                    }

                    bool canAssignDetailNum = true;
                    if (collidingVp != null)
                    {
                        bool collidingIsTracked = ElementTracker.TryRead(collidingVp) != null;
                        var collidingParam = collidingVp.get_Parameter(BuiltInParameter.VIEWPORT_DETAIL_NUMBER);
                        if (collidingIsTracked && collidingParam != null && !collidingParam.IsReadOnly)
                        {
                            // Exclude vp's own currentNum, target detailNumStr, and all other viewport numbers on the sheet
                            string nextFree = ViewCoordProjector.PickTempReassignmentDetailNumber(currentNum, detailNumStr, otherNumbers);
                            try
                            {
                                bool reassigned = collidingParam.Set(nextFree);
                                if (!reassigned)
                                {
                                    canAssignDetailNum = false;
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "drawings",
                                        ["severity"] = "warning",
                                        ["code"] = "DRAWING_VIEWPORT_DETAIL_NUMBER_CONFLICT",
                                        ["sync_key"] = syncKey,
                                        ["message"] = $"Revit rejected reassigning colliding tracked viewport (id={collidingVp.Id.Value}) from detail_number='{detailNumStr}' to '{nextFree}'; kept '{currentNum}' to prevent transaction rollback."
                                    });
                                }
                                else
                                {
                                    doc.Regenerate();
                                }
                            }
                            catch (Autodesk.Revit.Exceptions.ApplicationException ex)
                            {
                                canAssignDetailNum = false;
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "drawings",
                                    ["severity"] = "warning",
                                    ["code"] = "DRAWING_VIEWPORT_DETAIL_NUMBER_CONFLICT",
                                    ["sync_key"] = syncKey,
                                    ["message"] = $"Could not reassign colliding tracked viewport (id={collidingVp.Id.Value}) from detail_number='{detailNumStr}' to '{nextFree}': {ex.Message}"
                                });
                            }
                        }
                        else
                        {
                            // Untracked user viewport owns detailNumStr — never write colliding number (avoids commit rollback)
                            canAssignDetailNum = false;
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "drawings",
                                ["severity"] = "warning",
                                ["code"] = "DRAWING_VIEWPORT_DETAIL_NUMBER_CONFLICT",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Sheet '{sheet.SheetNumber}' already has an untracked viewport (id={collidingVp.Id.Value}) with detail_number='{detailNumStr}'; kept '{currentNum}' to prevent transaction rollback."
                            });
                        }
                    }

                    if (canAssignDetailNum)
                    {
                        try
                        {
                            dnParam.Set(detailNumStr);
                        }
                        catch (Autodesk.Revit.Exceptions.ApplicationException ex)
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "drawings",
                                ["severity"] = "warning",
                                ["code"] = "DRAWING_VIEWPORT_DETAIL_NUMBER_CONFLICT",
                                ["sync_key"] = syncKey,
                                ["message"] = $"Could not set viewport '{syncKey}' detail_number='{detailNumStr}': {ex.Message}"
                            });
                        }
                    }
                }
            }

            // Optional title metadata (text + label offset)
            var titleObj = JsonCodec.FindObject(itemObj, "title");
            if (titleObj != null)
            {
                string titleText = JsonCodec.GetString(titleObj, "text");
                if (!string.IsNullOrWhiteSpace(titleText))
                {
                    var descParam = vp.get_Parameter(BuiltInParameter.VIEW_DESCRIPTION)
                        ?? targetView.get_Parameter(BuiltInParameter.VIEW_DESCRIPTION);
                    if (descParam != null && !descParam.IsReadOnly)
                        descParam.Set(titleText.Trim());
                }

                if (titleObj.TryGetValue("offset_mm", out var offRaw) && offRaw != null &&
                    TryReadPoint2(offRaw, out double oxMm, out double oyMm))
                {
                    try
                    {
                        vp.LabelOffset = new XYZ(oxMm * ViewCoordProjector.FeetPerMm, oyMm * ViewCoordProjector.FeetPerMm, 0.0);
                    }
                    catch (Autodesk.Revit.Exceptions.ApplicationException)
                    {
                        // Viewport type may not expose a movable title label
                    }
                }
            }

            ElementTracker.Write(vp, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(vp, adopted: false, frameJson: string.Empty);

            var res = new DrawingItemApplyResult { Action = action };
            res.Elements.Add(vp);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        // ------------------------------------------------------------------
        // Phase 2b Item: annotation_symbol
        // ------------------------------------------------------------------

        private static FamilySymbol ResolveAnnotationSymbolType(
            Document doc,
            string familyName,
            string typeName,
            string syncKey)
        {
            string reqFam = (familyName ?? string.Empty).Trim();
            string reqType = (typeName ?? string.Empty).Trim();

            // 1. Prefer OST_GenericAnnotation exact match
            var genericMatch = new FilteredElementCollector(doc)
                .OfCategory(BuiltInCategory.OST_GenericAnnotation)
                .OfClass(typeof(FamilySymbol))
                .Cast<FamilySymbol>()
                .FirstOrDefault(fs =>
                    fs != null && fs.IsValidObject &&
                    string.Equals(fs.FamilyName, reqFam, StringComparison.OrdinalIgnoreCase) &&
                    string.Equals(fs.Name, reqType, StringComparison.OrdinalIgnoreCase));
            if (genericMatch != null)
                return genericMatch;

            // 2. Fallback to any Annotation-category FamilySymbol matching FamilyName + TypeName
            var anyAnnMatch = new FilteredElementCollector(doc)
                .OfClass(typeof(FamilySymbol))
                .Cast<FamilySymbol>()
                .FirstOrDefault(fs =>
                    fs != null && fs.IsValidObject &&
                    fs.Category != null && fs.Category.CategoryType == CategoryType.Annotation &&
                    string.Equals(fs.FamilyName, reqFam, StringComparison.OrdinalIgnoreCase) &&
                    string.Equals(fs.Name, reqType, StringComparison.OrdinalIgnoreCase));
            if (anyAnnMatch != null)
                return anyAnnMatch;

            // 3. Fallback when family exists in Generic Annotations with a single type or case-insensitive family match
            var sameFamily = new FilteredElementCollector(doc)
                .OfCategory(BuiltInCategory.OST_GenericAnnotation)
                .OfClass(typeof(FamilySymbol))
                .Cast<FamilySymbol>()
                .Where(fs => fs != null && fs.IsValidObject &&
                             string.Equals(fs.FamilyName, reqFam, StringComparison.OrdinalIgnoreCase))
                .ToList();
            if (sameFamily.Count == 1 && string.IsNullOrEmpty(reqType))
                return sameFamily[0];

            // Never compile .rfa for annotation symbols — emit structured error
            throw new BimmuxException(
                "DRAWING_SYMBOL_MISSING",
                $"Annotation symbol '{reqFam}:{reqType}' for '{syncKey}' is not loaded in the Revit document.",
                hint: "Load the required generic annotation family (.rfa) into the Revit project before applying.",
                retryable: false,
                syncKey: syncKey,
                field: "family_name");
        }

        internal static DrawingItemApplyResult UpsertAnnotationSymbolItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string familyName = JsonCodec.GetString(itemObj, "family_name", string.Empty)?.Trim() ?? string.Empty;
            string typeName = JsonCodec.GetString(itemObj, "type_name", string.Empty)?.Trim() ?? string.Empty;

            if (!itemObj.TryGetValue("at", out var atRaw) || !TryReadPoint2(atRaw, out double atU, out double atV))
            {
                throw new BimmuxException(
                    "INVALID_DRAWING",
                    $"annotation_symbol '{syncKey}' requires valid 'at' [x, y].",
                    syncKey: syncKey,
                    field: "at");
            }

            FamilySymbol sym = ResolveAnnotationSymbolType(doc, familyName, typeName, syncKey);
            if (!sym.IsActive)
            {
                sym.Activate();
                doc.Regenerate();
            }

            XYZ atXyz = frame.ProjectPoint(atU, atV, b.Ctx);
            double angleDeg = itemObj.TryGetValue("angle_deg", out var angObj) && angObj != null
                ? Convert.ToDouble(angObj, CultureInfo.InvariantCulture)
                : 0.0;
            bool mirrored = JsonCodec.GetBool(itemObj, "mirrored", false);

            tracked.TryGetValue(syncKey, out var existingRec);
            bool hadExisting = existingRec?.Element != null && existingRec.Element.IsValidObject &&
                               doc.GetElement(existingRec.Element.Id) != null;
            if (hadExisting)
                doc.Delete(existingRec.Element.Id);

            FamilyInstance inst = doc.Create.NewFamilyInstance(atXyz, sym, frame.View);
            if (inst == null)
            {
                throw new BimmuxException(
                    "REVIT_API_ERROR",
                    $"Revit returned null creating annotation_symbol '{syncKey}' ('{familyName}:{typeName}').",
                    syncKey: syncKey);
            }

            double rotRad = frame.ProjectAngleToRevitRad(angleDeg, b.Ctx);
            if (Math.Abs(rotRad) > 1e-6)
            {
                XYZ normal = frame.GetPlaneNormal().Normalize();
                var axis = Line.CreateBound(atXyz, atXyz + normal);
                ElementTransformUtils.RotateElement(doc, inst.Id, axis, rotRad);
            }

            if (mirrored)
            {
                try
                {
                    XYZ mirrorNormal = frame.GetPlaneRight(b.Ctx).Normalize();
                    var mirrorPlane = Plane.CreateByNormalAndOrigin(mirrorNormal, atXyz);
                    ElementTransformUtils.MirrorElements(doc, new List<ElementId> { inst.Id }, mirrorPlane, mirrorCopies: false);
                    doc.Regenerate();
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_SYMBOL_MIRROR_FAILED",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Annotation symbol '{syncKey}' ('{familyName}:{typeName}') could not be mirrored in place: {ex.Message}"
                    });
                }

                // Re-fetch to verify FamilyInstance remains valid after mirror
                var refreshed = doc.GetElement(inst.Id) as FamilyInstance;
                if (refreshed != null && refreshed.IsValidObject)
                    inst = refreshed;
            }

            if (itemObj.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> paramMap && paramMap.Count > 0)
            {
                foreach (var kv in paramMap)
                    TrySetParameter(b, inst, kv.Key, kv.Value, syncKey, isInstance: true);
            }

            ElementTracker.Write(inst, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(inst, adopted: false, frameJson: string.Empty);

            var res = new DrawingItemApplyResult { Action = hadExisting ? "recreated" : "created" };
            res.Elements.Add(inst);
            res.TrackedKeys.Add(syncKey);
            return res;
        }
    }
}
