using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed unit tests for Scene/BIM IR v0.4 Drawings Engine (ARC-214b-2).
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class DrawingsV04Tests
    {
        // ------------------------------------------------------------------
        // 1. Schema version gate & DRAWING_REQUIRES_V04
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("0.1", true)]
        [InlineData("0.2", true)]
        [InlineData("0.3", true)]
        [InlineData("0.4", true)]
        [InlineData("0.5", false)]
        [InlineData("", false)]
        [InlineData(null, false)]
        public void SchemaVersion_IsSupported_AcceptsV01ThroughV04(string version, bool expected)
        {
            Assert.Equal(expected, SyncEngine.IsSupportedSchemaVersion(version));
        }

        [Fact]
        public void ValidateSchemaVersion_Accepts04WithDrawingsAndAnnotationTypes()
        {
            var ir = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = "0.4",
                ["annotation_types"] = new List<object>(),
                ["drawings"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["complete"] = false,
                    ["views"] = new List<object>(),
                    ["items"] = new List<object>()
                }
            };

            var ex = Record.Exception(() => SyncEngine.ValidateSchemaVersion(ir));
            Assert.Null(ex);
        }

        [Theory]
        [InlineData("0.1")]
        [InlineData("0.2")]
        [InlineData("0.3")]
        public void ValidateSchemaVersion_RejectsDrawingsOnPre04WithDrawingRequiresV04(string ver)
        {
            var ir = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = ver,
                ["drawings"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["complete"] = false,
                    ["views"] = new List<object>(),
                    ["items"] = new List<object>()
                }
            };

            var ex = Assert.Throws<BimmuxException>(() => SyncEngine.ValidateSchemaVersion(ir));
            Assert.Equal("DRAWING_REQUIRES_V04", ex.ErrorCode);
        }

        [Fact]
        public void ValidateSchemaVersion_RejectsAnnotationTypesOn03WithDrawingRequiresV04()
        {
            var ir = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = "0.3",
                ["annotation_types"] = new List<object>()
            };

            var ex = Assert.Throws<BimmuxException>(() => SyncEngine.ValidateSchemaVersion(ir));
            Assert.Equal("DRAWING_REQUIRES_V04", ex.ErrorCode);
        }

        [Fact]
        public void ValidateSchemaVersion_RejectsUnknownVersionWithInvalidSchemaVersion()
        {
            var ir = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = "0.9"
            };

            var ex = Assert.Throws<BimmuxException>(() => SyncEngine.ValidateSchemaVersion(ir));
            Assert.Equal("INVALID_SCHEMA_VERSION", ex.ErrorCode);
        }

        // ------------------------------------------------------------------
        // 2. ViewCoordProjector math (plan, section, sheet, drafting)
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("mm", 1250.0, -3400.0, 5000.0, 2500.0, 1200.0, 30.0)]
        [InlineData("m", 4.25, 8.75, 10.0, -5.0, 3.0, 30.0)]
        [InlineData("mm", -7890.5, 4321.25, 0.0, 0.0, 0.0, 0.0)]
        public void ViewCoordProjector_PlanRoundTrip_WithinHalfMmWithOffsetAndRotation30(
            string units,
            double u,
            double v,
            double basePlusOffsetX,
            double basePlusOffsetY,
            double levelElevIr,
            double rotationDeg)
        {
            double toFt = ViewCoordProjector.GetToFeetFactor(units);
            double oxFt = basePlusOffsetX * toFt;
            double oyFt = basePlusOffsetY * toFt;
            double elevFt = levelElevIr * toFt;
            double rotRad = rotationDeg * (Math.PI / 180.0);

            var world = ViewCoordProjector.PlanToWorldFeet(u, v, toFt, oxFt, oyFt, rotRad, elevFt);
            Assert.Equal(elevFt, world.Z, 9);

            var back = ViewCoordProjector.WorldFeetToPlan(world.X, world.Y, toFt, oxFt, oyFt, rotRad);
            double mmScale = units == "m" ? 1000.0 : 1.0;
            Assert.True(Math.Abs(back.U - u) * mmScale < 0.5, $"U drift {(back.U - u) * mmScale} mm >= 0.5 mm");
            Assert.True(Math.Abs(back.V - v) * mmScale < 0.5, $"V drift {(back.V - v) * mmScale} mm >= 0.5 mm");
        }

        [Fact]
        public void ViewCoordProjector_PlanCropCorners_PreservesDimensionsUnderRotation30()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            double oxFt = 5000.0 * toFt;
            double oyFt = 2000.0 * toFt;
            double rotRad = 30.0 * (Math.PI / 180.0);
            double elevFt = 3000.0 * toFt;

            var corners = ViewCoordProjector.PlanCropCornersWorldFeet(
                1000.0, 500.0, 13000.0, 9500.0, toFt, oxFt, oyFt, rotRad, elevFt);

            Assert.Equal(4, corners.Length);
            double edge01Mm = Math.Sqrt(
                Math.Pow(corners[1].X - corners[0].X, 2) + Math.Pow(corners[1].Y - corners[0].Y, 2)) * 304.8;
            double edge12Mm = Math.Sqrt(
                Math.Pow(corners[2].X - corners[1].X, 2) + Math.Pow(corners[2].Y - corners[1].Y, 2)) * 304.8;

            Assert.InRange(Math.Abs(edge01Mm - 12000.0), 0.0, 0.01);
            Assert.InRange(Math.Abs(edge12Mm - 9000.0), 0.0, 0.01);
            foreach (var c in corners)
                Assert.Equal(elevFt, c.Z, 9);
        }

        [Fact]
        public void ViewCoordProjector_PlanAngle_RoundTripsWithRotation30()
        {
            double rotRad = 30.0 * (Math.PI / 180.0);
            double revitRad = ViewCoordProjector.ProjectPlanAngleToRevitRad(15.0, rotRad);
            Assert.Equal(45.0 * (Math.PI / 180.0), revitRad, 9);

            double backDeg = ViewCoordProjector.ProjectPlanAngleFromRevitDeg(revitRad, rotRad);
            Assert.Equal(15.0, backDeg, 6);
        }

        [Fact]
        public void ViewCoordProjector_SectionBox_RightHandedBasisAndLookLeft()
        {
            // Section line running East from (0, 3000) to (12000, 3000) with zero rotation
            // Must look North (+Y = to the left of the line), so BasisZ (toward viewer) = (0, -1, 0)
            double toFt = ViewCoordProjector.FeetPerMm;
            var box = ViewCoordProjector.ComputeSectionBox(
                startX: 0.0, startY: 3000.0,
                endX: 12000.0, endY: 3000.0,
                nearIr: 200.0, farIr: 8000.0,
                zMinIr: -500.0, zMaxIr: 9500.0,
                toFeetFactor: toFt,
                originXFt: 0.0, originYFt: 0.0, originZFt: 0.0,
                rotationRad: 0.0);

            Assert.Equal(1.0, box.BasisDeterminant(), 9);
            Assert.Equal(1.0, box.BasisX.X, 9);
            Assert.Equal(0.0, box.BasisX.Y, 9);
            Assert.Equal(0.0, box.BasisX.Z, 9);
            Assert.Equal(0.0, box.BasisY.X, 9);
            Assert.Equal(0.0, box.BasisY.Y, 9);
            Assert.Equal(1.0, box.BasisY.Z, 9);
            Assert.Equal(0.0, box.BasisZ.X, 9);
            Assert.Equal(-1.0, box.BasisZ.Y, 9);
            Assert.Equal(0.0, box.BasisZ.Z, 9);
            Assert.Equal(0.0, box.LookDirection.X, 9);
            Assert.Equal(1.0, box.LookDirection.Y, 9);

            Assert.Equal(-6000.0 * toFt, box.MinFeet.X, 9);
            Assert.Equal(6000.0 * toFt, box.MaxFeet.X, 9);
            Assert.Equal(-500.0 * toFt, box.MinFeet.Y, 9);
            Assert.Equal(9500.0 * toFt, box.MaxFeet.Y, 9);
            Assert.Equal(-8000.0 * toFt, box.MinFeet.Z, 9);
            Assert.Equal(-200.0 * toFt, box.MaxFeet.Z, 9);

            // Cut plane sits at line + near * LookDirection = (6000, 3200, 0)
            Assert.Equal(6000.0 * toFt, box.CutPlaneOriginFeet.X, 9);
            Assert.Equal(3200.0 * toFt, box.CutPlaneOriginFeet.Y, 9);
            Assert.Equal(0.0, box.CutPlaneOriginFeet.Z, 9);

            // CreateSection input frame: right-handed (-Right, Up, +LookDirection), Min.Z = near, Max.Z = far
            Assert.Equal(1.0, box.CreateBasisDeterminant(), 9);
            Assert.Equal(-box.BasisX.X, box.CreateBasisX.X, 9);
            Assert.Equal(-box.BasisX.Y, box.CreateBasisX.Y, 9);
            Assert.Equal(-box.BasisX.Z, box.CreateBasisX.Z, 9);
            Assert.Equal(0.0, box.CreateBasisY.X, 9);
            Assert.Equal(0.0, box.CreateBasisY.Y, 9);
            Assert.Equal(1.0, box.CreateBasisY.Z, 9);
            Assert.Equal(box.LookDirection.X, box.CreateBasisZ.X, 9);
            Assert.Equal(box.LookDirection.Y, box.CreateBasisZ.Y, 9);
            Assert.Equal(box.LookDirection.Z, box.CreateBasisZ.Z, 9);
            Assert.Equal(-6000.0 * toFt, box.CreateMinFeet.X, 9);
            Assert.Equal(6000.0 * toFt, box.CreateMaxFeet.X, 9);
            Assert.Equal(-500.0 * toFt, box.CreateMinFeet.Y, 9);
            Assert.Equal(9500.0 * toFt, box.CreateMaxFeet.Y, 9);
            Assert.Equal(200.0 * toFt, box.CreateMinFeet.Z, 9);
            Assert.Equal(8000.0 * toFt, box.CreateMaxFeet.Z, 9);
        }

        [Fact]
        public void ViewCoordProjector_SectionCreateFrame_CrossProductMatchesLookDirAndReexpressesIntoPostCreateCropBox()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            double rotRad = 30.0 * (Math.PI / 180.0);
            double nearIr = 250.0;
            double farIr = 8250.0;
            double zMinIr = -500.0;
            double zMaxIr = 9500.0;

            var box = ViewCoordProjector.ComputeSectionBox(
                startX: 1000.0, startY: 3000.0,
                endX: 13000.0, endY: 7000.0,
                nearIr: nearIr, farIr: farIr,
                zMinIr: zMinIr, zMaxIr: zMaxIr,
                toFeetFactor: toFt,
                originXFt: 5000.0 * toFt, originYFt: -2000.0 * toFt, originZFt: 1000.0 * toFt,
                rotationRad: rotRad);

            // Verify CreateBasisX x CreateBasisY == CreateBasisZ == LookDirection and CreateBasisX == -BasisX
            double cx = box.CreateBasisX.Y * box.CreateBasisY.Z - box.CreateBasisX.Z * box.CreateBasisY.Y;
            double cy = box.CreateBasisX.Z * box.CreateBasisY.X - box.CreateBasisX.X * box.CreateBasisY.Z;
            double cz = box.CreateBasisX.X * box.CreateBasisY.Y - box.CreateBasisX.Y * box.CreateBasisY.X;
            Assert.Equal(box.CreateBasisZ.X, cx, 9);
            Assert.Equal(box.CreateBasisZ.Y, cy, 9);
            Assert.Equal(box.CreateBasisZ.Z, cz, 9);
            Assert.Equal(box.LookDirection.X, box.CreateBasisZ.X, 9);
            Assert.Equal(box.LookDirection.Y, box.CreateBasisZ.Y, 9);
            Assert.Equal(box.LookDirection.Z, box.CreateBasisZ.Z, 9);
            Assert.Equal(1.0, box.CreateBasisDeterminant(), 9);
            Assert.Equal(-box.BasisX.X, box.CreateBasisX.X, 9);
            Assert.Equal(-box.BasisX.Y, box.CreateBasisX.Y, 9);
            Assert.Equal(-box.BasisX.Z, box.CreateBasisX.Z, 9);
            Assert.Equal(nearIr * toFt, box.CreateMinFeet.Z, 9);
            Assert.Equal(farIr * toFt, box.CreateMaxFeet.Z, 9);

            // Verify CreateSection cut plane (Origin + CreateMin.Z * CreateBasisZ) matches CutPlaneOriginFeet
            Assert.Equal(box.CutPlaneOriginFeet.X, box.OriginFeet.X + box.CreateMinFeet.Z * box.CreateBasisZ.X, 9);
            Assert.Equal(box.CutPlaneOriginFeet.Y, box.OriginFeet.Y + box.CreateMinFeet.Z * box.CreateBasisZ.Y, 9);
            Assert.Equal(box.CutPlaneOriginFeet.Z, box.OriginFeet.Z + box.CreateMinFeet.Z * box.CreateBasisZ.Z, 9);

            // Simulate Revit's post-create CropBox.Transform:
            // origin = start on cut plane at bottom Z = StartWorldFeet + near * LookDir + (0, 0, zMinFt),
            // basis = canonical (Right, Up, -LookDir) = (BasisX, BasisY, BasisZ).
            double nearFt = nearIr * toFt;
            double farFt = farIr * toFt;
            double zMinFt = zMinIr * toFt;
            double zMaxFt = zMaxIr * toFt;
            var postCreateOrigin = (
                box.StartWorldFeet.X + nearFt * box.LookDirection.X,
                box.StartWorldFeet.Y + nearFt * box.LookDirection.Y,
                box.StartWorldFeet.Z + zMinFt);

            var (reMin, reMax) = ViewCoordProjector.ReexpressBoxBoundsIntoExistingFrame(
                box.OriginFeet, box.BasisX, box.BasisY, box.BasisZ, box.MinFeet, box.MaxFeet,
                postCreateOrigin, box.BasisX, box.BasisY, box.BasisZ);

            // Must land on exact Revit post-create bounds: Min = (0, 0, -(far - near)), Max = (L, zMax - zMin, 0)
            Assert.Equal(0.0, reMin.X, 9);
            Assert.Equal(0.0, reMin.Y, 9);
            Assert.Equal(-(farFt - nearFt), reMin.Z, 9);
            Assert.Equal(box.LengthFeet, reMax.X, 9);
            Assert.Equal(zMaxFt - zMinFt, reMax.Y, 9);
            Assert.Equal(0.0, reMax.Z, 9);

            // Also check near == 0 case where postCreateOrigin == start + (0, 0, zMinFt)
            var zeroNearBox = ViewCoordProjector.ComputeSectionBox(
                startX: 1000.0, startY: 3000.0,
                endX: 13000.0, endY: 7000.0,
                nearIr: 0.0, farIr: farIr,
                zMinIr: zMinIr, zMaxIr: zMaxIr,
                toFeetFactor: toFt,
                originXFt: 5000.0 * toFt, originYFt: -2000.0 * toFt, originZFt: 1000.0 * toFt,
                rotationRad: rotRad);
            var zeroNearOrigin = (
                zeroNearBox.StartWorldFeet.X,
                zeroNearBox.StartWorldFeet.Y,
                zeroNearBox.StartWorldFeet.Z + zMinFt);
            var (zMinRe, zMaxRe) = ViewCoordProjector.ReexpressBoxBoundsIntoExistingFrame(
                zeroNearBox.OriginFeet, zeroNearBox.BasisX, zeroNearBox.BasisY, zeroNearBox.BasisZ,
                zeroNearBox.MinFeet, zeroNearBox.MaxFeet,
                zeroNearOrigin, zeroNearBox.BasisX, zeroNearBox.BasisY, zeroNearBox.BasisZ);

            Assert.Equal(0.0, zMinRe.X, 9);
            Assert.Equal(0.0, zMinRe.Y, 9);
            Assert.Equal(-farFt, zMinRe.Z, 9);
            Assert.Equal(zeroNearBox.LengthFeet, zMaxRe.X, 9);
            Assert.Equal(zMaxFt - zMinFt, zMaxRe.Y, 9);
            Assert.Equal(0.0, zMaxRe.Z, 9);
        }

        [Fact]
        public void ViewCoordProjector_SectionRoundTrip_WithinHalfMmWithBasePointOffsetAndRotation30()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            // Non-zero base point + offset: (15000, -8500, 2400) mm and rotation = 30 deg
            double oxFt = (10000.0 + 5000.0) * toFt;
            double oyFt = (-10000.0 + 1500.0) * toFt;
            double ozFt = (2000.0 + 400.0) * toFt;
            double rotRad = 30.0 * (Math.PI / 180.0);

            var box = ViewCoordProjector.ComputeSectionBox(
                startX: 1000.0, startY: 3000.0,
                endX: 13000.0, endY: 7000.0,
                nearIr: 250.0, farIr: 8000.0,
                zMinIr: -500.0, zMaxIr: 9500.0,
                toFeetFactor: toFt,
                originXFt: oxFt, originYFt: oyFt, originZFt: ozFt,
                rotationRad: rotRad);

            // Right-handed check under arbitrary angle + rotation_deg=30
            Assert.Equal(1.0, box.BasisDeterminant(), 9);

            // Project (u = 4250 mm along section line, v = 3150 mm world Z above origin)
            // onto the cut plane shifted by near = 250 mm along LookDirection
            double u = 4250.0;
            double v = 3150.0;
            var worldOnCut = ViewCoordProjector.SectionToWorldFeet(
                u, v, toFt,
                box.StartWorldFeet, box.BasisX, ozFt,
                viewOriginFt: box.CutPlaneOriginFeet,
                viewDirUnit: box.BasisZ);

            // World Z must equal ozFt + v * toFt (never rotated into XY!)
            Assert.Equal(ozFt + v * toFt, worldOnCut.Z, 9);

            // Point must lie strictly on the cut plane
            double planeDistFt =
                (worldOnCut.X - box.CutPlaneOriginFeet.X) * box.BasisZ.X +
                (worldOnCut.Y - box.CutPlaneOriginFeet.Y) * box.BasisZ.Y +
                (worldOnCut.Z - box.CutPlaneOriginFeet.Z) * box.BasisZ.Z;
            Assert.True(Math.Abs(planeDistFt) < 1e-9);

            // Inverse round-trip must recover (u, v) well within 0.5 mm
            var back = ViewCoordProjector.WorldFeetToSection(
                worldOnCut.X, worldOnCut.Y, worldOnCut.Z,
                toFt, box.StartWorldFeet, box.BasisX, ozFt);

            Assert.True(Math.Abs(back.U - u) < 0.5, $"Section U drift {back.U - u} mm >= 0.5 mm");
            Assert.True(Math.Abs(back.V - v) < 0.5, $"Section V drift {back.V - v} mm >= 0.5 mm");
        }

        [Fact]
        public void ViewCoordProjector_SheetPaperMm_BypassesWorldCoordContext()
        {
            var pt = ViewCoordProjector.SheetMmToPaperFeet(420.5, 297.0);
            Assert.Equal(420.5 / 304.8, pt.X, 9);
            Assert.Equal(297.0 / 304.8, pt.Y, 9);
            Assert.Equal(0.0, pt.Z, 9);

            var back = ViewCoordProjector.PaperFeetToSheetMm(pt.X, pt.Y);
            Assert.Equal(420.5, back.UMm, 6);
            Assert.Equal(297.0, back.VMm, 6);
        }

        [Fact]
        public void SectionFrameJson_RoundTripsExactWorldStartAndRight()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            var box = ViewCoordProjector.ComputeSectionBox(
                0, 3000, 12000, 3000, 100, 6000, -500, 8000, toFt, 10.0, 20.0, 3.0, Math.PI / 6.0);

            string json = BimBuilder.SerializeSectionFrameJson(box, 100.0);
            Assert.True(BimBuilder.TryParseSectionFrameJson(json, out var sw, out var ew, out var ru, out double nearIr));
            Assert.Equal(box.StartWorldFeet.X, sw.X, 6);
            Assert.Equal(box.StartWorldFeet.Y, sw.Y, 6);
            Assert.Equal(box.EndWorldFeet.X, ew.X, 6);
            Assert.Equal(box.BasisX.X, ru.X, 6);
            Assert.Equal(box.BasisX.Y, ru.Y, 6);
            Assert.Equal(100.0, nearIr, 6);
        }

        // ------------------------------------------------------------------
        // 3. Drawing tracking schemas & Prune safety matrix
        // ------------------------------------------------------------------

        [Fact]
        public void DrawingSchemaGuid_IsDistinctAndSourceSuffixAppendedSafely()
        {
            Assert.Equal(new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0006"), ElementTracker.DrawingSchemaGuid);
            Assert.NotEqual(ElementTracker.SchemaGuid, ElementTracker.DrawingSchemaGuid);
            Assert.NotEqual(ElementTracker.OwnershipSchemaGuid, ElementTracker.DrawingSchemaGuid);
            Assert.Equal("bimcraft:sample#drawings", ElementTracker.GetDrawingsSourceId("bimcraft:sample"));
            Assert.Equal("bimcraft:sample#drawings", ElementTracker.GetDrawingsSourceId("bimcraft:sample#drawings"));
            Assert.Equal(string.Empty, ElementTracker.GetDrawingsSourceId("   "));
        }

        [Fact]
        public void IsPrunable_3DElementPrune_AlwaysRejectsViewsViewportsAndViewSpecificElements()
        {
            var seen = new HashSet<string>(StringComparer.Ordinal);

            // Even if source_id matches identically, any View/Viewport/ViewSpecific is NEVER pruned by 3D prune
            Assert.False(SyncEngine.IsPrunable(
                trackedKey: "view/L1",
                trackedSourceId: "bimcraft:sample",
                sourceId: "bimcraft:sample",
                seenKeys: seen,
                isViewOrViewSpecific: true));

            // F1 guard: drawing source_id ("<source>#drawings") is never pruned by 3D prune even if flag were false
            Assert.False(SyncEngine.IsPrunable(
                trackedKey: "note/1",
                trackedSourceId: "bimcraft:sample#drawings",
                sourceId: "bimcraft:sample",
                seenKeys: seen,
                isViewOrViewSpecific: false));

            // Normal 3D element still prunable
            Assert.True(SyncEngine.IsPrunable(
                trackedKey: "wall/old",
                trackedSourceId: "bimcraft:sample",
                sourceId: "bimcraft:sample",
                seenKeys: seen,
                isViewOrViewSpecific: false));
        }

        [Fact]
        public void IsDrawingPrunable_EnforcesAll7SafetyConditions()
        {
            var present = new HashSet<string>(StringComparer.Ordinal) { "wall/1", "view/kept", "line/kept" };
            const string src = "bimcraft:sample";
            const string drwSrc = "bimcraft:sample#drawings";

            // 1. Normal drawing item -> prunable
            Assert.True(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out string reason1));
            Assert.Null(reason1);

            // 2. drawings.complete == false -> NEVER prune
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: false,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));

            // 3. Adopted view -> NEVER prune, emits DRAWING_VIEW_KEPT
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "view/adopted_L1",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: true, isAdoptedView: true,
                hasUntrackedViewSpecificElements: false, out string adoptedReason));
            Assert.Equal("DRAWING_VIEW_KEPT", adoptedReason);

            // 4. Non-adopted view with untracked view-specific elements -> NEVER prune, emits DRAWING_VIEW_KEPT
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "view/has_user_notes",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: true, isAdoptedView: false,
                hasUntrackedViewSpecificElements: true, out string untrackedReason));
            Assert.Equal("DRAWING_VIEW_KEPT", untrackedReason);

            // 5. Non-adopted empty view -> prunable
            Assert.True(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "view/empty_orphan",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: true, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out string emptyViewReason));
            Assert.Null(emptyViewReason);

            // 6. Any drawing item failed -> prune disabled
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 1, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));

            // 7. Batch incomplete -> prune disabled
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: false,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));

            // 8. --only filter mismatch -> skip; match -> prune
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: new List<string> { "line/*" }, batchComplete: true,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));
            Assert.True(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: new List<string> { "note/*" }, batchComplete: true,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));

            // 9. Wrong source_id (e.g. 3D source or another project) -> NEVER prune
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: "other:proj#drawings", trackedKey: "note/orphaned",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));

            // 10. Sub-key of a still-present polyline ("line/kept#2") -> NOT prunable
            Assert.False(SyncEngine.IsDrawingPrunable(
                prune: true, drawingsPresent: true, drawingsComplete: true,
                sourceId: src, trackedSourceId: drwSrc, trackedKey: "line/kept#2",
                allPresentBaseKeys: present, onlyPatterns: null, batchComplete: true,
                drawingFailedCount: 0, isView: false, isAdoptedView: false,
                hasUntrackedViewSpecificElements: false, out _));
        }

        // ------------------------------------------------------------------
        // 4. Polyline <sync_key>#<i> sub-key grouping & text normalization
        // ------------------------------------------------------------------

        [Fact]
        public void PolylineSubKeys_BuildParseAndGroupInNumericIndexOrder()
        {
            Assert.Equal("dl/poly#0", ViewCoordProjector.BuildSubKey("dl/poly", 0));
            Assert.Equal("dl/poly#12", ViewCoordProjector.BuildSubKey("dl/poly", 12));

            Assert.True(ViewCoordProjector.TryParseSubKey("dl/poly#12", out string baseKey, out int idx));
            Assert.Equal("dl/poly", baseKey);
            Assert.Equal(12, idx);

            Assert.False(ViewCoordProjector.TryParseSubKey("dl/single", out string plainBase, out _));
            Assert.Equal("dl/single", plainBase);
            Assert.Equal("dl/poly", ViewCoordProjector.GetBaseSyncKey("dl/poly#3"));

            var entries = new List<(string SyncKey, string Label)>
            {
                ("dl/poly#10", "seg10"),
                ("dl/single", "only"),
                ("dl/poly#2", "seg2"),
                ("dl/poly#0", "seg0"),
                ("dl/poly#1", "seg1")
            };

            var groups = ViewCoordProjector.GroupSubKeyItems(entries);
            Assert.Equal(2, groups.Count);
            Assert.Equal("dl/poly", groups[0].BaseKey);
            Assert.Equal(new[] { "seg0", "seg1", "seg2", "seg10" }, groups[0].Items);
            Assert.Equal("dl/single", groups[1].BaseKey);
            Assert.Equal(new[] { "only" }, groups[1].Items);
        }

        [Fact]
        public void TextNewlineNormalization_RoundTripsBetweenIrAndRevit()
        {
            const string irText = "Line 1\nLine 2\nLine 3";
            string revitText = ViewCoordProjector.NormalizeTextToRevit(irText);
            Assert.Equal("Line 1\rLine 2\rLine 3", revitText);
            Assert.DoesNotContain("\n", revitText);

            string backToIr = ViewCoordProjector.NormalizeTextFromRevit(revitText);
            Assert.Equal(irText, backToIr);

            // Also normalizes CRLF cleanly in both directions
            Assert.Equal("A\rB", ViewCoordProjector.NormalizeTextToRevit("A\r\nB"));
            Assert.Equal("A\nB", ViewCoordProjector.NormalizeTextFromRevit("A\r\nB"));
        }

        [Fact]
        public void TextSizeVariantAndFillDashesAndPenClamping_BehaveAsSpecified()
        {
            string variant = ViewCoordProjector.FormatTextSizeVariantName("Note 2.5", 3.5);
            Assert.Equal("Note 2.5 @3.5mm", variant);
            Assert.True(ViewCoordProjector.TryParseTextSizeVariantName(variant, out string baseName, out double sizeMm));
            Assert.Equal("Note 2.5", baseName);
            Assert.Equal(3.5, sizeMm, 6);
            Assert.False(ViewCoordProjector.TryParseTextSizeVariantName("Note 2.5", out _, out _));

            var segs = ViewCoordProjector.ConvertFillGridDashesToRevitSegmentsFeet(new[] { 3.0, -1.5, 0.0, -1.5 });
            Assert.Equal(4, segs.Count);
            Assert.Equal(3.0 / 304.8, segs[0], 9);
            Assert.Equal(1.5 / 304.8, segs[1], 9);
            Assert.Equal(0.0, segs[2], 9);
            Assert.Equal(1.5 / 304.8, segs[3], 9);

            Assert.Equal(1, ViewCoordProjector.ClampRevitLineWeight(0, out bool cLow));
            Assert.True(cLow);
            Assert.Equal(16, ViewCoordProjector.ClampRevitLineWeight(24, out bool cHigh));
            Assert.True(cHigh);
            Assert.Equal(5, ViewCoordProjector.ClampRevitLineWeight(5, out bool cOk));
            Assert.False(cOk);
        }

        [Fact]
        public void ReexpressBoxBoundsIntoExistingFrame_PreservesExactWorldBoundsUnderShiftedCropBox()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            double rotRad = 30.0 * (Math.PI / 180.0);

            // Original section created at [0..10000] along X with z=[0..6000], near=0, far=5000
            var origBox = ViewCoordProjector.ComputeSectionBox(
                0.0, 3000.0, 10000.0, 3000.0,
                nearIr: 0.0, farIr: 5000.0, zMinIr: 0.0, zMaxIr: 6000.0,
                toFeetFactor: toFt,
                originXFt: 5000.0 * toFt, originYFt: -2000.0 * toFt, originZFt: 1000.0 * toFt,
                rotationRad: rotRad);

            // Existing Revit CropBox.Transform origin is shifted laterally along Right, vertically in Z, and along ViewDir
            double shiftRightFt = 1200.0 * toFt;
            double shiftUpFt = 2500.0 * toFt;
            double shiftViewDirFt = -300.0 * toFt;
            var existingOrigin = (
                origBox.OriginFeet.X + shiftRightFt * origBox.BasisX.X + shiftUpFt * origBox.BasisY.X + shiftViewDirFt * origBox.BasisZ.X,
                origBox.OriginFeet.Y + shiftRightFt * origBox.BasisX.Y + shiftUpFt * origBox.BasisY.Y + shiftViewDirFt * origBox.BasisZ.Y,
                origBox.OriginFeet.Z + shiftRightFt * origBox.BasisX.Z + shiftUpFt * origBox.BasisY.Z + shiftViewDirFt * origBox.BasisZ.Z);

            // Updated section slides laterally along same cut plane to [2000..14000], near=250, far=8000, z=[-500..9500]
            var desiredBox = ViewCoordProjector.ComputeSectionBox(
                2000.0, 3000.0, 14000.0, 3000.0,
                nearIr: 250.0, farIr: 8000.0, zMinIr: -500.0, zMaxIr: 9500.0,
                toFeetFactor: toFt,
                originXFt: 5000.0 * toFt, originYFt: -2000.0 * toFt, originZFt: 1000.0 * toFt,
                rotationRad: rotRad);

            var (reMin, reMax) = ViewCoordProjector.ReexpressBoxBoundsIntoExistingFrame(
                desiredBox.OriginFeet, desiredBox.BasisX, desiredBox.BasisY, desiredBox.BasisZ,
                desiredBox.MinFeet, desiredBox.MaxFeet,
                existingOrigin, origBox.BasisX, origBox.BasisY, origBox.BasisZ);

            // World min and max corners reconstructed via existingOrigin + reMin/reMax must match desiredBox exactly!
            static (double X, double Y, double Z) ToWorld(
                (double X, double Y, double Z) o,
                (double X, double Y, double Z) bx,
                (double X, double Y, double Z) by,
                (double X, double Y, double Z) bz,
                (double X, double Y, double Z) p) => (
                    o.X + p.X * bx.X + p.Y * by.X + p.Z * bz.X,
                    o.Y + p.X * bx.Y + p.Y * by.Y + p.Z * bz.Y,
                    o.Z + p.X * bx.Z + p.Y * by.Z + p.Z * bz.Z);

            var expectedMinW = ToWorld(desiredBox.OriginFeet, desiredBox.BasisX, desiredBox.BasisY, desiredBox.BasisZ, desiredBox.MinFeet);
            var expectedMaxW = ToWorld(desiredBox.OriginFeet, desiredBox.BasisX, desiredBox.BasisY, desiredBox.BasisZ, desiredBox.MaxFeet);
            var actualMinW = ToWorld(existingOrigin, origBox.BasisX, origBox.BasisY, origBox.BasisZ, reMin);
            var actualMaxW = ToWorld(existingOrigin, origBox.BasisX, origBox.BasisY, origBox.BasisZ, reMax);

            Assert.InRange(Math.Abs(actualMinW.X - expectedMinW.X) * 304.8, 0.0, 1e-6);
            Assert.InRange(Math.Abs(actualMinW.Y - expectedMinW.Y) * 304.8, 0.0, 1e-6);
            Assert.InRange(Math.Abs(actualMinW.Z - expectedMinW.Z) * 304.8, 0.0, 1e-6);
            Assert.InRange(Math.Abs(actualMaxW.X - expectedMaxW.X) * 304.8, 0.0, 1e-6);
            Assert.InRange(Math.Abs(actualMaxW.Y - expectedMaxW.Y) * 304.8, 0.0, 1e-6);
            Assert.InRange(Math.Abs(actualMaxW.Z - expectedMaxW.Z) * 304.8, 0.0, 1e-6);
        }

        [Fact]
        public void PulledAnnotationRefsAndModelBackgroundGuard_PreventDanglingRefsAndExceptions()
        {
            var emittedPatterns = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "Dash" };

            // Emitted pattern survives; omitted/empty-segment pattern becomes null (never dangling)
            Assert.Equal("Dash", SyncEngine.ResolveEmittedAnnotationRef("Dash", emittedPatterns));
            Assert.Null(SyncEngine.ResolveEmittedAnnotationRef("OmittedPattern", emittedPatterns));
            Assert.Null(SyncEngine.ResolveEmittedAnnotationRef(null, emittedPatterns));

            var defaultStyle = SyncEngine.BuildPulledLineStyleDefinition(
                "Thin Lines", pen: 0, colorRgb: new List<object> { 0, 0, 0 },
                candidatePatternName: "OmittedPattern", emittedLinePatterns: emittedPatterns);
            Assert.Equal("line_style", defaultStyle["kind"]);
            Assert.Equal("Thin Lines", defaultStyle["name"]);
            Assert.Equal(1, defaultStyle["pen"]);
            Assert.Null(defaultStyle["pattern"]);

            var dashedStyle = SyncEngine.BuildPulledLineStyleDefinition(
                "Thin Dash", pen: 2, colorRgb: new List<object> { 0, 0, 0 },
                candidatePatternName: "Dash", emittedLinePatterns: emittedPatterns);
            Assert.Equal("Dash", dashedStyle["pattern"]);

            // FilledRegionType.BackgroundPatternId rejects Model-only fill patterns
            Assert.True(BimBuilder.ShouldSkipModelPatternForFilledRegionBackground(hasDraftingPattern: false, hasModelPattern: true));
            Assert.False(BimBuilder.ShouldSkipModelPatternForFilledRegionBackground(hasDraftingPattern: true, hasModelPattern: true));
            Assert.False(BimBuilder.ShouldSkipModelPatternForFilledRegionBackground(hasDraftingPattern: true, hasModelPattern: false));
            Assert.False(BimBuilder.ShouldSkipModelPatternForFilledRegionBackground(hasDraftingPattern: false, hasModelPattern: false));
        }
    }
}
