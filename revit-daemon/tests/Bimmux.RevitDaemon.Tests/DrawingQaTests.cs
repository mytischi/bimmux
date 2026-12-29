using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless pure-managed unit tests for Stream C:
    /// adopted plan crop (S2), opening dims (P2), door hinge side (P1/R7), tag text drift (P3/R6),
    /// revision cloud paper-to-model scale &amp; drift (P7), filled region boundary style (P8),
    /// elevation far round-trip &amp; mark/host_view_key (P10/E3), non-sheet PNG margin padding (X3/F1),
    /// and DrawingQa rules R1–R7.
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class DrawingQaTests
    {
        // ------------------------------------------------------------------
        // 1. S2: Adopted plan view explicit crop policy
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(false, false, false, true)]  // non-adopted, null crop, no template -> may clear crop
        [InlineData(false, true, false, true)]   // non-adopted, explicit crop, no template -> apply crop
        [InlineData(true, false, false, false)]  // adopted, null crop, no template -> leave existing crop untouched
        [InlineData(true, true, false, true)]    // adopted, explicit crop, no template -> APPLY explicit crop (S2 fix!)
        [InlineData(false, false, true, false)]  // template locks crop
        [InlineData(false, true, true, false)]   // template locks crop
        [InlineData(true, false, true, false)]   // template locks crop
        [InlineData(true, true, true, false)]    // template locks crop
        public void ShouldApplyPlanCrop_CoversAllAdoptedExplicitAndTemplateCases(
            bool adopted,
            bool hasExplicitCrop,
            bool hasViewTemplate,
            bool expected)
        {
            Assert.Equal(expected, BimBuilder.ShouldApplyPlanCrop(adopted, hasExplicitCrop, hasViewTemplate));
        }

        [Fact]
        public void TryReadPlanCropBounds_AcceptsBothArrayAndMinMaxDictShapes()
        {
            var arrayCrop = new List<object>
            {
                new List<object> { -1000.0, -500.0 },
                new List<object> { 12000.0, 9000.0 }
            };
            Assert.True(BimBuilder.TryReadPlanCropBounds(arrayCrop, out double u0, out double v0, out double u1, out double v1));
            Assert.Equal(-1000.0, u0, 6);
            Assert.Equal(-500.0, v0, 6);
            Assert.Equal(12000.0, u1, 6);
            Assert.Equal(9000.0, v1, 6);

            var dictCrop = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["min"] = new List<object> { 100.0, 200.0 },
                ["max"] = new List<object> { 5000.0, 4000.0 }
            };
            Assert.True(BimBuilder.TryReadPlanCropBounds(dictCrop, out u0, out v0, out u1, out v1));
            Assert.Equal(100.0, u0, 6);
            Assert.Equal(200.0, v0, 6);
            Assert.Equal(5000.0, u1, 6);
            Assert.Equal(4000.0, v1, 6);

            Assert.False(BimBuilder.TryReadPlanCropBounds(null, out _, out _, out _, out _));
            Assert.False(BimBuilder.TryReadPlanCropBounds(new List<object>(), out _, out _, out _, out _));
        }

        // ------------------------------------------------------------------
        // 2. P2: Pulled opening Width / Height parameters & opening_dims_mm
        // ------------------------------------------------------------------

        [Fact]
        public void ApplyPulledOpeningDimensions_PopulatesUnitTaggedParamsAndExtensionWithoutOverwritingExisting()
        {
            var doorObj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "door/d1",
                ["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["ifc"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["class"] = "IfcDoor" }
                }
            };

            SyncEngine.ApplyPulledOpeningDimensions(doorObj, 900.0, 2100.0);

            var p = Assert.IsType<Dictionary<string, object>>(doorObj["parameters"]);
            var widthObj = Assert.IsType<Dictionary<string, object>>(p["Width"]);
            Assert.Equal(900.0, Convert.ToDouble(widthObj["value"]), 2);
            Assert.Equal("mm", widthObj["unit"]);
            var heightObj = Assert.IsType<Dictionary<string, object>>(p["Height"]);
            Assert.Equal(2100.0, Convert.ToDouble(heightObj["value"]), 2);
            Assert.Equal("mm", heightObj["unit"]);

            var ext = Assert.IsType<Dictionary<string, object>>(doorObj["extensions"]);
            Assert.True(ext.ContainsKey("ifc"));
            var dims = Assert.IsType<List<object>>(ext["opening_dims_mm"]);
            Assert.Equal(2, dims.Count);
            Assert.Equal(900.0, Convert.ToDouble(dims[0]), 2);
            Assert.Equal(2100.0, Convert.ToDouble(dims[1]), 2);

            // Round-trip through ParameterValueConverter under non-mm document units (e.g. units: "m")
            // must convert 900 mm / 2100 mm to exact feet (NOT 900 m / 2100 m!)
            double meterDocUnitsToFeet = ViewCoordProjector.GetToFeetFactor("m");
            ParameterValueConverter.UnwrapValueAndUnit(p["Width"], out object unwrappedW, out string unitW);
            Assert.Equal("mm", unitW);
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(
                unwrappedW, unitW, DoubleParameterKind.Length, meterDocUnitsToFeet, out double wFt, out _));
            Assert.Equal(900.0 / 304.8, wFt, 6);

            ParameterValueConverter.UnwrapValueAndUnit(p["Height"], out object unwrappedH, out string unitH);
            Assert.Equal("mm", unitH);
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(
                unwrappedH, unitH, DoubleParameterKind.Length, meterDocUnitsToFeet, out double hFt, out _));
            Assert.Equal(2100.0 / 304.8, hFt, 6);

            // Existing Width parameter must not be overwritten
            var winObj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["parameters"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["Width"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["value"] = 1450.0, ["unit"] = "mm" }
                }
            };
            SyncEngine.ApplyPulledOpeningDimensions(winObj, 1500.0, 1600.0);
            var wp = (Dictionary<string, object>)winObj["parameters"];
            var existingW = Assert.IsType<Dictionary<string, object>>(wp["Width"]);
            Assert.Equal(1450.0, Convert.ToDouble(existingW["value"]), 2);
            var addedH = Assert.IsType<Dictionary<string, object>>(wp["Height"]);
            Assert.Equal(1600.0, Convert.ToDouble(addedH["value"]), 2);
            Assert.Equal("mm", addedH["unit"]);
        }

        // ------------------------------------------------------------------
        // 3. P1 / R7: Physical Door Hinge Side across all 4 cardinal walls
        // ------------------------------------------------------------------

        [Theory]
        // Wall +X: (0,0) -> (4000,0), door at (2000,0)
        [InlineData(0, 0, 4000, 0, 2000, 0, 1550, 0, "start")]
        [InlineData(0, 0, 4000, 0, 2000, 0, 2450, 0, "end")]
        // Wall -X: (4000,0) -> (0,0), door at (2000,0)
        [InlineData(4000, 0, 0, 0, 2000, 0, 2450, 0, "start")]
        [InlineData(4000, 0, 0, 0, 2000, 0, 1550, 0, "end")]
        // Wall +Y: (0,0) -> (0,4000), door at (0,2000)
        [InlineData(0, 0, 0, 4000, 0, 2000, 0, 1550, "start")]
        [InlineData(0, 0, 0, 4000, 0, 2000, 0, 2450, "end")]
        // Wall -Y: (0,4000) -> (0,0), door at (0,2000)
        [InlineData(0, 4000, 0, 0, 0, 2000, 0, 2450, "start")]
        [InlineData(0, 4000, 0, 0, 0, 2000, 0, 1550, "end")]
        // Hinge slightly offset normal to wall face (typical jamb face offset)
        [InlineData(0, 0, 4000, 0, 2000, 0, 2450, 100, "end")]
        [InlineData(0, 0, 4000, 0, 2000, 0, 1550, -100, "start")]
        public void ClassifyDoorHingeSide_AllFourCardinalOrientationsAndBothSides(
            double wx0, double wy0, double wx1, double wy1,
            double dx, double dy, double hx, double hy,
            string expected)
        {
            string side = DrawingQaEngine.ClassifyDoorHingeSide((wx0, wy0), (wx1, wy1), (dx, dy), (hx, hy));
            Assert.Equal(expected, side);
        }

        [Fact]
        public void ClassifyDoorHingeSide_ReturnsNullForDegenerateWallOrCenteredHinge()
        {
            Assert.Null(DrawingQaEngine.ClassifyDoorHingeSide((1000, 1000), (1000, 1000), (1000, 1000), (1450, 1000)));
            Assert.Null(DrawingQaEngine.ClassifyDoorHingeSide((0, 0), (4000, 0), (2000, 0), (2000, 100)));
        }

        [Fact]
        public void ApplyPulledDoorHingeExtensions_WritesXyMmAndSide()
        {
            var obj = new Dictionary<string, object>(StringComparer.Ordinal);
            SyncEngine.ApplyPulledDoorHingeExtensions(obj, (2450.25, 150.5), "end");

            var ext = Assert.IsType<Dictionary<string, object>>(obj["extensions"]);
            var xy = Assert.IsType<List<object>>(ext["hinge_xy_mm"]);
            Assert.Equal(2450.25, Convert.ToDouble(xy[0]), 2);
            Assert.Equal(150.5, Convert.ToDouble(xy[1]), 2);
            Assert.Equal("end", ext["hinge_side"]);
        }

        // ------------------------------------------------------------------
        // 4. P3 / R6: Tag TagText drift detection
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("W-01", "12", true)]
        [InlineData("W-01", "W-01", false)]
        [InlineData("  W-01  ", "W-01 ", false)]
        [InlineData("D-01", "", true)]
        [InlineData("D-01", null, true)]
        [InlineData("", "12", false)]
        [InlineData(null, "12", false)]
        [InlineData("   ", "12", false)]
        public void CheckTagTextDrift_DetectsMismatchIgnoringOuterWhitespace(string expectedText, string actualText, bool expectedDrift)
        {
            Assert.Equal(expectedDrift, AssociativeAnnotationHelpers.CheckTagTextDrift(expectedText, actualText));
        }

        [Fact]
        public void BuildTagTextDriftWarning_EmitsStructuredPayload()
        {
            var warn = AssociativeAnnotationHelpers.BuildTagTextDriftWarning(
                "tag/window_1", "W-01", "12", "Mark", "M_Window Tag");
            Assert.NotNull(warn);
            Assert.Equal("DRAWING_TAG_TEXT_DRIFT", warn["code"]);
            Assert.Equal("tag/window_1", warn["sync_key"]);
            Assert.Equal("W-01", warn["expected"]);
            Assert.Equal("12", warn["actual"]);
            Assert.Equal("Mark", warn["field"]);
            Assert.Equal("M_Window Tag", warn["tag_family"]);

            Assert.Null(AssociativeAnnotationHelpers.BuildTagTextDriftWarning(
                "tag/window_1", "W-01", "W-01", "Mark", "M_Window Tag"));
        }

        // ------------------------------------------------------------------
        // 5. P7 / P8: RevisionCloud PaperFeetToModelMm & FilledRegion boundary style
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(20.0 / 304.8, 10, 200.0)]
        [InlineData(20.0 / 304.8, 100, 2000.0)]
        [InlineData(20.0 / 304.8, 1, 20.0)]
        [InlineData(10.0 / 304.8, 50, 500.0)]
        [InlineData(20.0 / 304.8, 0, 20.0)] // zero/invalid scale clamps to 1
        public void PaperFeetToModelMm_ConvertsPaperFeetUsingViewScale(double spacingFt, int viewScale, double expectedModelMm)
        {
            Assert.Equal(expectedModelMm, ViewCoordProjector.PaperFeetToModelMm(spacingFt, viewScale), 4);
        }

        [Fact]
        public void DoesRevisionCloudArcLengthDrift_FlagsSignificantDifferenceOnly()
        {
            Assert.True(ViewCoordProjector.DoesRevisionCloudArcLengthDrift(400.0, 2000.0));
            Assert.False(ViewCoordProjector.DoesRevisionCloudArcLengthDrift(205.0, 200.0));
            Assert.False(ViewCoordProjector.DoesRevisionCloudArcLengthDrift(0.0, 200.0));
        }

        [Theory]
        [InlineData("Medium Lines", false, "Medium Lines")]
        [InlineData("  Thin Lines ", false, "Thin Lines")]
        [InlineData("<Invisible lines>", false, null)]
        [InlineData("<Невидимые линии>", false, null)]
        [InlineData("Thin Lines", true, null)]
        [InlineData("", false, null)]
        [InlineData(null, false, null)]
        public void NormalizePulledBoundaryLineStyle_ReturnsNullOnlyWhenInvisibleOrEmpty(
            string rawName,
            bool isInvisibleCategory,
            string expected)
        {
            Assert.Equal(expected, ViewCoordProjector.NormalizePulledBoundaryLineStyle(rawName, isInvisibleCategory));
        }

        // ------------------------------------------------------------------
        // 6. P10 & E3: Elevation far clip round-trip & mark / host_view_key
        // ------------------------------------------------------------------

        [Theory]
        [InlineData(0.0, 8000.0, 1000.0, 0.0, "mm")]     // Revit head shifted +1000 mm ahead along lookDir
        [InlineData(0.0, 8000.0, -1000.0, 0.0, "mm")]    // Marker behind line (-1000 mm)
        [InlineData(200.0, 8000.0, 1200.0, 30.0, "mm")]  // Rotated 30 deg + non-zero near
        [InlineData(0.0, 8.0, 1.0, 45.0, "m")]           // Meters document units + 45 deg rotation
        public void ElevationFarClip_RoundTripsExactlyAcrossMarkerHeadOffset(
            double nearIr,
            double farIr,
            double viewOriginShiftIr,
            double rotationDeg,
            string units)
        {
            double toFt = ViewCoordProjector.GetToFeetFactor(units);
            double rotRad = rotationDeg * (Math.PI / 180.0);
            double len = units == "m" ? 12.0 : 12000.0;
            double zMin = units == "m" ? -0.5 : -500.0;
            double zMax = units == "m" ? 8.0 : 8000.0;

            var box = ViewCoordProjector.ComputeSectionBox(
                startX: 0.0, startY: 0.0,
                endX: len, endY: 0.0,
                nearIr: nearIr, farIr: farIr,
                zMinIr: zMin, zMaxIr: zMax,
                toFeetFactor: toFt,
                originXFt: 10.0, originYFt: -5.0, originZFt: 0.0,
                rotationRad: rotRad);

            // Simulate Revit placing Elevation View.Origin shifted along LookDirection by viewOriginShiftIr
            double shiftFt = viewOriginShiftIr * toFt;
            var simulatedViewOrigin = (
                box.StartWorldFeet.X + shiftFt * box.LookDirection.X,
                box.StartWorldFeet.Y + shiftFt * box.LookDirection.Y,
                box.StartWorldFeet.Z);

            double revitFarOffsetFt = ViewCoordProjector.ComputeRevitFarClipOffsetFeet(
                box.StartWorldFeet,
                box.LookDirection,
                simulatedViewOrigin,
                farIr * toFt,
                fallbackDepthFt: (farIr - nearIr) * toFt);

            // Verify Revit offset equals (far - shift) so physical far plane sits at exact farIr
            Assert.Equal((farIr - viewOriginShiftIr) * toFt, revitFarOffsetFt, 9);

            // Pull must recover exact farIr (e.g. 8000.0, NOT 7000.0!)
            double pulledFarIr = ViewCoordProjector.ComputePulledFarIr(
                box.StartWorldFeet,
                box.LookDirection,
                simulatedViewOrigin,
                revitFarOffsetFt,
                toFt);

            Assert.Equal(farIr, pulledFarIr, 6);
        }

        [Fact]
        public void ElevationFrameJson_RoundTripsMarkAndHostViewKey()
        {
            double toFt = ViewCoordProjector.FeetPerMm;
            double oxFt = 5000.0 * toFt;
            double oyFt = -2000.0 * toFt;
            double rotRad = 30.0 * (Math.PI / 180.0);

            var box = ViewCoordProjector.ComputeSectionBox(
                0, 0, 10000, 0, 0, 8000, -500, 6000, toFt, oxFt, oyFt, 0.0, rotRad);

            var markWorld = ViewCoordProjector.PlanToWorldFeet(5000.0, -1500.0, toFt, oxFt, oyFt, rotRad, 0.0);
            string json = BimBuilder.SerializeSectionFrameJson(
                box,
                nearIr: 0.0,
                kind: "elevation",
                markerId: 4242L,
                markWorldFt: (markWorld.X, markWorld.Y),
                hostViewKey: "view/plan_l1",
                hostViewId: 101L);

            var (markIr, hostKey) = SyncEngine.ExtractPulledElevationMetaFromFrameJson(
                json,
                pulledViewSyncKeysById: new Dictionary<long, string> { [101L] = "view/plan_l1" },
                toFt, oxFt, oyFt, rotRad);

            Assert.NotNull(markIr);
            Assert.Equal(2, markIr.Count);
            Assert.InRange(Math.Abs(Convert.ToDouble(markIr[0]) - 5000.0), 0.0, 0.01);
            Assert.InRange(Math.Abs(Convert.ToDouble(markIr[1]) - (-1500.0)), 0.0, 0.01);
            Assert.Equal("view/plan_l1", hostKey);

            // Fallback resolution via host_view_id when host_view_key wasn't written
            string idOnlyJson = BimBuilder.SerializeSectionFrameJson(
                box, nearIr: 0.0, kind: "elevation", markerId: 4242L, hostViewKey: null, hostViewId: 101L);
            var (_, resolvedById) = SyncEngine.ExtractPulledElevationMetaFromFrameJson(
                idOnlyJson,
                pulledViewSyncKeysById: new Dictionary<long, string> { [101L] = "view/plan_l1_from_id" },
                toFt, oxFt, oyFt, rotRad);
            Assert.Equal("view/plan_l1_from_id", resolvedById);
        }

        // ------------------------------------------------------------------
        // 7. X3 / F1: Non-sheet ViewCapturer PNG margin padding
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("FloorPlan", true)]
        [InlineData("CeilingPlan", true)]
        [InlineData("Section", true)]
        [InlineData("Elevation", true)]
        [InlineData("Detail", true)]
        [InlineData("DraftingView", true)]
        [InlineData("DrawingSheet", false)]
        [InlineData("ThreeD", false)]
        public void ShouldPadCapturedViewType_PadsNonSheet2DViewsOnly(string viewTypeName, bool expected)
        {
            Assert.Equal(expected, PngBorderPadder.ShouldPadCapturedViewType(viewTypeName));
        }

        [Fact]
        public void PngBorderPadder_NonSheetGetsCleanWhiteBorderWhileSheetStaysUnpadded()
        {
            // Build a 16x12 RGB PNG with solid black border pixels right at row/col 0 and bottom/right edges
            const int srcW = 16;
            const int srcH = 12;
            byte[] srcRgb = new byte[srcW * srcH * 3];
            for (int y = 0; y < srcH; y++)
            {
                for (int x = 0; x < srcW; x++)
                {
                    int off = (y * srcW + x) * 3;
                    bool onEdge = x == 0 || y == 0 || x == srcW - 1 || y == srcH - 1;
                    srcRgb[off] = onEdge ? (byte)0 : (byte)40;
                    srcRgb[off + 1] = onEdge ? (byte)0 : (byte)120;
                    srcRgb[off + 2] = onEdge ? (byte)0 : (byte)200;
                }
            }
            byte[] srcPng = PngBorderPadder.EncodePng(srcW, srcH, srcRgb, includeAlpha: false);

            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_png_test_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            try
            {
                string srcPath = Path.Combine(tempDir, "raw.png");
                string planOut = Path.Combine(tempDir, "plan.png");
                string sheetOut = Path.Combine(tempDir, "sheet.png");
                File.WriteAllBytes(srcPath, srcPng);

                // Non-sheet view -> padded by >= 16 px (DefaultNonSheetMarginPx = 24)
                int appliedPlanMargin = PngBorderPadder.CopyOrPadPngFile(srcPath, planOut, shouldPad: true);
                Assert.True(appliedPlanMargin >= 16, $"Expected margin >= 16 px, got {appliedPlanMargin}");

                byte[] paddedBytes = File.ReadAllBytes(planOut);
                Assert.True(PngBorderPadder.TryDecodePngToRgba(paddedBytes, out int padW, out int padH, out byte[] padRgba, out _));
                Assert.Equal(srcW + 2 * appliedPlanMargin, padW);
                Assert.Equal(srcH + 2 * appliedPlanMargin, padH);

                // Verify 0 non-white ink pixels in the entire border region (including outer 2 px on all 4 sides)
                int inkInOuter2Px = 0;
                int inkInFullMargin = 0;
                for (int y = 0; y < padH; y++)
                {
                    for (int x = 0; x < padW; x++)
                    {
                        bool inMargin = x < appliedPlanMargin || x >= padW - appliedPlanMargin ||
                                        y < appliedPlanMargin || y >= padH - appliedPlanMargin;
                        if (!inMargin) continue;

                        int off = (y * padW + x) * 4;
                        bool isWhite = padRgba[off] == 255 && padRgba[off + 1] == 255 && padRgba[off + 2] == 255 && padRgba[off + 3] == 255;
                        if (!isWhite)
                        {
                            inkInFullMargin++;
                            if (x < 2 || x >= padW - 2 || y < 2 || y >= padH - 2)
                                inkInOuter2Px++;
                        }
                    }
                }
                Assert.Equal(0, inkInOuter2Px);
                Assert.Equal(0, inkInFullMargin);

                // Verify original pixels preserved intact at [margin, margin]
                for (int y = 0; y < srcH; y++)
                {
                    for (int x = 0; x < srcW; x++)
                    {
                        int srcOff = (y * srcW + x) * 3;
                        int dstOff = ((y + appliedPlanMargin) * padW + (x + appliedPlanMargin)) * 4;
                        Assert.Equal(srcRgb[srcOff], padRgba[dstOff]);
                        Assert.Equal(srcRgb[srcOff + 1], padRgba[dstOff + 1]);
                        Assert.Equal(srcRgb[srcOff + 2], padRgba[dstOff + 2]);
                    }
                }

                // Sheet view -> unpadded, byte-for-byte identical
                int appliedSheetMargin = PngBorderPadder.CopyOrPadPngFile(srcPath, sheetOut, shouldPad: false);
                Assert.Equal(0, appliedSheetMargin);
                byte[] sheetBytes = File.ReadAllBytes(sheetOut);
                Assert.Equal(srcPng, sheetBytes);
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }
        }

        // ------------------------------------------------------------------
        // 8. R1–R7: DrawingQaEngine rules
        // ------------------------------------------------------------------

        [Fact]
        public void DrawingQa_R1_FlagsViewportOutOfSheetAndOverlapAbove1Mm2()
        {
            var sheet = new QaSheetInfo
            {
                SyncKey = "sheet/A101",
                SheetNumber = "A101",
                WidthMm = 420.0,
                HeightMm = 297.0
            };
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/plan",
                ViewSyncKey = "view/plan",
                ViewName = "Level 1",
                BoxMm = new Rect2D(20, 40, 220, 240),
                CropBoxActive = true,
                IsPlanView = true
            });
            // Overlaps vp/plan by 20 x 10 = 200 mm² (> 1.0 mm²)
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/sec",
                ViewSyncKey = "view/sec",
                ViewName = "Section 1",
                BoxMm = new Rect2D(200, 230, 380, 280),
                CropBoxActive = true,
                IsPlanView = false
            });
            // Extends beyond right edge (430 > 420)
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/det",
                ViewSyncKey = "view/det",
                ViewName = "Detail 1",
                BoxMm = new Rect2D(390, 20, 430, 100),
                CropBoxActive = true,
                IsPlanView = false
            });

            var findings = DrawingQaEngine.CheckSheetViewportLayout(sheet);
            Assert.Contains(findings, f => (string)f["code"] == "DRAWING_QA_VIEWPORT_OUT_OF_SHEET" && (string)f["sync_key"] == "vp/det");
            Assert.Contains(findings, f => (string)f["code"] == "DRAWING_QA_VIEWPORT_OVERLAP" && (string)f["sync_key"] == "vp/plan" && (string)f["other_sync_key"] == "vp/sec");
            Assert.Equal(2, findings.Count);
        }

        [Fact]
        public void DrawingQa_R2_FlagsLabelOutOfSheetAndLabelOverlaps()
        {
            var sheet = new QaSheetInfo
            {
                SyncKey = "sheet/A101",
                SheetNumber = "A101",
                WidthMm = 420.0,
                HeightMm = 297.0
            };
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/1",
                ViewSyncKey = "view/1",
                ViewName = "Plan",
                BoxMm = new Rect2D(20, 120, 180, 260),
                LabelMm = new Rect2D(20, 105, 160, 115),
                CropBoxActive = true,
                IsPlanView = true
            });
            // Label overlaps vp/1's label AND sticks below bottom of sheet (y = -5 < 0)
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/2",
                ViewSyncKey = "view/2",
                ViewName = "Elev",
                BoxMm = new Rect2D(150, 20, 350, 110),
                LabelMm = new Rect2D(150, -5, 280, 10),
                CropBoxActive = true,
                IsPlanView = false
            });

            var findings = DrawingQaEngine.CheckSheetViewportLabels(sheet);
            Assert.Contains(findings, f => (string)f["code"] == "DRAWING_QA_LABEL_OUT_OF_SHEET" && (string)f["sync_key"] == "vp/2");
            // vp/1's label [20..160, 105..115] overlaps vp/2's box [150..350, 20..110] by 10x5 = 50 mm²
            Assert.Contains(findings, f => (string)f["code"] == "DRAWING_QA_LABEL_OVERLAP" && (string)f["sync_key"] == "vp/1" && (string)f["other_sync_key"] == "vp/2");
        }

        [Fact]
        public void DrawingQa_TryBuildSheetRectFromOutline_RejectsEmptyAndInvertedTitlelessOutlines()
        {
            // Revit empty Outline sentinel: IsEmpty = true and inverted ±1e30 bounds
            Assert.False(DrawingQaEngine.TryBuildSheetRectFromOutline(
                isEmpty: true,
                minXFt: 1e30, minYFt: 1e30,
                maxXFt: -1e30, maxYFt: -1e30,
                originXFt: 0.0, originYFt: 0.0,
                minSpanMm: 0.1,
                out _));

            // Inverted bounds even if IsEmpty were false
            Assert.False(DrawingQaEngine.TryBuildSheetRectFromOutline(
                isEmpty: false,
                minXFt: 1e30, minYFt: 1e30,
                maxXFt: -1e30, maxYFt: -1e30,
                originXFt: 0.0, originYFt: 0.0,
                minSpanMm: 0.1,
                out _));

            // Zero-width / degenerate outline
            Assert.False(DrawingQaEngine.TryBuildSheetRectFromOutline(
                isEmpty: false,
                minXFt: 0.5, minYFt: 0.5,
                maxXFt: 0.5, maxYFt: 1.0,
                originXFt: 0.0, originYFt: 0.0,
                minSpanMm: 0.1,
                out _));

            // Non-finite outline
            Assert.False(DrawingQaEngine.TryBuildSheetRectFromOutline(
                isEmpty: false,
                minXFt: double.NaN, minYFt: 0.0,
                maxXFt: 1.0, maxYFt: 1.0,
                originXFt: 0.0, originYFt: 0.0,
                minSpanMm: 0.1,
                out _));

            // Valid outline converts to exact sheet mm
            Assert.True(DrawingQaEngine.TryBuildSheetRectFromOutline(
                isEmpty: false,
                minXFt: 20.0 / 304.8, minYFt: 30.0 / 304.8,
                maxXFt: 120.0 / 304.8, maxYFt: 40.0 / 304.8,
                originXFt: 0.0, originYFt: 0.0,
                minSpanMm: 0.1,
                out var validRect));
            Assert.Equal(20.0, validRect.MinX, 4);
            Assert.Equal(30.0, validRect.MinY, 4);
            Assert.Equal(120.0, validRect.MaxX, 4);
            Assert.Equal(40.0, validRect.MaxY, 4);

            // Titleless viewport (LabelMm = null) produces 0 R2 findings
            var sheet = new QaSheetInfo
            {
                SyncKey = "sheet/A102",
                SheetNumber = "A102",
                WidthMm = 420.0,
                HeightMm = 297.0
            };
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/no_title",
                ViewSyncKey = "view/key_plan",
                ViewName = "Key Plan",
                BoxMm = new Rect2D(20, 20, 150, 120),
                LabelMm = null,
                CropBoxActive = true,
                IsPlanView = true
            });
            Assert.Empty(DrawingQaEngine.CheckSheetViewportLabels(sheet));
        }

        [Fact]
        public void DrawingQa_R3_FlagsUncroppedPlacedPlanOnly()
        {
            var sheet = new QaSheetInfo
            {
                SyncKey = "sheet/A101",
                SheetNumber = "A101",
                WidthMm = 420.0,
                HeightMm = 297.0
            };
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/plan_uncropped",
                ViewSyncKey = "view/l1",
                ViewName = "Level 1",
                BoxMm = new Rect2D(20, 20, 200, 200),
                CropBoxActive = false,
                IsPlanView = true
            });
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/plan_cropped",
                ViewSyncKey = "view/l2",
                ViewName = "Level 2",
                BoxMm = new Rect2D(210, 20, 390, 200),
                CropBoxActive = true,
                IsPlanView = true
            });
            sheet.Viewports.Add(new QaViewportInfo
            {
                SyncKey = "vp/drafting",
                ViewSyncKey = "view/draft",
                ViewName = "Notes",
                BoxMm = new Rect2D(210, 210, 390, 280),
                CropBoxActive = false,
                IsPlanView = false
            });

            var findings = DrawingQaEngine.CheckPlacedPlanCrops(sheet);
            Assert.Single(findings);
            Assert.Equal("DRAWING_QA_UNCROPPED_PLACED_PLAN", findings[0]["code"]);
            Assert.Equal("vp/plan_uncropped", findings[0]["sync_key"]);
        }

        [Fact]
        public void DrawingQa_R4_FlagsAnnotationOverlapAboveHalfMm2()
        {
            var annotations = new List<QaAnnotationBoxInfo>
            {
                new QaAnnotationBoxInfo { SyncKey = "tag/1", Kind = "tag", PaperBoxMm = new Rect2D(10, 10, 20, 15) },
                new QaAnnotationBoxInfo { SyncKey = "note/1", Kind = "text_note", PaperBoxMm = new Rect2D(18, 12, 35, 18) }, // 2 x 3 = 6 mm² overlap
                new QaAnnotationBoxInfo { SyncKey = "tag/2", Kind = "tag", PaperBoxMm = new Rect2D(50, 50, 60, 55) }
            };

            var findings = DrawingQaEngine.CheckViewAnnotationCollisions("view/l1", "Level 1", annotations);
            Assert.Single(findings);
            Assert.Equal("DRAWING_QA_ANNOTATION_OVERLAP", findings[0]["code"]);
            Assert.Equal("tag/1", findings[0]["sync_key"]);
            Assert.Equal("note/1", findings[0]["other_sync_key"]);
        }

        [Fact]
        public void DrawingQa_R5_FlagsOpeningStraddlingCropEdgeOnly()
        {
            var crop = new Rect2D(0, 0, 5000, 3000);
            var openings = new List<QaOpeningBoxInfo>
            {
                // Fully inside crop -> OK
                new QaOpeningBoxInfo { SyncKey = "win/inside", Category = "Windows", ViewLocalBoxMm = new Rect2D(1000, 900, 2200, 2400) },
                // Straddles right edge x=5000 -> CLIPPED
                new QaOpeningBoxInfo { SyncKey = "door/clipped", Category = "Doors", ViewLocalBoxMm = new Rect2D(4600, 0, 5500, 2100) },
                // Completely outside crop -> OK
                new QaOpeningBoxInfo { SyncKey = "win/outside", Category = "Windows", ViewLocalBoxMm = new Rect2D(6000, 900, 7200, 2400) }
            };

            var findings = DrawingQaEngine.CheckCropClippedOpenings("view/det1", "Detail 1", crop, openings);
            Assert.Single(findings);
            Assert.Equal("DRAWING_QA_OPENING_CLIPPED_BY_CROP", findings[0]["code"]);
            Assert.Equal("door/clipped", findings[0]["sync_key"]);
        }

        [Fact]
        public void DrawingQa_R6_And_R7_BuildQaReportAggregatesSummaryAndHinges()
        {
            var tagFindings = DrawingQaEngine.CheckTrackedTagTextDrift(new[]
            {
                new QaTagTextCheckInfo
                {
                    SyncKey = "tag/w1",
                    ViewSyncKey = "view/l1",
                    ExpectedText = "W-01",
                    ActualText = "12",
                    Field = "Mark",
                    TagFamily = "M_Window Tag"
                },
                new QaTagTextCheckInfo
                {
                    SyncKey = "tag/d1",
                    ViewSyncKey = "view/l1",
                    ExpectedText = "D-01",
                    ActualText = "D-01",
                    Field = "Mark",
                    TagFamily = "M_Door Tag"
                }
            });
            Assert.Single(tagFindings);
            Assert.Equal("DRAWING_TAG_TEXT_DRIFT", tagFindings[0]["code"]);
            Assert.Equal("R6", tagFindings[0]["rule"]);

            var hinges = new[]
            {
                new QaDoorHingeInfo
                {
                    SyncKey = "door/d1",
                    ElementId = 5001,
                    Level = "Level 1",
                    HostWallSyncKey = "wall/south",
                    HingeXyMm = (2450.0, 0.0),
                    HingeSide = "end"
                }
            };

            var report = DrawingQaEngine.BuildQaReport(sheetsChecked: 1, viewsChecked: 5, tagFindings, hinges, "TestDoc");
            Assert.Equal(true, report["ok"]);
            Assert.Equal(true, report["passed"]); // only warning, 0 errors
            var summary = Assert.IsType<Dictionary<string, object>>(report["summary"]);
            Assert.Equal(0, summary["errors"]);
            Assert.Equal(1, summary["warnings"]);
            Assert.Equal(1, summary["sheets_checked"]);
            Assert.Equal(5, summary["views_checked"]);

            var doorList = Assert.IsType<List<object>>(report["door_hinges"]);
            Assert.Single(doorList);
            var d0 = Assert.IsType<Dictionary<string, object>>(doorList[0]);
            Assert.Equal("end", d0["hinge_side"]);
        }

        // ------------------------------------------------------------------
        // 9. N1: Pulled floor/wall/roof/ceiling thickness & system_types[]
        // ------------------------------------------------------------------

        [Fact]
        public void ResolvePulledThicknessMm_PrefersCompoundThenParamsThenBboxAndRounds()
        {
            // Compound width takes precedence (e.g. 400 mm floor slab)
            double? floorMm = SyncEngine.ResolvePulledThicknessMm(
                compoundWidthFt: 400.0 / 304.8,
                paramThicknessesFt: new double?[] { 200.0 / 304.8 },
                bboxThicknessFt: 250.0 / 304.8);
            Assert.Equal(400.0, floorMm.Value, 2);

            // Falls back to first positive finite parameter when compound width is absent/zero
            double? wallMm = SyncEngine.ResolvePulledThicknessMm(
                compoundWidthFt: null,
                paramThicknessesFt: new double?[] { 0.0, double.NaN, 150.0 / 304.8, 300.0 / 304.8 },
                bboxThicknessFt: 200.0 / 304.8);
            Assert.Equal(150.0, wallMm.Value, 2);

            // Falls back to bbox Z thickness when neither compound nor parameter is valid
            double? ceilMm = SyncEngine.ResolvePulledThicknessMm(
                compoundWidthFt: 0.0,
                paramThicknessesFt: new double?[] { null, -1.0 },
                bboxThicknessFt: 57.5 / 304.8);
            Assert.Equal(57.5, ceilMm.Value, 2);

            // Returns null when no positive finite candidate exists
            Assert.Null(SyncEngine.ResolvePulledThicknessMm(null, new double?[] { 0.0, double.PositiveInfinity }, 0.0));
        }

        [Fact]
        public void TryRegisterPulledSystemType_DeduplicatesByKindAndNameCaseInsensitively()
        {
            var outSystemTypes = new List<object>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            // Emit wall, floor, roof, ceiling types
            Assert.True(SyncEngine.TryRegisterPulledSystemType("wall", "Generic - 150mm", 150.0, outSystemTypes, seen));
            Assert.True(SyncEngine.TryRegisterPulledSystemType("floor", "Generic Floor - 400mm", 400.0, outSystemTypes, seen));
            Assert.True(SyncEngine.TryRegisterPulledSystemType("roof", "Generic Roof - 250mm", 250.0, outSystemTypes, seen));
            Assert.True(SyncEngine.TryRegisterPulledSystemType("ceiling", "Compound Ceiling - 57mm", 57.15, outSystemTypes, seen));

            // Duplicate (same kind + name, different casing/whitespace) is ignored
            Assert.False(SyncEngine.TryRegisterPulledSystemType("FLOOR", "  generic floor - 400mm ", 400.0, outSystemTypes, seen));
            Assert.False(SyncEngine.TryRegisterPulledSystemType("wall", "Generic - 150mm", 150.0, outSystemTypes, seen));

            // Same name under a DIFFERENT kind IS allowed
            Assert.True(SyncEngine.TryRegisterPulledSystemType("floor", "Generic - 150mm", 150.0, outSystemTypes, seen));

            // Invalid inputs (empty name, non-positive or NaN thickness) are rejected
            Assert.False(SyncEngine.TryRegisterPulledSystemType("wall", "", 150.0, outSystemTypes, seen));
            Assert.False(SyncEngine.TryRegisterPulledSystemType("wall", "Zero Wall", 0.0, outSystemTypes, seen));
            Assert.False(SyncEngine.TryRegisterPulledSystemType("floor", "Bad Floor", double.NaN, outSystemTypes, seen));

            Assert.Equal(5, outSystemTypes.Count);
            var floorEntry = outSystemTypes
                .OfType<Dictionary<string, object>>()
                .Single(d => (string)d["kind"] == "floor" && (string)d["name"] == "Generic Floor - 400mm");
            Assert.Equal(400.0, Convert.ToDouble(floorEntry["thickness_mm"]), 2);
        }

        [Fact]
        public void TryRegisterPulledSystemType_DeduplicatesCaseInsensitivelyWithDefaultOrdinalHashSet()
        {
            var outSystemTypes = new List<object>();
            var defaultOrdinalSeen = new HashSet<string>();

            Assert.True(SyncEngine.TryRegisterPulledSystemType("wall", "Generic - 200mm", 200.0, outSystemTypes, defaultOrdinalSeen));
            Assert.False(SyncEngine.TryRegisterPulledSystemType("wall", "generic - 200MM", 200.0, outSystemTypes, defaultOrdinalSeen));
            Assert.False(SyncEngine.TryRegisterPulledSystemType("WALL", "  Generic - 200mm ", 200.0, outSystemTypes, defaultOrdinalSeen));
            Assert.Single(outSystemTypes);
        }

        // ------------------------------------------------------------------
        // 10. X3 / F1: Pre-export padded 2D view extent expansion math
        // ------------------------------------------------------------------

        [Theory]
        [InlineData("DraftingView", true)]
        [InlineData("FloorPlan", true)]
        [InlineData("CeilingPlan", true)]
        [InlineData("Section", true)]
        [InlineData("Elevation", true)]
        [InlineData("Detail", true)]
        [InlineData("DrawingSheet", false)]
        [InlineData("ThreeD", false)]
        public void ShouldExpandCaptureExtent_MatchesNonSheet2DViews(string viewTypeName, bool expected)
        {
            Assert.Equal(expected, ViewCapturer.ShouldExpandCaptureExtent(viewTypeName));
        }

        [Theory]
        [InlineData(true, true, true)]
        [InlineData(true, false, false)]
        [InlineData(false, true, false)]
        [InlineData(false, false, false)]
        public void CanUseUiViewExtentPadding_OnlyAllowsAlreadyActiveNonSheet2DViews(
            bool isNonSheet2D,
            bool isAlreadyActiveView,
            bool expected)
        {
            Assert.Equal(expected, ViewCapturer.CanUseUiViewExtentPadding(isNonSheet2D, isAlreadyActiveView));
        }

        [Fact]
        public void ExpandViewExtentWithMargin_PadsSymmetricallyAndHandlesDegenerateExtents()
        {
            // Standard 10 x 5 rectangle with default 12% margin -> padX = 1.2, padY = 0.6
            var (x0, y0, x1, y1) = ViewCapturer.ExpandViewExtentWithMargin(0.0, 0.0, 10.0, 5.0);
            Assert.Equal(-1.2, x0, 6);
            Assert.Equal(-0.6, y0, 6);
            Assert.Equal(11.2, x1, 6);
            Assert.Equal(5.6, y1, 6);

            // Reversed bounds still produce ordered expanded rectangle
            var (rx0, ry0, rx1, ry1) = ViewCapturer.ExpandViewExtentWithMargin(20.0, 10.0, 10.0, 0.0, 0.10);
            Assert.Equal(9.0, rx0, 6);
            Assert.Equal(-1.0, ry0, 6);
            Assert.Equal(21.0, rx1, 6);
            Assert.Equal(11.0, ry1, 6);

            // Degenerate horizontal line (spanY == 0) still gets positive non-zero height
            var (hx0, hy0, hx1, hy1) = ViewCapturer.ExpandViewExtentWithMargin(0.0, 5.0, 10.0, 5.0, 0.12);
            Assert.Equal(-1.2, hx0, 6);
            Assert.Equal(11.2, hx1, 6);
            Assert.True(hy1 - hy0 > 2.0, $"Expected non-zero Y height for horizontal line, got {hy1 - hy0}");

            // Degenerate single point still produces a valid non-zero box
            var (px0, py0, px1, py1) = ViewCapturer.ExpandViewExtentWithMargin(3.0, 4.0, 3.0, 4.0, 0.12);
            Assert.True(px1 > px0 && py1 > py0);

            // Zero or negative margin leaves bounds unchanged
            var (zx0, zy0, zx1, zy1) = ViewCapturer.ExpandViewExtentWithMargin(1.0, 2.0, 5.0, 8.0, 0.0);
            Assert.Equal(1.0, zx0, 6);
            Assert.Equal(2.0, zy0, 6);
            Assert.Equal(5.0, zx1, 6);
            Assert.Equal(8.0, zy1, 6);
        }

        [Theory]
        [InlineData(true, false, false, false, false, 0.12, true)]
        [InlineData(false, false, false, false, false, 0.12, false)] // Sheet or 3D -> never place temporary anchors
        [InlineData(true, true, false, false, false, 0.12, false)]   // Read-only doc -> never mutate
        [InlineData(true, false, true, false, false, 0.12, false)]   // Open transaction -> skip
        [InlineData(true, false, false, true, false, 0.12, false)]   // bimmux guard lock protected -> zero transactions
        [InlineData(true, false, false, false, true, 0.12, false)]   // Workshared doc -> avoid central checkout side effects
        [InlineData(true, false, false, false, false, 0.0, false)]   // Zero margin -> skip
        [InlineData(true, false, false, false, false, -0.1, false)]
        [InlineData(true, false, false, false, false, double.NaN, false)]
        public void CanUseTemporaryExtentPadding_RespectsDocumentGuardWorksharedAndMarginGuards(
            bool isNonSheet2D,
            bool isReadOnly,
            bool isModifiable,
            bool isGuardProtected,
            bool isWorkshared,
            double marginFraction,
            bool expected)
        {
            Assert.Equal(
                expected,
                ViewCapturer.CanUseTemporaryExtentPadding(
                    isNonSheet2D, isReadOnly, isModifiable, isGuardProtected, isWorkshared, marginFraction));
        }

        [Fact]
        public void ProjectPointOntoPlane_ProjectsOffPlane3DPointsStrictlyOntoSketchPlane()
        {
            // Horizontal sketch plane at Z = 10 ft, normal +Z -> point at (3, 4, 27) projects to (3, 4, 10)
            var pPlan = ViewCapturer.ProjectPointOntoPlane((3.0, 4.0, 27.0), (0.0, 0.0, 10.0), (0.0, 0.0, 1.0));
            Assert.Equal(3.0, pPlan.X, 9);
            Assert.Equal(4.0, pPlan.Y, 9);
            Assert.Equal(10.0, pPlan.Z, 9);

            // Vertical section sketch plane at Y = 5 ft, normal (0, -1, 0) -> point at (12, 18, 6) projects to (12, 5, 6)
            var pSec = ViewCapturer.ProjectPointOntoPlane((12.0, 18.0, 6.0), (0.0, 5.0, 0.0), (0.0, -1.0, 0.0));
            Assert.Equal(12.0, pSec.X, 9);
            Assert.Equal(5.0, pSec.Y, 9);
            Assert.Equal(6.0, pSec.Z, 9);
        }

        [Fact]
        public void ShouldUnionAnnotationExtentWithCrop_IncludesProtrudingDatumsAndRejectsStrayOutliers()
        {
            // Cropped section [0..30, 0..20] ft; Level head extending +5 ft right and Grid bubble +6 ft top -> include
            Assert.True(ViewCapturer.ShouldUnionAnnotationExtentWithCrop(
                cropMinU: 0.0, cropMinV: 0.0, cropMaxU: 30.0, cropMaxV: 20.0,
                annMinU: -2.0, annMinV: 0.0, annMaxU: 35.0, annMaxV: 26.0));

            // Stray distant element 500 ft away -> reject so framing stays tight
            Assert.False(ViewCapturer.ShouldUnionAnnotationExtentWithCrop(
                cropMinU: 0.0, cropMinV: 0.0, cropMaxU: 30.0, cropMaxV: 20.0,
                annMinU: 500.0, annMinV: 0.0, annMaxU: 510.0, annMaxV: 20.0));

            // Non-finite or absurd sentinel coordinates -> reject
            Assert.False(ViewCapturer.ShouldUnionAnnotationExtentWithCrop(
                cropMinU: 0.0, cropMinV: 0.0, cropMaxU: 30.0, cropMaxV: 20.0,
                annMinU: double.NaN, annMinV: 0.0, annMaxU: 10.0, annMaxV: 10.0));
        }

        [Fact]
        public void ComputeAnchorSegmentLengthFeet_And_EncodeRevitColorInt_AreValid()
        {
            const double shortTol = 0.00256; // Revit default ~0.78 mm
            double lenNormal = ViewCapturer.ComputeAnchorSegmentLengthFeet(spanU: 20.0, shortCurveToleranceFt: shortTol);
            Assert.True(lenNormal >= shortTol * 4.0);
            Assert.True(lenNormal <= 0.05);

            double lenTiny = ViewCapturer.ComputeAnchorSegmentLengthFeet(spanU: 0.02, shortCurveToleranceFt: shortTol);
            Assert.True(lenTiny >= shortTol * 4.0);

            Assert.Equal(0x00FFFFFF, ViewCapturer.EncodeRevitColorInt(255, 255, 255));
            Assert.Equal(0x00332211, ViewCapturer.EncodeRevitColorInt(0x11, 0x22, 0x33));
        }

        // ------------------------------------------------------------------
        // 11. R8 (#60): Callout head extraction, oriented wall overlap & QA
        // ------------------------------------------------------------------

        [Fact]
        public void ExtractCalloutHeadRects_SeparatesProtrudingHeadFromCropBoxAndLocalizesCorners()
        {
            var crop = new Rect2D(10.0, -6.0, 25.0, 6.0);

            // 1. Pure right protrusion (callout bubble on right middle -> [25..34, -6..6])
            var rightViewer = new Rect2D(10.0, -6.0, 34.0, 6.0);
            var rightHeads = DrawingQaEngine.ExtractCalloutHeadRects(rightViewer, crop);
            Assert.Single(rightHeads);
            Assert.Equal(25.0, rightHeads[0].MinX, 4);
            Assert.Equal(34.0, rightHeads[0].MaxX, 4);
            Assert.Equal(-6.0, rightHeads[0].MinY, 4);
            Assert.Equal(6.0, rightHeads[0].MaxY, 4);

            // 2. Top-right corner protrusion on a wide callout: must localize tightly near top-right
            //    along BOTH vertical and horizontal axes (NOT down to y=-6 and NOT all the way left to x=10!)
            var wideCrop = new Rect2D(10.0, -6.0, 80.0, 6.0);
            var topRightViewer = new Rect2D(10.0, -6.0, 88.0, 11.0);
            var trHeads = DrawingQaEngine.ExtractCalloutHeadRects(topRightViewer, wideCrop);
            Assert.NotEmpty(trHeads);
            // band = max(8, 5) = 8 mm -> MinY >= 6 - 8 = -2 and MinX >= 80 - 8 = 72
            Assert.All(trHeads, r => Assert.True(r.MinY >= -2.5, $"Expected top-right head MinY >= -2.5, got {r.MinY}"));
            Assert.All(trHeads, r => Assert.True(r.MinX >= 71.5, $"Expected top-right head MinX >= 71.5 on wide crop, got {r.MinX}"));

            // 3. Viewer box equal to crop box (no protrusion) -> empty so framed walls are never false-positived
            var noProtrusion = DrawingQaEngine.ExtractCalloutHeadRects(crop, crop);
            Assert.Empty(noProtrusion);

            // 4. Null crop fallback returns full viewer box
            var fallback = DrawingQaEngine.ExtractCalloutHeadRects(rightViewer, null);
            Assert.Single(fallback);
            Assert.Equal(rightViewer.Area, fallback[0].Area, 4);
        }

        [Fact]
        public void ComputeOrientedWallRectOverlapAreaMm2_ExactForAxisAlignedAndZeroFalsePositiveOnDiagonalWall()
        {
            // Horizontal wall y=0, thickness=2 mm, spanning x=[0..50] vs head box [25..33, -4..4] -> 8 x 2 = 16 mm²
            var head = new Rect2D(25.0, -4.0, 33.0, 4.0);
            double horizArea = DrawingQaEngine.ComputeOrientedWallRectOverlapAreaMm2((0.0, 0.0, 50.0, 0.0), 2.0, head);
            Assert.Equal(16.0, horizArea, 4);

            // 45-degree diagonal wall from (0, 0) to (40, 40) with thickness 2 mm:
            // AABB is [0..40, 0..40], which contains head box [30..38, 2..10] —
            // yet the actual diagonal strip (y == x) is ~20 mm away, so true overlap MUST be 0!
            var offDiagonalHead = new Rect2D(30.0, 2.0, 38.0, 10.0);
            double diagMiss = DrawingQaEngine.ComputeOrientedWallRectOverlapAreaMm2((0.0, 0.0, 40.0, 40.0), 2.0, offDiagonalHead);
            Assert.Equal(0.0, diagMiss, 6);

            // Head box straddling the 45-degree wall centerline at (20, 20) -> positive overlap
            var onDiagonalHead = new Rect2D(16.0, 16.0, 24.0, 24.0);
            double diagHit = DrawingQaEngine.ComputeOrientedWallRectOverlapAreaMm2((0.0, 0.0, 40.0, 40.0), 2.0, onDiagonalHead);
            Assert.True(diagHit > 15.0, $"Expected > 15 mm² overlap on diagonal wall, got {diagHit}");
        }

        [Fact]
        public void DrawingQa_R8_FlagsCalloutHeadOverlappingHostWallAndRevisionCloudOnly()
        {
            // Synthetic Issue #60 repro:
            // Callout crop frames door on south wall [10..25, -6..6]; callout head protrudes right [25..34, -4..4].
            var crop = new Rect2D(10.0, -6.0, 25.0, 6.0);
            var head = new QaCalloutHeadInfo
            {
                SyncKey = "detail/door_jamb",
                ElementId = 9001,
                CalloutName = "Detail 1"
            };
            head.HeadBoxesMm.AddRange(DrawingQaEngine.ExtractCalloutHeadRects(new Rect2D(10.0, -6.0, 34.0, 6.0), crop));

            var obstacles = new List<QaCalloutObstacleInfo>
            {
                // South wall runs horizontally along y=0 from x=0 to x=60 (strikes straight through head [25..34])
                new QaCalloutObstacleInfo
                {
                    SyncKey = "wall/south",
                    ElementId = 1001,
                    Kind = "wall",
                    PaperBoxMm = new Rect2D(0.0, -1.0, 60.0, 1.0),
                    SegmentMm = (0.0, 0.0, 60.0, 0.0),
                    SegmentThicknessMm = 2.0
                },
                // Revision cloud sits adjacent to door and overlaps callout head [27..38, -2..8]
                new QaCalloutObstacleInfo
                {
                    SyncKey = "cloud/rev_1",
                    ElementId = 2001,
                    Kind = "revision_cloud",
                    PaperBoxMm = new Rect2D(27.0, -2.0, 38.0, 8.0)
                },
                // Partition wall ONLY inside the callout crop box [15..17, -4..4] -> must NOT trigger head overlap
                new QaCalloutObstacleInfo
                {
                    SyncKey = "wall/inside_crop_only",
                    ElementId = 1002,
                    Kind = "wall",
                    PaperBoxMm = new Rect2D(15.0, -4.0, 17.0, 4.0),
                    SegmentMm = (16.0, -4.0, 16.0, 4.0),
                    SegmentThicknessMm = 2.0
                },
                // Distant text note -> must NOT trigger
                new QaCalloutObstacleInfo
                {
                    SyncKey = "note/far",
                    ElementId = 3001,
                    Kind = "text_note",
                    PaperBoxMm = new Rect2D(60.0, 40.0, 80.0, 45.0)
                }
            };

            var findings = DrawingQaEngine.CheckCalloutHeadOverlaps("view/plan_l1", "Level 1", new[] { head }, obstacles);
            Assert.Equal(2, findings.Count);
            Assert.Contains(findings, f =>
                (string)f["code"] == "DRAWING_QA_CALLOUT_HEAD_OVERLAP" &&
                (string)f["rule"] == "R8" &&
                (string)f["severity"] == "warning" &&
                (string)f["sync_key"] == "detail/door_jamb" &&
                (string)f["other_sync_key"] == "wall/south" &&
                (string)f["other_kind"] == "wall");
            Assert.Contains(findings, f =>
                (string)f["code"] == "DRAWING_QA_CALLOUT_HEAD_OVERLAP" &&
                (string)f["other_sync_key"] == "cloud/rev_1" &&
                (string)f["other_kind"] == "revision_cloud");

            // Report counts R8 findings as warnings (passed remains true when 0 errors)
            var report = DrawingQaEngine.BuildQaReport(sheetsChecked: 0, viewsChecked: 1, findings);
            Assert.Equal(true, report["passed"]);
            var summary = Assert.IsType<Dictionary<string, object>>(report["summary"]);
            Assert.Equal(0, summary["errors"]);
            Assert.Equal(2, summary["warnings"]);
        }

        [Fact]
        public void SelectBestCalloutDiagonalCorner_AvoidsBlockedCornersAndHonorsExplicitMark()
        {
            var region = new Rect2D(1000.0, -600.0, 2500.0, 600.0);

            // 1. No obstacles -> defaults to bottom-left -> top-right
            var (defP1, defP2) = DrawingQaEngine.SelectBestCalloutDiagonalCorner(region, null, preferredMark: null, headReach: 1200.0);
            Assert.Equal((1000.0, -600.0), defP1);
            Assert.Equal((2500.0, 600.0), defP2);

            // 2. Obstacles blocking Top-Right (e.g. revision cloud right of callout top-right) -> picks clear Top-Left corner
            var obstacles = new List<QaCalloutObstacleInfo>
            {
                new QaCalloutObstacleInfo
                {
                    SyncKey = "cloud/right",
                    Kind = "revision_cloud",
                    PaperBoxMm = new Rect2D(2400.0, 0.0, 4000.0, 1500.0)
                }
            };
            var (avoidP1, avoidP2) = DrawingQaEngine.SelectBestCalloutDiagonalCorner(region, obstacles, preferredMark: null, headReach: 1200.0);
            Assert.Equal((2500.0, -600.0), avoidP1);
            Assert.Equal((1000.0, 600.0), avoidP2);

            // 3. Explicit IR `mark` near Bottom-Left -> chooses Top-Right -> Bottom-Left diagonal
            var (markP1, markP2) = DrawingQaEngine.SelectBestCalloutDiagonalCorner(
                region, obstacles, preferredMark: (500.0, -1000.0), headReach: 1200.0);
            Assert.Equal((2500.0, 600.0), markP1);
            Assert.Equal((1000.0, -600.0), markP2);
        }

        [Fact]
        public void ComputeOrientedWallRectOverlapAreaMm2_HandlesBoundaryAlignedAndNearDegenerateEdges()
        {
            var rect = new Rect2D(100.0, 200.0, 300.0, 400.0);

            // Nearly vertical wall grazing MinX with sub-1e-12 X delta across its edge
            double areaNearVertical = DrawingQaEngine.ComputeOrientedWallRectOverlapAreaMm2(
                (100.0, 150.0, 100.0 + 1e-13, 450.0), thicknessMm: 20.0, rect);
            Assert.False(double.IsNaN(areaNearVertical) || double.IsInfinity(areaNearVertical));
            Assert.True(areaNearVertical > 1900.0 && areaNearVertical < 2100.0, $"Expected ~2000 mm², got {areaNearVertical}");

            // Nearly horizontal wall grazing MaxY with sub-1e-12 Y delta across its edge
            double areaNearHorizontal = DrawingQaEngine.ComputeOrientedWallRectOverlapAreaMm2(
                (50.0, 400.0, 350.0, 400.0 - 1e-13), thicknessMm: 20.0, rect);
            Assert.False(double.IsNaN(areaNearHorizontal) || double.IsInfinity(areaNearHorizontal));
            Assert.True(areaNearHorizontal > 1900.0 && areaNearHorizontal < 2100.0, $"Expected ~2000 mm², got {areaNearHorizontal}");
        }
    }
}
