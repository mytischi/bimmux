using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed unit tests for Scene/BIM IR v0.4 Phase 2b (ARC-216b):
    /// elevations, detail callouts, drafting views, sheets, titleblocks, viewports,
    /// annotation symbols, multi-pass orchestration, and vertical-view spot cut-edge fallback.
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class SheetsAndSymbolsTests
    {
        // ------------------------------------------------------------------
        // 1. Supported Phase 1 + 2a + 2b view and item kinds
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("floor_plan", true)]
        [InlineData("ceiling_plan", true)]
        [InlineData("section", true)]
        [InlineData("elevation", true)]
        [InlineData("detail", true)]
        [InlineData("drafting", true)]
        [InlineData("sheet", true)]
        [InlineData("three_d", false)]
        [InlineData("", false)]
        [InlineData(null, false)]
        public void IsSupportedDrawingViewKind_AcceptsAllPhase1And2bViews(string kind, bool expected)
        {
            Assert.Equal(expected, BimBuilder.IsSupportedDrawingViewKind(kind));
        }

        [Theory]
        [InlineData("text_note", true)]
        [InlineData("detail_line", true)]
        [InlineData("filled_region", true)]
        [InlineData("revision_cloud", true)]
        [InlineData("tag", true)]
        [InlineData("spot", true)]
        [InlineData("dimension", true)]
        [InlineData("viewport", true)]
        [InlineData("annotation_symbol", true)]
        [InlineData("schedule", false)]
        [InlineData("", false)]
        public void IsSupportedDrawingItemKind_AcceptsAllPhase1Through2bItems(string kind, bool expected)
        {
            Assert.Equal(expected, BimBuilder.IsSupportedDrawingItemKind(kind));
        }

        // ------------------------------------------------------------------
        // 2. Elevation marker azimuth delta calculation
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(0.0)]
        [InlineData(90.0)]
        [InlineData(180.0)]
        [InlineData(-90.0)]
        [InlineData(30.0)]
        [InlineData(-135.0)]
        public void ComputeElevationMarkerRotationRad_AlignsAnyInitialAzimuthToExpectedViewDir(double targetDeltaDeg)
        {
            // Simulate Revit ElevationMarker index 0 pointing along arbitrary initial azimuth (-X = (-1, 0, 0))
            var initialDir = (-1.0, 0.0, 0.0);
            double radExpected = targetDeltaDeg * (Math.PI / 180.0);
            var (ex, ey) = ViewCoordProjector.Rotate2D(initialDir.Item1, initialDir.Item2, radExpected);
            var expectedDir = (ex, ey, 0.0);

            double computedRad = ViewCoordProjector.ComputeElevationMarkerRotationRad(initialDir, expectedDir);
            var (rotX, rotY) = ViewCoordProjector.Rotate2D(initialDir.Item1, initialDir.Item2, computedRad);

            double dirDot = rotX * expectedDir.ex + rotY * expectedDir.ey;
            Assert.True(dirDot >= 0.999999, $"Expected dirDot >= 0.999999 for delta={targetDeltaDeg} deg, got {dirDot}");

            // Verify RightDirection = BasisY x ViewDirection = (0, 0, 1) x (rotX, rotY, 0) = (-rotY, rotX, 0)
            // Wait: canonical BasisZ = (Right.Y, -Right.X, 0) => Right = (-BasisZ.Y, BasisZ.X, 0)
            var rotRight = (-rotY, rotX);
            var expRight = (-expectedDir.ey, expectedDir.ex);
            double rightDot = rotRight.Item1 * expRight.Item1 + rotRight.Item2 * expRight.Item2;
            Assert.True(rightDot >= 0.999999, $"Expected rightDot >= 0.999999 for delta={targetDeltaDeg} deg, got {rightDot}");

            // Verify angle magnitude matches requested delta (modulo 360)
            double normExpected = targetDeltaDeg;
            while (normExpected <= -180.0) normExpected += 360.0;
            while (normExpected > 180.0) normExpected -= 360.0;
            double computedDeg = computedRad * (180.0 / Math.PI);
            if (Math.Abs(Math.Abs(normExpected) - 180.0) < 1e-6)
                Assert.Equal(180.0, Math.Abs(computedDeg), 6);
            else
                Assert.Equal(normExpected, computedDeg, 6);
        }

        [Fact]
        public void ComputeElevationMarkerRotationRad_IntegratesWithComputeSectionBoxUnderRotation30()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            double rotRad = 30.0 * (Math.PI / 180.0);
            var box = ViewCoordProjector.ComputeSectionBox(
                startX: 0.0, startY: 0.0,
                endX: 12000.0, endY: 0.0,
                nearIr: 0.0, farIr: 10000.0,
                zMinIr: -500.0, zMaxIr: 9000.0,
                toFeetFactor: toFt,
                originXFt: 5000.0 * toFt, originYFt: -3000.0 * toFt, originZFt: 1000.0 * toFt,
                rotationRad: rotRad);

            // Try all 4 cardinal initial Revit pointer azimuths; every one must align cleanly to box.BasisZ
            var initialPointers = new[]
            {
                (-1.0, 0.0, 0.0),
                (1.0, 0.0, 0.0),
                (0.0, 1.0, 0.0),
                (0.0, -1.0, 0.0)
            };

            foreach (var curDir in initialPointers)
            {
                double delta = ViewCoordProjector.ComputeElevationMarkerRotationRad(curDir, box.BasisZ);
                var (rx, ry) = ViewCoordProjector.Rotate2D(curDir.Item1, curDir.Item2, delta);
                double dot = rx * box.BasisZ.X + ry * box.BasisZ.Y;
                Assert.True(dot >= 0.999999);
            }
        }

        // ------------------------------------------------------------------
        // 3. Sheet paper-mm <-> Revit feet with non-zero P0 & coord_system invariance
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(0.0, 0.0, 210.0, 148.5)]
        [InlineData(0.25, -0.5, 420.0, 297.0)]
        [InlineData(-1.125, 2.75, 594.25, 419.75)]
        public void SheetMmToWorldFeet_RoundTripsWithNonZeroTitleblockOriginP0(
            double p0XFt,
            double p0YFt,
            double uMm,
            double vMm)
        {
            var world = ViewCoordProjector.SheetMmToWorldFeet(uMm, vMm, p0XFt, p0YFt);
            Assert.Equal(p0XFt + uMm / 304.8, world.X, 9);
            Assert.Equal(p0YFt + vMm / 304.8, world.Y, 9);
            Assert.Equal(0.0, world.Z, 9);

            var back = ViewCoordProjector.WorldFeetToSheetMm(world.X, world.Y, p0XFt, p0YFt);
            Assert.Equal(uMm, back.UMm, 6);
            Assert.Equal(vMm, back.VMm, 6);

            // Sheet projection takes no world coord_system offset/rotation; verify identical result regardless of model units/origin
            var alias = ViewCoordProjector.SheetMmToPaperFeet(uMm, vMm, p0XFt, p0YFt);
            Assert.Equal(world.X, alias.X, 12);
            Assert.Equal(world.Y, alias.Y, 12);
            Assert.Equal(world.Z, alias.Z, 12);
        }

        // ------------------------------------------------------------------
        // 4. Drafting view local (u, v) <-> Revit feet with coord_system invariance
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("mm", 1250.5, -480.25)]
        [InlineData("m", 2.75, -1.125)]
        public void DraftingToWorldFeet_RoundTripsIndependentOfWorldCoordSystem(string units, double u, double v)
        {
            double toFt = ViewCoordProjector.GetToFeetFactor(units);
            var viewOrigin = (1.5, -2.25, 0.0);
            var rightUnit = (1.0, 0.0, 0.0);
            var upUnit = (0.0, 1.0, 0.0);

            var pt = ViewCoordProjector.DraftingToWorldFeet(u, v, toFt, viewOrigin, rightUnit, upUnit);
            Assert.Equal(viewOrigin.Item1 + u * toFt, pt.X, 9);
            Assert.Equal(viewOrigin.Item2 + v * toFt, pt.Y, 9);
            Assert.Equal(0.0, pt.Z, 9);

            var back = ViewCoordProjector.WorldFeetToDrafting(pt.X, pt.Y, pt.Z, toFt, viewOrigin, rightUnit, upUnit);
            Assert.Equal(u, back.U, 6);
            Assert.Equal(v, back.V, 6);
        }

        // ------------------------------------------------------------------
        // 5. Viewport rotation_deg <-> SemanticViewportRotation enum mapping
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(0.0, "None", false)]
        [InlineData(360.0, "None", false)]
        [InlineData(-360.0, "None", false)]
        [InlineData(90.0, "Counterclockwise", false)]
        [InlineData(-270.0, "Counterclockwise", false)]
        [InlineData(-90.0, "Clockwise", false)]
        [InlineData(270.0, "Clockwise", false)]
        [InlineData(15.0, "None", true)]
        [InlineData(45.0, "None", true)]
        [InlineData(60.0, "Counterclockwise", true)]
        [InlineData(-60.0, "Clockwise", true)]
        [InlineData(180.0, "Counterclockwise", true)]
        [InlineData(-135.0, "Clockwise", true)]
        public void MapViewportRotation_HandlesOrthogonalAndFlagsNonOrthogonalAngles(
            double inputDeg,
            string expectedRotName,
            bool expectedApprox)
        {
            var expectedRot = (SemanticViewportRotation)Enum.Parse(typeof(SemanticViewportRotation), expectedRotName);
            var actual = ViewCoordProjector.MapViewportRotation(inputDeg, out bool isApprox);
            Assert.Equal(expectedRot, actual);
            Assert.Equal(expectedApprox, isApprox);
        }

        [Fact]
        public void ViewportRotationToDegrees_RoundTripsAllSupportedEnumValues()
        {
            Assert.Equal(0.0, ViewCoordProjector.ViewportRotationToDegrees(SemanticViewportRotation.None), 9);
            Assert.Equal(90.0, ViewCoordProjector.ViewportRotationToDegrees(SemanticViewportRotation.Counterclockwise), 9);
            Assert.Equal(-90.0, ViewCoordProjector.ViewportRotationToDegrees(SemanticViewportRotation.Clockwise), 9);

            foreach (SemanticViewportRotation rot in Enum.GetValues(typeof(SemanticViewportRotation)))
            {
                double deg = ViewCoordProjector.ViewportRotationToDegrees(rot);
                var back = ViewCoordProjector.MapViewportRotation(deg, out bool approx);
                Assert.False(approx);
                Assert.Equal(rot, back);
            }
        }

        // ------------------------------------------------------------------
        // 6. Titleblock paper-size best-match scoring & size inference
        // ------------------------------------------------------------------

        [Fact]
        public void MatchTitleBlockByPaperSize_SelectsBestMatchWithinToleranceAndRejectsFarSizes()
        {
            var candidates = new List<TitleBlockCandidate>
            {
                new TitleBlockCandidate(101, "TB_Generic", "A1 Landscape", 841.0, 594.0),
                new TitleBlockCandidate(102, "TB_Generic", "A3 Landscape Loose", 430.0, 302.0),
                new TitleBlockCandidate(103, "TB_Generic", "A3 Landscape Exact", 420.0, 297.0),
                new TitleBlockCandidate(104, "TB_Generic", "A3 Portrait", 297.0, 420.0),
                new TitleBlockCandidate(105, "TB_Generic", "Invalid Zero", 0.0, 0.0)
            };

            // Exact A3 landscape beats looser A3 landscape and A3 portrait
            Assert.Equal(2, ViewCoordProjector.MatchTitleBlockByPaperSize(candidates, 420.0, 297.0));

            // Slightly offset A3 landscape (426 x 300) matches loose (err 4,2 -> max 4) over exact (err 6,3 -> max 6)
            Assert.Equal(1, ViewCoordProjector.MatchTitleBlockByPaperSize(candidates, 426.0, 300.0));

            // Portrait A3 matches portrait candidate, never landscape
            Assert.Equal(3, ViewCoordProjector.MatchTitleBlockByPaperSize(candidates, 297.0, 420.0));

            // A2 (594 x 420) has no match within 15 mm tolerance -> -1 (blank sheet fallback)
            Assert.Equal(-1, ViewCoordProjector.MatchTitleBlockByPaperSize(candidates, 594.0, 420.0, toleranceMm: 15.0));
        }

        [Fact]
        public void PaperSizeNameInference_RecognizesIsoSizesAndPortraitToken()
        {
            Assert.Equal("A3", ViewCoordProjector.InferStandardPaperSizeName(420.0, 297.0));
            Assert.Equal("A1", ViewCoordProjector.InferStandardPaperSizeName(594.0, 841.0));
            Assert.Null(ViewCoordProjector.InferStandardPaperSizeName(500.0, 500.0));

            Assert.True(ViewCoordProjector.TryInferPaperSizeMmFromName("Metric Titleblock A2", out double w2, out double h2));
            Assert.Equal(594.0, w2, 6);
            Assert.Equal(420.0, h2, 6);

            Assert.True(ViewCoordProjector.TryInferPaperSizeMmFromName("Metric A3 Portrait", out double w3p, out double h3p));
            Assert.Equal(297.0, w3p, 6);
            Assert.Equal(420.0, h3p, 6);
        }

        // ------------------------------------------------------------------
        // 7. View & item multi-pass dependency ordering (incl. nested details)
        // ------------------------------------------------------------------

        [Fact]
        public void SortDrawingViewsForApply_OrdersPass1a1b1cAndNestedDetailsTopologically()
        {
            // Deliberately scrambled reverse dependency order
            var views = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "sheet/A101", ["kind"] = "sheet" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "detail/inner", ["kind"] = "detail", ["parent_view_key"] = "detail/outer" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "detail/outer", ["kind"] = "detail", ["parent_view_key"] = "elev/south" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "elev/south", ["kind"] = "elevation", ["host_view_key"] = "plan/L1" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "draft/legend", ["kind"] = "drafting" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "sec/A-A", ["kind"] = "section" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "plan/L1", ["kind"] = "floor_plan" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "rcp/L1", ["kind"] = "ceiling_plan" }
            };

            var sorted = SyncEngine.SortDrawingViewsForApply(views);
            var keys = sorted.Select(v => JsonCodec.GetString(v, "sync_key")).ToList();

            Assert.Equal(views.Count, keys.Count);

            // Pass 1a (drafting, section, floor_plan, ceiling_plan) all before elevation, details, and sheet
            int idxPlan = keys.IndexOf("plan/L1");
            int idxRcp = keys.IndexOf("rcp/L1");
            int idxSec = keys.IndexOf("sec/A-A");
            int idxDraft = keys.IndexOf("draft/legend");
            int idxElev = keys.IndexOf("elev/south");
            int idxOuterDetail = keys.IndexOf("detail/outer");
            int idxInnerDetail = keys.IndexOf("detail/inner");
            int idxSheet = keys.IndexOf("sheet/A101");

            Assert.True(idxPlan < idxElev, "floor_plan must precede elevation");
            Assert.True(idxRcp < idxElev, "Pass 1a ceiling_plan must precede Pass 1b elevation");
            Assert.True(idxSec < idxElev, "Pass 1a section must precede Pass 1b elevation");
            Assert.True(idxDraft < idxElev, "Pass 1a drafting must precede Pass 1b elevation");
            Assert.True(idxElev < idxOuterDetail, "elevation must precede its child detail callout");
            Assert.True(idxOuterDetail < idxInnerDetail, "outer detail must precede nested inner detail");
            Assert.True(idxInnerDetail < idxSheet, "Pass 1b details must precede Pass 1c sheet");
        }

        [Fact]
        public void SortDrawingViewsForApply_HandlesCyclicParentReferencesWithoutHanging()
        {
            var views = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "detail/a", ["kind"] = "detail", ["parent_view_key"] = "detail/b" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "detail/b", ["kind"] = "detail", ["parent_view_key"] = "detail/a" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "plan/L1", ["kind"] = "floor_plan" }
            };

            var sorted = SyncEngine.SortDrawingViewsForApply(views);
            Assert.Equal(3, sorted.Count);
            Assert.Equal("plan/L1", JsonCodec.GetString(sorted[0], "sync_key"));
        }

        [Fact]
        public void SortDrawingItemsForApply_OrdersPass2aUnhostedThen2bAssociativeThen2cViewports()
        {
            var items = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "vp/1", ["kind"] = "viewport" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "dim/1", ["kind"] = "dimension" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "sym/1", ["kind"] = "annotation_symbol" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "spot/1", ["kind"] = "spot" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "note/1", ["kind"] = "text_note" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "tag/1", ["kind"] = "tag" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "dl/1", ["kind"] = "detail_line" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "fr/1", ["kind"] = "filled_region" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "rc/1", ["kind"] = "revision_cloud" }
            };

            var sorted = SyncEngine.SortDrawingItemsForApply(items);
            var keys = sorted.Select(i => JsonCodec.GetString(i, "sync_key")).ToList();

            // Pass 2a: sym/1, note/1, dl/1, fr/1, rc/1 (stable order)
            Assert.Equal(new[] { "sym/1", "note/1", "dl/1", "fr/1", "rc/1" }, keys.Take(5).ToArray());
            // Pass 2b: dim/1, spot/1, tag/1 (stable order)
            Assert.Equal(new[] { "dim/1", "spot/1", "tag/1" }, keys.Skip(5).Take(3).ToArray());
            // Pass 2c: vp/1 last
            Assert.Equal("vp/1", keys[8]);
        }

        // ------------------------------------------------------------------
        // 8. Vertical-view spot elevation: edge-on face rejection + cut-edge fallback
        // ------------------------------------------------------------------

        [Fact]
        public void SpotHostSelection_VerticalSectionRejectsHorizontalSlabFaceAndPicksCutEdge()
        {
            // Vertical Section A-A looking North (+Y), so ViewDirection = (0, -1, 0)
            var sectionViewDir = new Vec3(0.0, -1.0, 0.0);

            // Horizontal floor slab top/bottom faces are edge-on in section (|normal . viewDir| == 0)
            Assert.False(DimensionReferenceScoring.IsFaceAcceptableForSpotInView(Vec3.BasisZ, sectionViewDir));
            Assert.False(DimensionReferenceScoring.IsFaceAcceptableForSpotInView(Vec3.BasisZ.Negate(), sectionViewDir));
            Assert.False(DimensionReferenceScoring.IsFaceAcceptableForSpotInView(Vec3.BasisX, sectionViewDir));
            // Vertical face facing viewer is acceptable (|normal . viewDir| == 1)
            Assert.True(DimensionReferenceScoring.IsFaceAcceptableForSpotInView(new Vec3(0.0, -1.0, 0.0), sectionViewDir));
            Assert.True(DimensionReferenceScoring.IsFaceAcceptableForSpotInView(new Vec3(0.0, 1.0, 0.0), sectionViewDir));

            // Target spot at top of slab on cut plane: (X=15 ft, Y=10 ft, Z=10 ft)
            var targetPt = new Vec3(15.0, 10.0, 10.0);

            var candidates = new List<SpotHostCandidate>
            {
                // 0: Horizontal top face projected directly at targetPt (distance 0!) — MUST BE REJECTED
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: targetPt, normal: Vec3.BasisZ, isRayHit: false),
                // 1: Horizontal bottom face — MUST BE REJECTED
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: new Vec3(15.0, 10.0, 9.3), normal: Vec3.BasisZ.Negate(), isRayHit: false),
                // 2: Vertical side edge at (15.0, 20.0, 9.8) (vertical tangent)
                new SpotHostCandidate(isFace: false, isEdge: true, worldPoint: new Vec3(15.0, 20.0, 9.8), normal: Vec3.BasisZ, isRayHit: false),
                // 3: South horizontal edge BEHIND the cut plane (Y=0 -> depth = +10 ft > 0)
                new SpotHostCandidate(isFace: false, isEdge: true, worldPoint: new Vec3(15.0, 0.0, 10.0), normal: Vec3.BasisX, isRayHit: false),
                // 4: North horizontal top cut edge IN VIEW (Y=20 ft -> depth = -10 ft <= 0, 2D plane dist = 0)
                new SpotHostCandidate(isFace: false, isEdge: true, worldPoint: new Vec3(15.0, 20.0, 10.0), normal: Vec3.BasisX, isRayHit: false)
            };

            int bestIdx = DimensionReferenceScoring.SelectBestSpotHostCandidateIndex(candidates, targetPt, sectionViewDir);
            Assert.Equal(4, bestIdx);
        }

        [Fact]
        public void SpotHostSelection_VerticalSectionPrefersInViewRayHitFaceOverEdgesAndBehindCutPlaneFaces()
        {
            var sectionViewDir = new Vec3(0.0, -1.0, 0.0);
            var targetPt = new Vec3(10.0, 10.0, 5.0);

            var candidates = new List<SpotHostCandidate>
            {
                // 0: Face BEHIND cut plane (Y=2 -> depth = +8 ft > 0)
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: new Vec3(10.0, 2.0, 5.0), normal: new Vec3(0.0, -1.0, 0.0), isRayHit: true),
                // 1: Horizontal edge-on face (rejected)
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: targetPt, normal: Vec3.BasisZ, isRayHit: false),
                // 2: Vertical wall face IN VIEW (Y=18 -> depth = -8 ft <= 0, normal facing viewer)
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: new Vec3(10.0, 18.0, 5.0), normal: new Vec3(0.0, -1.0, 0.0), isRayHit: true),
                // 3: Horizontal edge in view
                new SpotHostCandidate(isFace: false, isEdge: true, worldPoint: new Vec3(10.0, 18.0, 5.0), normal: Vec3.BasisX, isRayHit: false)
            };

            Assert.Equal(2, DimensionReferenceScoring.SelectBestSpotHostCandidateIndex(candidates, targetPt, sectionViewDir));
            // When edgesOnly fallback is requested, picks edge 3
            Assert.Equal(3, DimensionReferenceScoring.SelectBestSpotHostCandidateIndex(candidates, targetPt, sectionViewDir, edgesOnly: true));
        }

        [Fact]
        public void SpotHostSelection_PlanViewStillSelectsHorizontalSlabTopFace()
        {
            var planViewDir = Vec3.BasisZ;
            var targetPt = new Vec3(10.0, 10.0, 0.0);

            var candidates = new List<SpotHostCandidate>
            {
                // 0: Slab bottom face (normal -Z)
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: new Vec3(10.0, 10.0, -0.65), normal: Vec3.BasisZ.Negate(), isRayHit: true),
                // 1: Slab top face (normal +Z, facing plan viewer)
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: new Vec3(10.0, 10.0, 0.0), normal: Vec3.BasisZ, isRayHit: true),
                // 2: Vertical side face (edge-on in plan, rejected)
                new SpotHostCandidate(isFace: true, isEdge: false, worldPoint: new Vec3(10.0, 10.0, -0.3), normal: Vec3.BasisX, isRayHit: false)
            };

            Assert.Equal(1, DimensionReferenceScoring.SelectBestSpotHostCandidateIndex(candidates, targetPt, planViewDir));
        }

        // ------------------------------------------------------------------
        // 9. Frame JSON serialization for elevation + sheet
        // ------------------------------------------------------------------

        [Fact]
        public void ElevationAndSheetFrameJson_RoundTripMarkerIdAndOrigin()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            var box = ViewCoordProjector.ComputeSectionBox(
                0.0, 0.0, 10000.0, 0.0,
                nearIr: 100.0, farIr: 5000.0,
                zMinIr: -500.0, zMaxIr: 8000.0,
                toFeetFactor: toFt,
                originXFt: 0.0, originYFt: 0.0, originZFt: 0.0,
                rotationRad: 0.0);

            string elevJson = BimBuilder.SerializeSectionFrameJson(box, 100.0, kind: "elevation", markerId: 420123);
            Assert.True(BimBuilder.TryParseSectionFrameJson(elevJson, out var sw, out var ew, out var ru, out double nearIr));
            Assert.Equal(box.StartWorldFeet.X, sw.X, 6);
            Assert.Equal(box.EndWorldFeet.X, ew.X, 6);
            Assert.Equal(box.BasisX.X, ru.X, 6);
            Assert.Equal(100.0, nearIr, 6);
            Assert.True(BimBuilder.TryReadFrameJsonLong(elevJson, "marker_id", out long markerId));
            Assert.Equal(420123L, markerId);

            string sheetJson = BimBuilder.SerializeSheetFrameJson(0.5, -0.25);
            Assert.Equal("sheet", BimBuilder.TryReadFrameJsonString(sheetJson, "kind"));
        }

        // ------------------------------------------------------------------
        // 10. Mirrored annotation_symbol angle extraction round-trip
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(0.0, false)]
        [InlineData(30.0, false)]
        [InlineData(-45.0, false)]
        [InlineData(90.0, false)]
        [InlineData(180.0, false)]
        [InlineData(0.0, true)]
        [InlineData(30.0, true)]
        [InlineData(-45.0, true)]
        [InlineData(90.0, true)]
        [InlineData(180.0, true)]
        public void ExtractAnnotationSymbolAngleDeg_RoundTripsRotatedAndMirroredSymbols(double angleDeg, bool mirrored)
        {
            // Simulate UpsertAnnotationSymbolItem:
            // 1. Rotate BasisX = (1, 0) in (planeRight, planeUp) by angleDeg CCW -> (cos θ, sin θ)
            double rad = angleDeg * (Math.PI / 180.0);
            double bxRight = Math.Cos(rad);
            double bxUp = Math.Sin(rad);

            // 2. When mirrored, reflect across vertical plane with normal = planeRight -> (-cos θ, sin θ)
            if (mirrored)
                bxRight = -bxRight;

            double extracted = ViewCoordProjector.ExtractAnnotationSymbolAngleDeg(bxRight, bxUp, mirrored);
            Assert.Equal(angleDeg, extracted, 4);
        }

        // ------------------------------------------------------------------
        // 11. Elevation in-place update vs recreate decision
        // ------------------------------------------------------------------

        [Fact]
        public void ShouldRecreateElevationView_UpdatesInPlaceForPropertyChangesAndRecreatesOnMoveOrRotate()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            var origBox = ViewCoordProjector.ComputeSectionBox(
                0.0, 0.0, 10000.0, 0.0,
                nearIr: 0.0, farIr: 5000.0, zMinIr: -500.0, zMaxIr: 8000.0,
                toFeetFactor: toFt,
                originXFt: 0.0, originYFt: 0.0, originZFt: 0.0,
                rotationRad: 0.0);

            var origMarkFt = (5000.0 * toFt, -1500.0 * toFt);

            // 1. Non-positional change (far clip, z_range, scale, name) or lateral slide along same cut line:
            //    must NOT recreate (independent of Revit's scale-dependent live View.Origin head offset).
            var resizedBox = ViewCoordProjector.ComputeSectionBox(
                -1000.0, 0.0, 12000.0, 0.0,
                nearIr: 0.0, farIr: 12000.0, zMinIr: -1000.0, zMaxIr: 12000.0,
                toFeetFactor: toFt,
                originXFt: 0.0, originYFt: 0.0, originZFt: 0.0,
                rotationRad: 0.0);

            Assert.False(ViewCoordProjector.ShouldRecreateElevationView(
                liveViewDir: origBox.BasisZ,
                liveRightDir: origBox.BasisX,
                expectedViewDir: resizedBox.BasisZ,
                expectedRightDir: resizedBox.BasisX,
                priorCutOriginFt: origBox.CutPlaneOriginFeet,
                newCutOriginFt: resizedBox.CutPlaneOriginFeet,
                priorMarkFt: origMarkFt,
                newMarkFt: origMarkFt));

            // 2. Moving the cut line perpendicular to itself (Y shifted by 500 mm) MUST trigger recreate
            var shiftedCutBox = ViewCoordProjector.ComputeSectionBox(
                0.0, 500.0, 10000.0, 500.0,
                nearIr: 0.0, farIr: 5000.0, zMinIr: -500.0, zMaxIr: 8000.0,
                toFeetFactor: toFt,
                originXFt: 0.0, originYFt: 0.0, originZFt: 0.0,
                rotationRad: 0.0);

            Assert.True(ViewCoordProjector.ShouldRecreateElevationView(
                liveViewDir: origBox.BasisZ,
                liveRightDir: origBox.BasisX,
                expectedViewDir: shiftedCutBox.BasisZ,
                expectedRightDir: shiftedCutBox.BasisX,
                priorCutOriginFt: origBox.CutPlaneOriginFeet,
                newCutOriginFt: shiftedCutBox.CutPlaneOriginFeet,
                priorMarkFt: origMarkFt,
                newMarkFt: origMarkFt));

            // 3. Moving the explicit marker position (> 2 mm) MUST trigger recreate
            var movedMarkFt = (5200.0 * toFt, -1500.0 * toFt);
            Assert.True(ViewCoordProjector.ShouldRecreateElevationView(
                liveViewDir: origBox.BasisZ,
                liveRightDir: origBox.BasisX,
                expectedViewDir: origBox.BasisZ,
                expectedRightDir: origBox.BasisX,
                priorCutOriginFt: origBox.CutPlaneOriginFeet,
                newCutOriginFt: origBox.CutPlaneOriginFeet,
                priorMarkFt: origMarkFt,
                newMarkFt: movedMarkFt));

            // 4. Rotating or flipping the elevation direction MUST trigger recreate
            var flippedBox = ViewCoordProjector.ComputeSectionBox(
                10000.0, 0.0, 0.0, 0.0,
                nearIr: 0.0, farIr: 5000.0, zMinIr: -500.0, zMaxIr: 8000.0,
                toFeetFactor: toFt,
                originXFt: 0.0, originYFt: 0.0, originZFt: 0.0,
                rotationRad: 0.0);

            Assert.True(ViewCoordProjector.ShouldRecreateElevationView(
                liveViewDir: origBox.BasisZ,
                liveRightDir: origBox.BasisX,
                expectedViewDir: flippedBox.BasisZ,
                expectedRightDir: flippedBox.BasisX,
                priorCutOriginFt: origBox.CutPlaneOriginFeet,
                newCutOriginFt: flippedBox.CutPlaneOriginFeet,
                priorMarkFt: origMarkFt,
                newMarkFt: origMarkFt));
        }

        // ------------------------------------------------------------------
        // 12. Detail callout parent-view change & 180-degree flip detection
        // ------------------------------------------------------------------

        [Fact]
        public void ShouldRecreateDetailView_Detects180FlipAndParallelParentChange()
        {
            var planDir = (0.0, 0.0, 1.0);
            var secDirNorth = (0.0, -1.0, 0.0);
            var secDirSouth = (0.0, 1.0, 0.0);

            // 1. Same parent ID and aligned direction -> update in place
            Assert.False(ViewCoordProjector.ShouldRecreateDetailView(
                liveDetailViewDir: planDir,
                targetParentViewDir: planDir,
                liveCalloutParentId: 1001,
                targetParentId: 1001,
                priorParentViewKey: "plan/L1",
                targetParentViewKey: "plan/L1"));

            // 2. 180-degree flipped parent section (dot == -1.0) -> MUST recreate
            Assert.True(ViewCoordProjector.ShouldRecreateDetailView(
                liveDetailViewDir: secDirNorth,
                targetParentViewDir: secDirSouth,
                liveCalloutParentId: 2001,
                targetParentId: 2001,
                priorParentViewKey: "sec/A-A",
                targetParentViewKey: "sec/A-A"));

            // 3. Parallel parent view changed (plan/L1 id=1001 -> plan/L2 id=1002, dot == +1.0) -> MUST recreate
            Assert.True(ViewCoordProjector.ShouldRecreateDetailView(
                liveDetailViewDir: planDir,
                targetParentViewDir: planDir,
                liveCalloutParentId: 1001,
                targetParentId: 1002,
                priorParentViewKey: "plan/L1",
                targetParentViewKey: "plan/L2"));

            // 4. Fallback to priorParentViewKey when liveCalloutParentId is unavailable -> MUST recreate
            Assert.True(ViewCoordProjector.ShouldRecreateDetailView(
                liveDetailViewDir: planDir,
                targetParentViewDir: planDir,
                liveCalloutParentId: null,
                targetParentId: 1002,
                priorParentViewKey: "plan/L1",
                targetParentViewKey: "plan/L2"));
        }

        // ------------------------------------------------------------------
        // 13. Live-Revit fixes: viewport detail_number ordering & collision,
        //     unplaced "-" pull normalization, localized sheet BuiltInParameters
        // ------------------------------------------------------------------

        [Fact]
        public void SortDrawingItemsForApply_OrdersExplicitViewportDetailNumbersBeforeNull()
        {
            var items = new List<Dictionary<string, object>>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "vp/auto_a", ["kind"] = "viewport", ["detail_number"] = null },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "vp/num_3", ["kind"] = "viewport", ["detail_number"] = 3 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "vp/auto_b", ["kind"] = "viewport" },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "vp/num_1", ["kind"] = "viewport", ["detail_number"] = 1 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "vp/num_2", ["kind"] = "viewport", ["detail_number"] = 2 },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["sync_key"] = "note/1", ["kind"] = "text_note" }
            };

            var sorted = SyncEngine.SortDrawingItemsForApply(items);
            var keys = sorted.Select(i => JsonCodec.GetString(i, "sync_key")).ToList();

            Assert.Equal(new[] { "note/1", "vp/num_1", "vp/num_2", "vp/num_3", "vp/auto_a", "vp/auto_b" }, keys);
        }

        [Fact]
        public void PickNextUnusedDetailNumber_FindsSmallestAvailablePositiveInteger()
        {
            Assert.Equal("1", ViewCoordProjector.PickNextUnusedDetailNumber(Array.Empty<string>()));
            Assert.Equal("1", ViewCoordProjector.PickNextUnusedDetailNumber(null));
            Assert.Equal("3", ViewCoordProjector.PickNextUnusedDetailNumber(new[] { "1", "2" }));
            Assert.Equal("2", ViewCoordProjector.PickNextUnusedDetailNumber(new[] { "1", "3", "A1", "  ", null }));
            Assert.Equal("4", ViewCoordProjector.PickNextUnusedDetailNumber(new[] { " 1 ", "2", "3" }));
        }

        [Fact]
        public void PickTempReassignmentDetailNumber_ExcludesCurrentViewportNumberOnSwapAndNewViewport()
        {
            // Swap case: vpA currently holds "1", vpB currently holds "2"; updating vpB -> "1"
            // must NOT move vpA to "2" while vpB still holds "2" — must pick "3"!
            Assert.Equal("3", ViewCoordProjector.PickTempReassignmentDetailNumber(
                currentViewportNumber: "2",
                targetDetailNumber: "1",
                otherViewportNumbers: new[] { "1" }));

            // New viewport case: vpOld holds "2", newly created vpNew was auto-assigned "1" and requests "2";
            // must NOT move vpOld to "1" while vpNew still holds "1" — must pick "3"!
            Assert.Equal("3", ViewCoordProjector.PickTempReassignmentDetailNumber(
                currentViewportNumber: "1",
                targetDetailNumber: "2",
                otherViewportNumbers: new[] { "2" }));

            // With an extra viewport holding "3", skips to "4"
            Assert.Equal("4", ViewCoordProjector.PickTempReassignmentDetailNumber(
                currentViewportNumber: " 2 ",
                targetDetailNumber: "1",
                otherViewportNumbers: new[] { "1", "3" }));
        }

        [Theory]
        [InlineData(null, null)]
        [InlineData("", null)]
        [InlineData("   ", null)]
        [InlineData("-", null)]
        [InlineData(" - ", null)]
        [InlineData("--", null)]
        [InlineData("---", null)]
        [InlineData("1", "1")]
        [InlineData(" A-1 ", "A-1")]
        [InlineData("1-1", "1-1")]
        public void NormalizePulledViewDetailNumber_StripsRevitUnplacedDashPlaceholders(string raw, string expected)
        {
            Assert.Equal(expected, ViewCoordProjector.NormalizePulledViewDetailNumber(raw));
        }

        [Theory]
        [InlineData("Drawn By", "SHEET_DRAWN_BY")]
        [InlineData("  drawn by ", "SHEET_DRAWN_BY")]
        [InlineData("Checked By", "SHEET_CHECKED_BY")]
        [InlineData("Designed By", "SHEET_DESIGNED_BY")]
        [InlineData("Approved By", "SHEET_APPROVED_BY")]
        [InlineData("Sheet Issue Date", "SHEET_ISSUE_DATE")]
        [InlineData("Current Revision", "SHEET_CURRENT_REVISION")]
        [InlineData("Current Revision Date", "SHEET_CURRENT_REVISION_DATE")]
        [InlineData("Current Revision Description", "SHEET_CURRENT_REVISION_DESCRIPTION")]
        [InlineData("Разработал", null)]
        [InlineData("Custom_Param", null)]
        [InlineData("", null)]
        [InlineData(null, null)]
        public void ResolveSheetBuiltInParameterName_MapsStandardEnglishKeysForLocalizedRevit(string key, string expectedBip)
        {
            Assert.Equal(expectedBip, ViewCoordProjector.ResolveSheetBuiltInParameterName(key));
        }

        [Theory]
        // Project Name
        [InlineData("Project Name", "PROJECT_NAME")]
        [InlineData("  project_name  ", "PROJECT_NAME")]
        [InlineData("Наименование проекта", "PROJECT_NAME")]
        [InlineData("ИМЯ ПРОЕКТА", "PROJECT_NAME")]
        // Project Number
        [InlineData("Project Number", "PROJECT_NUMBER")]
        [InlineData("project_number", "PROJECT_NUMBER")]
        [InlineData("Номер проекта", "PROJECT_NUMBER")]
        // Project Status
        [InlineData("Project Status", "PROJECT_STATUS")]
        [InlineData("project_status", "PROJECT_STATUS")]
        [InlineData("Статус проекта", "PROJECT_STATUS")]
        // Project Issue Date
        [InlineData("Project Issue Date", "PROJECT_ISSUE_DATE")]
        [InlineData("Issue Date", "PROJECT_ISSUE_DATE")]
        [InlineData("project_issue_date", "PROJECT_ISSUE_DATE")]
        [InlineData("issue_date", "PROJECT_ISSUE_DATE")]
        [InlineData("Дата утверждения проекта", "PROJECT_ISSUE_DATE")]
        [InlineData("Дата выпуска проекта", "PROJECT_ISSUE_DATE")]
        // Client Name
        [InlineData("Client Name", "CLIENT_NAME")]
        [InlineData("client_name", "CLIENT_NAME")]
        [InlineData("Заказчик", "CLIENT_NAME")]
        [InlineData("Имя клиента", "CLIENT_NAME")]
        // Project Address
        [InlineData("Project Address", "PROJECT_ADDRESS")]
        [InlineData("project_address", "PROJECT_ADDRESS")]
        [InlineData("Адрес проекта", "PROJECT_ADDRESS")]
        // Building Name
        [InlineData("Building Name", "PROJECT_BUILDING_NAME")]
        [InlineData("building_name", "PROJECT_BUILDING_NAME")]
        [InlineData("Имя здания", "PROJECT_BUILDING_NAME")]
        [InlineData("Наименование здания", "PROJECT_BUILDING_NAME")]
        // Author
        [InlineData("Author", "PROJECT_AUTHOR")]
        [InlineData("author", "PROJECT_AUTHOR")]
        [InlineData("project_author", "PROJECT_AUTHOR")]
        [InlineData("Автор", "PROJECT_AUTHOR")]
        // Organization Name
        [InlineData("Organization Name", "PROJECT_ORGANIZATION_NAME")]
        [InlineData("organization_name", "PROJECT_ORGANIZATION_NAME")]
        [InlineData("Название организации", "PROJECT_ORGANIZATION_NAME")]
        [InlineData("Наименование организации", "PROJECT_ORGANIZATION_NAME")]
        // Organization Description
        [InlineData("Organization Description", "PROJECT_ORGANIZATION_DESCRIPTION")]
        [InlineData("organization_description", "PROJECT_ORGANIZATION_DESCRIPTION")]
        [InlineData("Описание организации", "PROJECT_ORGANIZATION_DESCRIPTION")]
        // Unmapped / invalid
        [InlineData("RUS_Custom_Code", null)]
        [InlineData("bip:PROJECT_NAME", null)]
        [InlineData("", null)]
        [InlineData("   ", null)]
        [InlineData(null, null)]
        public void ResolveProjectInfoBuiltInParameterName_MapsEnSnakeCaseAndRuAliases(string key, string expectedBip)
        {
            Assert.Equal(expectedBip, ViewCoordProjector.ResolveProjectInfoBuiltInParameterName(key));
        }

        [Fact]
        public void ResolveProjectInfoBuiltInParameterName_AllMappedNamesAreCompileTimeVerifiedBuiltInParameters()
        {
            var sampleAliases = new[]
            {
                "Project Name", "project_name", "Наименование проекта",
                "Project Number", "project_number", "Номер проекта",
                "Project Status", "project_status", "Статус проекта",
                "Project Issue Date", "Issue Date", "project_issue_date", "Дата утверждения проекта",
                "Client Name", "client_name", "Заказчик",
                "Project Address", "project_address", "Адрес проекта",
                "Building Name", "building_name", "Имя здания",
                "Author", "author", "Автор",
                "Organization Name", "organization_name", "Название организации",
                "Organization Description", "organization_description", "Описание организации"
            };

            var verifiedSet = new HashSet<string>(
                BimBuilder.CompileTimeVerifiedProjectInfoBuiltInParameterNames,
                StringComparer.Ordinal);
            Assert.Equal(10, verifiedSet.Count);

            var resolvedDistinct = new HashSet<string>(StringComparer.Ordinal);
            foreach (string alias in sampleAliases)
            {
                string bipName = ViewCoordProjector.ResolveProjectInfoBuiltInParameterName(alias);
                Assert.False(string.IsNullOrEmpty(bipName), $"Expected BuiltInParameter mapping for '{alias}'");
                Assert.Contains(bipName, verifiedSet);
                Assert.True(
                    BimBuilder.TryExtractBuiltInParameterName("bip:" + bipName, null, out string extracted),
                    $"Mapped BuiltInParameter '{bipName}' must be a valid bip identifier");
                Assert.Equal(bipName, extracted);
                resolvedDistinct.Add(bipName);
            }

            Assert.Equal(verifiedSet, resolvedDistinct);
        }

        [Fact]
        public void ResolveProjectInfoParameterWithStrategies_ResolvesEnglishIrOnLocalizedRussianRevit()
        {
            // Simulated Russian Revit ProjectInformation: display names are Russian only,
            // while BuiltInParameter lookup works regardless of UI language.
            var builtins = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["PROJECT_NAME"] = "bip_param:PROJECT_NAME",
                ["PROJECT_NUMBER"] = "bip_param:PROJECT_NUMBER",
                ["CLIENT_NAME"] = "bip_param:CLIENT_NAME"
            };
            var localizedDisplay = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["Наименование проекта"] = "display:ru_project_name",
                ["RUS_ProjectCode"] = "display:rus_project_code"
            };
            var customGuid = new Guid("22222222-3333-4444-5555-666666666666");

            string Resolve(string name, object val, out string effectiveKey) =>
                BimBuilder.ResolveProjectInfoParameterWithStrategies(
                    name,
                    val,
                    lookupByBuiltInName: k => builtins.TryGetValue(k, out var v) ? v : null,
                    lookupByGuid: g => g == customGuid ? "guid:custom_param" : null,
                    lookupByDisplayName: n => localizedDisplay.TryGetValue(n, out var v) ? v : null,
                    out effectiveKey);

            // 1. English IR key resolves via BuiltInParameter even when display name is Russian-only
            Assert.Equal("bip_param:PROJECT_NAME", Resolve("Project Name", "Office Pavilion", out string effEn));
            Assert.Equal("bip:PROJECT_NAME", effEn);

            // 2. snake_case IR key resolves via BuiltInParameter
            Assert.Equal("bip_param:PROJECT_NUMBER", Resolve("project_number", "PRJ-2026-01", out string effSnake));
            Assert.Equal("bip:PROJECT_NUMBER", effSnake);

            // 3. Russian IR key also resolves via BuiltInParameter (works on English Revit too)
            Assert.Equal("bip_param:CLIENT_NAME", Resolve("Заказчик", "City Corp", out string effRu));
            Assert.Equal("bip:CLIENT_NAME", effRu);

            // 4. Explicit guid: override takes precedence over alias mapping
            var guidVal = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["guid"] = customGuid.ToString(),
                ["value"] = "Custom Value"
            };
            Assert.Equal("guid:custom_param", Resolve("Project Name", guidVal, out string effGuid));
            Assert.Equal("Project Name", effGuid);

            // 5. Custom shared/display parameter falls through untouched
            Assert.Equal("display:rus_project_code", Resolve("RUS_ProjectCode", "CODE-01", out string effCustom));
            Assert.Equal("RUS_ProjectCode", effCustom);
        }

        [Theory]
        [InlineData(true, null, false, true)]
        [InlineData(true, -2000080L, false, true)] // Any ViewSpecific instance (even if model category) -> skip in 3D pull
        [InlineData(false, ViewCoordProjector.BuiltInCategoryGenericAnnotationId, false, true)] // OST_GenericAnnotation -> skip
        [InlineData(false, ViewCoordProjector.BuiltInCategoryTitleBlocksId, false, true)]       // OST_TitleBlocks -> skip
        [InlineData(false, -2000510L, true, true)]                                              // Annotation CategoryType -> skip
        [InlineData(false, -2000080L, false, false)]                                            // 3D Furniture FamilyInstance -> keep
        [InlineData(false, -2000151L, false, false)]                                            // 3D Generic Model -> keep
        [InlineData(false, null, false, false)]
        public void ShouldSkipFamilyInstanceIn3DPull_ExcludesViewSpecificAndAnnotationSymbols(
            bool viewSpecific,
            long? categoryId,
            bool isAnnotationCategory,
            bool expectedSkip)
        {
            Assert.Equal(
                expectedSkip,
                ViewCoordProjector.ShouldSkipFamilyInstanceIn3DPull(viewSpecific, categoryId, isAnnotationCategory));
        }

        // ------------------------------------------------------------------
        // 14. Sheet viewport projected crop-center registration (#63)
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("FloorPlan", true)]
        [InlineData("CeilingPlan", true)]
        [InlineData("Section", true)]
        [InlineData("Elevation", true)]
        [InlineData("Detail", true)]
        [InlineData("DraftingView", false)]
        [InlineData("DrawingSheet", false)]
        [InlineData("ThreeD", false)]
        [InlineData("Legend", false)]
        [InlineData("Schedule", false)]
        [InlineData("", false)]
        [InlineData(null, false)]
        public void IsCropRegisteredViewportViewType_MatchesCroppedModel2DViewsOnly(string viewTypeName, bool expected)
        {
            Assert.Equal(expected, ViewCoordProjector.IsCropRegisteredViewportViewType(viewTypeName));
        }

        [Theory]
        // Section A-A: Level head protrudes +6 mm right (+3.0 mm half-shift), Grid bubbles +17 mm top (+8.5 mm half-shift)
        [InlineData(250.0, 420.0, 3.0, 8.5)]
        // South Elevation: Level head protrudes +7 mm right (+3.5 mm half-shift), Grid bubbles +18 mm top (+9.0 mm half-shift)
        [InlineData(780.0, 420.0, 3.5, 9.0)]
        // Floor Plan: mild asymmetry (+0.5 mm, +2.5 mm)
        [InlineData(300.0, 620.0, 0.5, 2.5)]
        // Rotated 90 deg CCW section viewport: protrusion rotates (-9.0 mm X, +3.5 mm Y)
        [InlineData(600.0, 300.0, -9.0, 3.5)]
        // Symmetric view (0 protrusion): zero shift needed
        [InlineData(210.0, 148.5, 0.0, 0.0)]
        public void ComputeAdjustedViewportBoxCenter_EliminatesRegistrationOffsetAndIsRoundTripIdempotent(
            double targetCenterXMm,
            double targetCenterYMm,
            double boxMinusCropOffsetXMm,
            double boxMinusCropOffsetYMm)
        {
            const double p0XFt = 0.125;
            const double p0YFt = -0.25;
            double fpm = ViewCoordProjector.FeetPerMm;

            var targetFt = ViewCoordProjector.SheetMmToWorldFeet(targetCenterXMm, targetCenterYMm, p0XFt, p0YFt);
            double offsetXFt = boxMinusCropOffsetXMm * fpm;
            double offsetYFt = boxMinusCropOffsetYMm * fpm;

            // Step 1: Initial Viewport.Create(doc, sheetId, viewId, targetFt) places GetBoxCenter() at targetFt.
            // Because annotations/grid bubbles/level heads shift BoxCenter by +offset from the model CropBox center,
            // the projected crop center initially lands at (targetFt - offset) — reproducing Issue #63's ~9 mm drift!
            var initialBoxCenterFt = (targetFt.X, targetFt.Y);
            var initialCropCenterFt = (initialBoxCenterFt.X - offsetXFt, initialBoxCenterFt.Y - offsetYFt);

            // Step 2: Apply computes adjusted SetBoxCenter target
            var adjustedBoxCenterFt = ViewCoordProjector.ComputeAdjustedViewportBoxCenter(
                initialBoxCenterFt,
                initialCropCenterFt,
                (targetFt.X, targetFt.Y));

            Assert.Equal(targetFt.X + offsetXFt, adjustedBoxCenterFt.X, 9);
            Assert.Equal(targetFt.Y + offsetYFt, adjustedBoxCenterFt.Y, 9);

            // Step 3: After vp.SetBoxCenter(adjustedBoxCenterFt), projected crop center sits at (adjustedBoxCenterFt - offset)
            var alignedCropCenterFt = (X: adjustedBoxCenterFt.X - offsetXFt, Y: adjustedBoxCenterFt.Y - offsetYFt);
            var pulledMm = ViewCoordProjector.WorldFeetToSheetMm(alignedCropCenterFt.X, alignedCropCenterFt.Y, p0XFt, p0YFt);
            Assert.Equal(targetCenterXMm, pulledMm.UMm, 6);
            Assert.Equal(targetCenterYMm, pulledMm.VMm, 6);

            // Step 4: Round-trip idempotency (Apply -> Pull -> Apply): second apply computes 0 delta!
            var secondTargetFt = ViewCoordProjector.SheetMmToWorldFeet(pulledMm.UMm, pulledMm.VMm, p0XFt, p0YFt);
            var secondBoxCenterFt = ViewCoordProjector.ComputeAdjustedViewportBoxCenter(
                adjustedBoxCenterFt,
                alignedCropCenterFt,
                (secondTargetFt.X, secondTargetFt.Y));
            Assert.Equal(adjustedBoxCenterFt.X, secondBoxCenterFt.X, 9);
            Assert.Equal(adjustedBoxCenterFt.Y, secondBoxCenterFt.Y, 9);
        }

        [Fact]
        public void TryCompute2DBoundsCenter_HandlesRotatedAndSplitCropBoundariesAndRejectsInvalidInput()
        {
            // Standard rectangle [10..30, 5..15] -> center (20, 10)
            var rectPts = new (double X, double Y)[]
            {
                (10.0, 5.0), (30.0, 5.0), (30.0, 15.0), (10.0, 15.0)
            };
            Assert.True(ViewCoordProjector.TryCompute2DBoundsCenter(rectPts, out double rx, out double ry));
            Assert.Equal(20.0, rx, 9);
            Assert.Equal(10.0, ry, 9);

            // 30-degree rotated rectangle centered at (20, 10) -> AABB center is still exact (20, 10)
            double rad = 30.0 * (Math.PI / 180.0);
            var rotPts = rectPts.Select(p =>
            {
                var (dx, dy) = ViewCoordProjector.Rotate2D(p.X - 20.0, p.Y - 10.0, rad);
                return (20.0 + dx, 10.0 + dy);
            }).ToList();
            Assert.True(ViewCoordProjector.TryCompute2DBoundsCenter(rotPts, out double rtx, out double rty));
            Assert.Equal(20.0, rtx, 9);
            Assert.Equal(10.0, rty, 9);

            // Split crop (two disjoint regions [0..10, 0..10] and [20..30, 0..10]) -> combined center (15, 5)
            var splitPts = new (double X, double Y)[]
            {
                (0.0, 0.0), (10.0, 10.0),
                (20.0, 0.0), (30.0, 10.0),
                (double.NaN, 5.0) // non-finite entries skipped safely
            };
            Assert.True(ViewCoordProjector.TryCompute2DBoundsCenter(splitPts, out double sx, out double sy));
            Assert.Equal(15.0, sx, 9);
            Assert.Equal(5.0, sy, 9);

            // Empty or all-invalid input returns false
            Assert.False(ViewCoordProjector.TryCompute2DBoundsCenter(Array.Empty<(double, double)>(), out _, out _));
            Assert.False(ViewCoordProjector.TryCompute2DBoundsCenter(new[] { (double.NaN, 0.0), (double.PositiveInfinity, 1.0) }, out _, out _));
        }
    }
}
