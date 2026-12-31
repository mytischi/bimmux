using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class ProfileWallAndSweepTests
    {
        private static List<Point3Mm> RectWallProfileMm(double x0, double y0, double x1, double y1, double z0 = 0.0, double z1 = 3000.0)
        {
            return new List<Point3Mm>
            {
                new Point3Mm(x0, y0, z0),
                new Point3Mm(x1, y1, z0),
                new Point3Mm(x1, y1, z1),
                new Point3Mm(x0, y0, z1)
            };
        }

        // =========================================================================
        // ARC-253: Non-centerline profiled wall flip lateral shift compensation
        // =========================================================================

        [Theory]
        [InlineData("wall_centerline", 200.0, true, false, 0.0)]
        [InlineData("wall_centerline", 200.0, false, true, 0.0)]
        [InlineData("wall_centerline", 200.0, true, true, 0.0)]
        [InlineData("finish_face_exterior", 200.0, true, false, -200.0)]
        [InlineData("finish_face_exterior", 200.0, false, true, 200.0)]
        [InlineData("finish_face_exterior", 200.0, true, true, 0.0)]
        [InlineData("finish_face_interior", 200.0, true, false, 200.0)]
        [InlineData("finish_face_interior", 200.0, false, true, -200.0)]
        [InlineData("finish_face_interior", 200.0, false, false, 0.0)]
        public void ComputeFlipLateralShiftMm_200mmProfileWall_AllLocationLinesAndFlipStates(
            string locationLine,
            double thicknessMm,
            bool currentFlipped,
            bool targetFlipped,
            double expectedShiftMm)
        {
            double shift = ProfileWallHelper.ComputeFlipLateralShiftMm(
                locationLine,
                thicknessMm,
                currentFlipped,
                targetFlipped);

            Assert.Equal(expectedShiftMm, shift, 4);
        }

        [Fact]
        public void ComputeProfileWallLateralCompensationMm_CenterlineWall_NeedsNoTranslation()
        {
            // 6000x3000x200 mm wall along +X at Y=1000 mm -> Y spans [900, 1100]
            var pts = RectWallProfileMm(0.0, 1000.0, 6000.0, 1000.0);
            var actual = new ProfileWallBboxMm(0.0, 900.0, 0.0, 6000.0, 1100.0, 3000.0);

            var comp = ProfileWallHelper.ComputeProfileWallLateralCompensationMm(pts, actual);

            Assert.False(comp.NeedsTranslation);
            Assert.Equal(0.0, comp.LateralDriftMm, 4);
            Assert.Equal(0.0, comp.DeltaXMm, 4);
            Assert.Equal(0.0, comp.DeltaYMm, 4);
        }

        [Fact]
        public void ComputeProfileWallLateralCompensationMm_FinishFaceExterior200mmShiftedByFlip_RestoresExactPosition()
        {
            // Wall along +X at Y=1000 mm, thickness=200 mm.
            // Uncompensated Flip() on FinishFaceExterior shifts the wall +200 mm along +Y -> Y spans [1100, 1300].
            var pts = RectWallProfileMm(0.0, 1000.0, 6000.0, 1000.0);
            var shiftedBbox = new ProfileWallBboxMm(0.0, 1100.0, 0.0, 6000.0, 1300.0, 3000.0);

            var comp = ProfileWallHelper.ComputeProfileWallLateralCompensationMm(pts, shiftedBbox);

            Assert.True(comp.NeedsTranslation);
            Assert.Equal(200.0, comp.LateralDriftMm, 4);
            Assert.Equal(0.0, comp.DeltaXMm, 4);
            Assert.Equal(-200.0, comp.DeltaYMm, 4);

            // Applying (DeltaXMm, DeltaYMm) brings the wall body back to exact [900, 1100] (0 mm drift)
            var restored = new ProfileWallBboxMm(
                shiftedBbox.MinX + comp.DeltaXMm,
                shiftedBbox.MinY + comp.DeltaYMm,
                shiftedBbox.MinZ,
                shiftedBbox.MaxX + comp.DeltaXMm,
                shiftedBbox.MaxY + comp.DeltaYMm,
                shiftedBbox.MaxZ);
            var after = ProfileWallHelper.ComputeProfileWallLateralCompensationMm(pts, restored);
            Assert.False(after.NeedsTranslation);
            Assert.True(Math.Abs(after.LateralDriftMm) < 0.001);
        }

        [Fact]
        public void ComputeProfileWallLateralCompensationMm_FinishFaceInterior200mmShiftedNegative_RestoresExactPosition()
        {
            // Wall along +X at Y=1000 mm, thickness=200 mm.
            // Uncompensated Flip() on FinishFaceInterior shifts the wall -200 mm along Y -> Y spans [700, 900].
            var pts = RectWallProfileMm(0.0, 1000.0, 6000.0, 1000.0);
            var shiftedBbox = new ProfileWallBboxMm(0.0, 700.0, 0.0, 6000.0, 900.0, 3000.0);

            var comp = ProfileWallHelper.ComputeProfileWallLateralCompensationMm(pts, shiftedBbox);

            Assert.True(comp.NeedsTranslation);
            Assert.Equal(-200.0, comp.LateralDriftMm, 4);
            Assert.Equal(0.0, comp.DeltaXMm, 4);
            Assert.Equal(200.0, comp.DeltaYMm, 4);
            Assert.Equal(200.0 / 304.8, comp.DeltaYFt, 6);
        }

        [Fact]
        public void ComputeProfileWallLateralCompensationMm_Rotated45DegWall_ComputesExactNormalDelta()
        {
            // 45-degree wall starting at (1000, 2000), length 4000 mm, thickness 200 mm.
            // Unit tangent u = (c, s), unit normal n = (-s, c) where c = s = sqrt(2)/2.
            double c = Math.Cos(Math.PI / 4.0);
            double s = Math.Sin(Math.PI / 4.0);
            double x0 = 1000.0, y0 = 2000.0;
            double x1 = x0 + 4000.0 * c, y1 = y0 + 4000.0 * s;
            var pts = RectWallProfileMm(x0, y0, x1, y1);

            double nx = -s, ny = c;
            double shiftMm = 200.0;
            double halfT = 100.0;

            // Expected AABB of centered wall + 200 mm normal shift
            double cx = (x0 + x1) * 0.5 + shiftMm * nx;
            double cy = (y0 + y1) * 0.5 + shiftMm * ny;
            double halfSpanX = 2000.0 * Math.Abs(c) + halfT * Math.Abs(nx);
            double halfSpanY = 2000.0 * Math.Abs(s) + halfT * Math.Abs(ny);
            var shiftedBbox = new ProfileWallBboxMm(
                cx - halfSpanX, cy - halfSpanY, 0.0,
                cx + halfSpanX, cy + halfSpanY, 3000.0);

            var comp = ProfileWallHelper.ComputeProfileWallLateralCompensationMm(
                pts, shiftedBbox, (x0, y0), (x1, y1));

            Assert.True(comp.NeedsTranslation);
            Assert.Equal(200.0, comp.LateralDriftMm, 3);
            Assert.Equal(-200.0 * nx, comp.DeltaXMm, 3);
            Assert.Equal(-200.0 * ny, comp.DeltaYMm, 3);
        }

        // =========================================================================
        // ARC-247: Profile openings extraction (rectangular + arched top)
        // =========================================================================

        [Fact]
        public void ExtractProfileOpeningLoopsRaw_PreservesRectAndArchedOpeningLoops()
        {
            var rectOpening = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 800.0, 0.0, 800.0 }, ["end"] = new List<object> { 2000.0, 0.0, 800.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 2000.0, 0.0, 800.0 }, ["end"] = new List<object> { 2000.0, 0.0, 2200.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 2000.0, 0.0, 2200.0 }, ["end"] = new List<object> { 800.0, 0.0, 2200.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 800.0, 0.0, 2200.0 }, ["end"] = new List<object> { 800.0, 0.0, 800.0 } }
            };
            var archedOpening = new List<object>
            {
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 3400.0, 0.0, 800.0 }, ["end"] = new List<object> { 4600.0, 0.0, 800.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 4600.0, 0.0, 800.0 }, ["end"] = new List<object> { 4600.0, 0.0, 1800.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "arc", ["start"] = new List<object> { 4600.0, 0.0, 1800.0 }, ["mid"] = new List<object> { 4000.0, 0.0, 2400.0 }, ["end"] = new List<object> { 3400.0, 0.0, 1800.0 } },
                new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 3400.0, 0.0, 1800.0 }, ["end"] = new List<object> { 3400.0, 0.0, 800.0 } }
            };

            var wallEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/facade_punched",
                ["kind"] = "wall",
                ["profile_openings"] = new List<object> { rectOpening, archedOpening, new List<object>() }
            };

            var loops = ProfileWallHelper.ExtractProfileOpeningLoopsRaw(wallEl);
            Assert.Equal(2, loops.Count);
            Assert.Equal(4, loops[0].Count);
            Assert.Equal(4, loops[1].Count);
            var arcSeg = Assert.IsType<Dictionary<string, object>>(loops[1][2]);
            Assert.Equal("arc", arcSeg["type"]);
        }

        // =========================================================================
        // ARC-246: WallSweepHelper parsing, profile curves, naming & templates
        // =========================================================================

        [Fact]
        public void WallSweepHelper_ExtractsHorizontalSweepAndRevealAndNormalizesProfiles()
        {
            var wallEl = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "wall/facade_01",
                ["sweeps"] = new List<object>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = "sw-cornice",
                        ["name"] = "Sweep_Cornice",
                        ["kind"] = "sweep",
                        ["orientation"] = "horizontal",
                        ["side"] = "exterior",
                        ["elevation_mm"] = 2700.0,
                        ["offset_mm"] = 10.0,
                        ["material"] = "Stone_Cornice",
                        ["profile_curves"] = new List<object>
                        {
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 0.0, 0.0 }, ["end"] = new List<object> { 150.0, 0.0 } },
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "arc", ["start"] = new List<object> { 150.0, 0.0 }, ["mid"] = new List<object> { 180.0, 100.0 }, ["end"] = new List<object> { 150.0, 200.0 } },
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 150.0, 200.0 }, ["end"] = new List<object> { 0.0, 200.0 } },
                            new Dictionary<string, object>(StringComparer.Ordinal) { ["type"] = "line", ["start"] = new List<object> { 0.0, 200.0 }, ["end"] = new List<object> { 0.0, 0.0 } }
                        }
                    },
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = "rv-groove",
                        ["kind"] = "reveal",
                        ["orientation"] = "horizontal",
                        ["side"] = "interior",
                        ["elevation_mm"] = 1200.0,
                        ["width_mm"] = 40.0,
                        ["height_mm"] = 60.0
                    }
                }
            };

            Assert.True(WallSweepHelper.HasWallSweepsField(wallEl));
            var specs = WallSweepHelper.ExtractWallSweeps(wallEl);
            Assert.Equal(2, specs.Count);

            // Cornice sweep
            var cornice = specs[0];
            Assert.False(cornice.IsReveal);
            Assert.False(cornice.IsVertical);
            Assert.False(cornice.IsInterior);
            Assert.Equal(2700.0, cornice.ElevationMm, 4);
            Assert.Equal(10.0, cornice.OffsetMm, 4);
            Assert.Equal("Stone_Cornice", cornice.MaterialName);
            Assert.Equal("bimmux:sweep:sw-cornice", cornice.SweepTag);

            var corniceCurves = WallSweepHelper.NormalizeSweepProfileCurves(cornice);
            Assert.Equal(4, corniceCurves.Count);
            Assert.Equal("arc", corniceCurves[1].Type);
            Assert.Equal(180.0, corniceCurves[1].Mid[0], 3);

            string sig = WallSweepHelper.ComputeProfileSignature(corniceCurves, isReveal: false);
            string famName = WallSweepHelper.BuildProfileFamilyName("Sweep:Cornice/1", isReveal: false, sig);
            Assert.StartsWith("bimmux_WallSweepProfile_Sweep_Cornice_1_", famName);
            Assert.DoesNotContain(":", famName);
            Assert.DoesNotContain("/", famName);

            // Reveal groove: positive width_mm=40 is mirrored inward to [-40..0] for Revit profile
            var reveal = specs[1];
            Assert.True(reveal.IsReveal);
            Assert.True(reveal.IsInterior);
            var revCurves = WallSweepHelper.NormalizeSweepProfileCurves(reveal);
            Assert.Equal(4, revCurves.Count);
            Assert.All(revCurves, c => Assert.True(c.Start[0] <= 1e-6 && c.End[0] <= 1e-6));
        }

        [Fact]
        public void WallSweepHelper_TemplateDiscovery_PrioritizesHostedProfileTemplates()
        {
            var cands = WallSweepHelper.FindWallSweepProfileTemplateCandidates(
                revitVersion: "2024",
                appTemplatePath: @"C:\Templates",
                envOverrideDir: @"C:\CustomTemplates",
                commonAppData: @"C:\ProgramData");

            Assert.NotEmpty(cands);
            Assert.Contains(cands, p => p.EndsWith("Metric Profile-Hosted.rft", StringComparison.OrdinalIgnoreCase));
            Assert.Contains(cands, p => p.EndsWith("Metric Profile.rft", StringComparison.OrdinalIgnoreCase));
            Assert.StartsWith(@"C:\CustomTemplates", cands[0], StringComparison.OrdinalIgnoreCase);
        }
    }
}
