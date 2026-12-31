using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class RoofExtrusionTests
    {
        private static Dictionary<string, object> MakeBarrelVaultRoofEl()
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = "roof/vault_01",
                ["kind"] = "roof",
                ["level"] = "Level 1",
                ["type_name"] = "Roof_Vault_30",
                ["extrusion"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["origin"] = new List<object> { 0.0, 0.0, 3000.0 },
                    ["u_axis"] = new List<object> { 1.0, 0.0, 0.0 },
                    ["normal"] = new List<object> { 0.0, 1.0, 0.0 },
                    ["extrusion_start"] = 0.0,
                    ["extrusion_end"] = 8000.0,
                    ["profile"] = new List<object>
                    {
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = "arc",
                            ["start"] = new List<object> { 0.0, 0.0, 3000.0 },
                            ["mid"] = new List<object> { 3000.0, 0.0, 6000.0 },
                            ["end"] = new List<object> { 6000.0, 0.0, 3000.0 }
                        }
                    }
                }
            };
        }

        [Fact]
        public void TryParse_BarrelVaultArcProfile_PreservesArcCurveAndFrame()
        {
            var el = MakeBarrelVaultRoofEl();
            Assert.True(RoofExtrusionHelper.HasExtrusion(el));
            Assert.True(RoofExtrusionHelper.TryParse(el, out var spec, out var error), error);

            Assert.NotNull(spec);
            Assert.Equal(0.0, spec.Origin.X, 6);
            Assert.Equal(3000.0, spec.Origin.Z, 6);
            Assert.Equal(1.0, spec.UAxis.X, 6);
            Assert.Equal(1.0, spec.Normal.Y, 6);
            Assert.Equal(0.0, spec.ExtrusionStart, 6);
            Assert.Equal(8000.0, spec.ExtrusionEnd, 6);
            Assert.Single(spec.Profile);
            Assert.Equal(RoofExtrusionCurveKind.Arc, spec.Profile[0].Kind);
            Assert.True(spec.Profile[0].Mid.HasValue);
            Assert.Equal(3000.0, spec.Profile[0].Mid.Value.X, 6);
            Assert.Equal(6000.0, spec.Profile[0].Mid.Value.Z, 6);
        }

        [Fact]
        public void TryParse_DerivesOrthogonalUAxisWhenOmitted_AndHandlesMixedLineArcChain()
        {
            var el = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "roof",
                ["extrusion"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["origin"] = new List<object> { 1000.0, 2000.0, 3000.0 },
                    ["normal"] = new List<object> { 0.0, 1.0, 0.0 },
                    ["extrusion_start"] = -500.0,
                    ["extrusion_end"] = 4500.0,
                    ["profile"] = new List<object>
                    {
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = "line",
                            ["start"] = new List<object> { 1000.0, 2000.0, 3000.0 },
                            ["end"] = new List<object> { 2000.0, 2000.0, 3500.0 }
                        },
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = "arc",
                            ["start"] = new List<object> { 2000.0, 2000.0, 3500.0 },
                            ["mid"] = new List<object> { 4000.0, 2000.0, 4500.0 },
                            ["end"] = new List<object> { 6000.0, 2000.0, 3500.0 }
                        },
                        new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = "line",
                            ["start"] = new List<object> { 6000.0, 2000.0, 3500.0 },
                            ["end"] = new List<object> { 7000.0, 2000.0, 3000.0 }
                        }
                    }
                }
            };

            Assert.True(RoofExtrusionHelper.TryParse(el, out var spec, out var error), error);
            Assert.Equal(3, spec.Profile.Count);
            Assert.Equal(RoofExtrusionCurveKind.Line, spec.Profile[0].Kind);
            Assert.Equal(RoofExtrusionCurveKind.Arc, spec.Profile[1].Kind);
            Assert.Equal(RoofExtrusionCurveKind.Line, spec.Profile[2].Kind);
            Assert.Equal(0.0, RoofVec3.Dot(spec.UAxis, spec.Normal), 6);
            Assert.Equal(1.0, spec.UAxis.Length, 6);
        }

        [Fact]
        public void TryParse_RejectsMalformedExtrusions()
        {
            // Zero depth
            var zeroDepth = MakeBarrelVaultRoofEl();
            ((Dictionary<string, object>)zeroDepth["extrusion"])["extrusion_end"] = 0.0;
            Assert.False(RoofExtrusionHelper.TryParse(zeroDepth, out _, out var err1));
            Assert.Contains("depth", err1, StringComparison.OrdinalIgnoreCase);

            // Empty profile
            var emptyProf = MakeBarrelVaultRoofEl();
            ((Dictionary<string, object>)emptyProf["extrusion"])["profile"] = new List<object>();
            Assert.False(RoofExtrusionHelper.TryParse(emptyProf, out _, out var err2));
            Assert.Contains("profile", err2, StringComparison.OrdinalIgnoreCase);

            // Zero normal
            var zeroNorm = MakeBarrelVaultRoofEl();
            ((Dictionary<string, object>)zeroNorm["extrusion"])["normal"] = new List<object> { 0.0, 0.0, 0.0 };
            Assert.False(RoofExtrusionHelper.TryParse(zeroNorm, out _, out var err3));
            Assert.Contains("normal", err3, StringComparison.OrdinalIgnoreCase);
        }

        [Fact]
        public void ComputeReferencePlaneEndpoints_SpansProfileWithPaddingOnPlane()
        {
            var el = MakeBarrelVaultRoofEl();
            Assert.True(RoofExtrusionHelper.TryParse(el, out var spec, out _));

            var (bubble, free) = RoofExtrusionHelper.ComputeReferencePlaneEndpoints(spec, 500.0);
            Assert.Equal(-500.0, bubble.X, 6);
            Assert.Equal(6500.0, free.X, 6);
            Assert.Equal(0.0, bubble.Y, 6);
            Assert.Equal(0.0, free.Y, 6);
            Assert.Equal(3000.0, bubble.Z, 6);
            Assert.Equal(3000.0, free.Z, 6);
        }

        [Fact]
        public void AlignExtrusionRange_PreservesExact3DSpanUnderNormalFlip()
        {
            // Same direction: [0, 8] along +n -> [0, 8]
            var same = RoofExtrusionHelper.AlignExtrusionRange(0.0, 8.0, 1.0);
            Assert.Equal(0.0, same.Start, 6);
            Assert.Equal(8.0, same.End, 6);

            // Opposite direction: [0, 8] along +n == [-8, 0] along -n
            var flipped = RoofExtrusionHelper.AlignExtrusionRange(0.0, 8.0, -1.0);
            Assert.Equal(-8.0, flipped.Start, 6);
            Assert.Equal(0.0, flipped.End, 6);

            // Negative reversed input [-2, -10] along +n == [2, 10] along -n
            var negFlipped = RoofExtrusionHelper.AlignExtrusionRange(-2.0, -10.0, -1.0);
            Assert.Equal(2.0, negFlipped.Start, 6);
            Assert.Equal(10.0, negFlipped.End, 6);
        }

        [Fact]
        public void TryValidateForRevit_AcceptsHorizontalDownward_AndRejectsTiltedOrUpward()
        {
            // Valid horizontal normal + default downward thickness_side -> accepted
            var validEl = MakeBarrelVaultRoofEl();
            Assert.True(RoofExtrusionHelper.TryParse(validEl, out var validSpec, out _));
            Assert.True(RoofExtrusionHelper.TryValidateForRevit(validSpec, out var okCode, out var okErr, out _), okErr);
            Assert.Null(okCode);

            // Tilted normal [0, 0.707, 0.707] -> rejected with UNSUPPORTED_ROOF_EXTRUSION_NORMAL
            var tiltedEl = MakeBarrelVaultRoofEl();
            ((Dictionary<string, object>)tiltedEl["extrusion"])["normal"] = new List<object> { 0.0, 0.7071, 0.7071 };
            Assert.True(RoofExtrusionHelper.TryParse(tiltedEl, out var tiltedSpec, out _));
            Assert.False(RoofExtrusionHelper.TryValidateForRevit(tiltedSpec, out var tiltCode, out var tiltErr, out _));
            Assert.Equal("UNSUPPORTED_ROOF_EXTRUSION_NORMAL", tiltCode);
            Assert.Contains("horizontal", tiltErr, StringComparison.OrdinalIgnoreCase);

            // Vertical normal [0, 0, 1] -> rejected with UNSUPPORTED_ROOF_EXTRUSION_NORMAL
            var vertEl = MakeBarrelVaultRoofEl();
            ((Dictionary<string, object>)vertEl["extrusion"])["normal"] = new List<object> { 0.0, 0.0, 1.0 };
            Assert.True(RoofExtrusionHelper.TryParse(vertEl, out var vertSpec, out _));
            Assert.False(RoofExtrusionHelper.TryValidateForRevit(vertSpec, out var vertCode, out _, out _));
            Assert.Equal("UNSUPPORTED_ROOF_EXTRUSION_NORMAL", vertCode);

            // Upward thickness_side -> rejected with UNSUPPORTED_ROOF_EXTRUSION_THICKNESS_SIDE
            var upwardEl = MakeBarrelVaultRoofEl();
            ((Dictionary<string, object>)upwardEl["extrusion"])["thickness_side"] = "up";
            Assert.True(RoofExtrusionHelper.TryParse(upwardEl, out var upwardSpec, out _));
            Assert.False(RoofExtrusionHelper.TryValidateForRevit(upwardSpec, out var upCode, out var upErr, out _));
            Assert.Equal("UNSUPPORTED_ROOF_EXTRUSION_THICKNESS_SIDE", upCode);
            Assert.Contains("downward", upErr, StringComparison.OrdinalIgnoreCase);
        }

        [Fact]
        public void BuildReferencePlaneName_IsDeterministicRevitSafeAndCollisionResistant()
        {
            string nameA1 = RoofExtrusionHelper.BuildReferencePlaneName("roof/vault:01 [north]");
            string nameA2 = RoofExtrusionHelper.BuildReferencePlaneName("roof/vault:01 [north]");
            string nameB = RoofExtrusionHelper.BuildReferencePlaneName("roof_vault_01_north");

            Assert.Equal(nameA1, nameA2);
            Assert.NotEqual(nameA1, nameB);
            Assert.True(RoofExtrusionHelper.IsBimmuxRoofReferencePlaneName(nameA1));
            Assert.True(RoofExtrusionHelper.IsBimmuxRoofReferencePlaneName(nameB));
            Assert.False(RoofExtrusionHelper.IsBimmuxRoofReferencePlaneName("Grid A"));
            Assert.False(RoofExtrusionHelper.IsBimmuxRoofReferencePlaneName(null));

            // Revit forbids \ : { } [ ] | ; < > ? ` ~ in element names
            foreach (char forbidden in new[] { '\\', ':', '{', '}', '[', ']', '|', ';', '<', '>', '?', '`', '~', '/' })
                Assert.DoesNotContain(forbidden, nameA1);

            Assert.True(nameA1.Length <= 64, $"Expected <= 64 chars, got {nameA1.Length}: {nameA1}");

            // Empty/symbol-only syncKey still produces a valid prefixed name
            string emptyName = RoofExtrusionHelper.BuildReferencePlaneName("///");
            Assert.StartsWith(RoofExtrusionHelper.ReferencePlaneNamePrefix + "roof_", emptyName, StringComparison.Ordinal);
        }
    }
}
