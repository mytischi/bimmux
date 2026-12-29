using System;
using System.Collections.Generic;
using System.Linq;
using Bimmux.RevitDaemon;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public sealed class LocalizedParameterResolverTests
    {
        private sealed class FakeParam
        {
            public string BuiltInName { get; set; }
            public string DisplayName { get; set; }
            public bool IsReadOnly { get; set; }
            public bool HasValue { get; set; } = true;
            public double DoubleValue { get; set; }
            public long ElementIdValue { get; set; } = -1;
        }

        private static ParameterResolutionResult<FakeParam> ResolveAgainst(
            LocalizedParameterKind kind,
            IReadOnlyList<FakeParam> parameters,
            bool forWrite,
            Func<FakeParam, bool> isPreferredForRead = null)
        {
            return LocalizedParameterResolver.Resolve(
                kind,
                lookupByBuiltInName: bip => parameters.Where(p =>
                    !string.IsNullOrEmpty(p.BuiltInName) &&
                    string.Equals(p.BuiltInName, bip, StringComparison.OrdinalIgnoreCase)),
                lookupByAlias: alias => LocalizedParameterResolver.MatchByNameCaseInsensitive(
                    parameters,
                    p => p.DisplayName,
                    alias),
                forWrite: forWrite,
                isReadOnly: p => p.IsReadOnly,
                isPreferredForRead: isPreferredForRead);
        }

        [Fact]
        public void AllLocalizedParameterKinds_HaveNonEmptySpecs()
        {
            foreach (LocalizedParameterKind kind in Enum.GetValues(typeof(LocalizedParameterKind)))
            {
                var spec = LocalizedParameterResolver.GetSpec(kind);
                Assert.NotNull(spec);
                Assert.False(string.IsNullOrWhiteSpace(spec.CanonicalName));
                Assert.NotEmpty(spec.Aliases);
            }
        }

        [Fact]
        public void MissingOrNullParameters_ReturnNotFoundWithoutThrowing()
        {
            var empty = Array.Empty<FakeParam>();

            var colW = ResolveAgainst(LocalizedParameterKind.ColumnWidth, empty, forWrite: true);
            Assert.Equal(ParameterResolutionStatus.NotFound, colW.Status);
            Assert.Null(colW.Parameter);

            var colD = ResolveAgainst(LocalizedParameterKind.ColumnDepth, empty, forWrite: true);
            Assert.Equal(ParameterResolutionStatus.NotFound, colD.Status);
            Assert.Null(colD.Parameter);

            var railW = ResolveAgainst(LocalizedParameterKind.RailingWidth, empty, forWrite: false);
            Assert.Equal(ParameterResolutionStatus.NotFound, railW.Status);
            Assert.Null(railW.Parameter);

            var nullDelegates = LocalizedParameterResolver.Resolve<FakeParam>(
                LocalizedParameterKind.RailingMaterial,
                lookupByBuiltInName: null,
                lookupByAlias: null,
                forWrite: true);
            Assert.Equal(ParameterResolutionStatus.NotFound, nullDelegates.Status);
            Assert.Null(nullDelegates.Parameter);

            var nullSpec = LocalizedParameterResolver.Resolve<FakeParam>(
                (LocalizedParameterSpec)null,
                lookupByBuiltInName: null,
                lookupByAlias: null,
                forWrite: true);
            Assert.Equal(ParameterResolutionStatus.NotFound, nullSpec.Status);
            Assert.Null(nullSpec.Parameter);

            var nullItems = LocalizedParameterResolver.MatchByNameCaseInsensitive<FakeParam>(null, p => p.DisplayName, "Width");
            Assert.Empty(nullItems);
        }

        [Fact]
        public void BuiltInParameter_TakesPriorityOverLocalizedAliases_ForOwnTypesAndRailingTypes()
        {
            var colBip = new FakeParam { BuiltInName = "FAMILY_WIDTH_PARAM", DisplayName = "Ширина", DoubleValue = 1.5 };
            var colAlias = new FakeParam { DisplayName = "b", DoubleValue = 1.0 };

            var colRes = ResolveAgainst(
                LocalizedParameterKind.ColumnWidth,
                new[] { colAlias, colBip },
                forWrite: true);
            Assert.Equal(ParameterResolutionStatus.Found, colRes.Status);
            Assert.Same(colBip, colRes.Parameter);
            Assert.True(colRes.MatchedByBuiltIn);
            Assert.Equal("FAMILY_WIDTH_PARAM", colRes.MatchedKey);

            var matBip = new FakeParam { BuiltInName = "MATERIAL_ID_PARAM", DisplayName = "Материал", ElementIdValue = 42 };
            var matAlias = new FakeParam { DisplayName = "Material", ElementIdValue = 7 };

            var matRes = ResolveAgainst(
                LocalizedParameterKind.RailingMaterial,
                new[] { matAlias, matBip },
                forWrite: true);
            Assert.Equal(ParameterResolutionStatus.Found, matRes.Status);
            Assert.Same(matBip, matRes.Parameter);
            Assert.True(matRes.MatchedByBuiltIn);
            Assert.Equal("MATERIAL_ID_PARAM", matRes.MatchedKey);

            var panelBip = new FakeParam { BuiltInName = "STAIRS_RAILING_BALUSTER_WIDTH", DisplayName = "Ширина панели" };
            var panelAlias = new FakeParam { DisplayName = "Panel Width" };

            var panelRes = ResolveAgainst(
                LocalizedParameterKind.RailingPanelWidth,
                new[] { panelAlias, panelBip },
                forWrite: true);
            Assert.Equal(ParameterResolutionStatus.Found, panelRes.Status);
            Assert.Same(panelBip, panelRes.Parameter);
            Assert.True(panelRes.MatchedByBuiltIn);
        }

        [Fact]
        public void WriteMode_SkipsReadOnlyBuiltInAndFallsBackToWritableLocalizedAlias()
        {
            var roBip = new FakeParam { BuiltInName = "FAMILY_WIDTH_PARAM", DisplayName = "Width", IsReadOnly = true };
            var writableRu = new FakeParam { DisplayName = "Ширина", IsReadOnly = false };

            var res = ResolveAgainst(
                LocalizedParameterKind.ColumnWidth,
                new[] { roBip, writableRu },
                forWrite: true);

            Assert.Equal(ParameterResolutionStatus.Found, res.Status);
            Assert.Same(writableRu, res.Parameter);
            Assert.False(res.MatchedByBuiltIn);
            Assert.Equal("Ширина", res.MatchedKey);
        }

        [Fact]
        public void WriteMode_ReportsReadOnlyWhenAllMatchingParametersAreReadOnly()
        {
            var roAlias = new FakeParam { DisplayName = "Толщина", IsReadOnly = true };

            var res = ResolveAgainst(
                LocalizedParameterKind.RailingThickness,
                new[] { roAlias },
                forWrite: true);

            Assert.Equal(ParameterResolutionStatus.ReadOnly, res.Status);
            Assert.Same(roAlias, res.Parameter);
            Assert.Equal("Толщина", res.MatchedKey);
        }

        [Fact]
        public void WriteMode_PicksWritableDuplicateWhenFirstSameNameParameterIsReadOnly()
        {
            var roFirst = new FakeParam { DisplayName = "Ширина", IsReadOnly = true };
            var rwSecond = new FakeParam { DisplayName = "ширина", IsReadOnly = false };

            var res = ResolveAgainst(
                LocalizedParameterKind.RailingWidth,
                new[] { roFirst, rwSecond },
                forWrite: true);

            Assert.Equal(ParameterResolutionStatus.Found, res.Status);
            Assert.Same(rwSecond, res.Parameter);
        }

        [Fact]
        public void ReadMode_SkipsUnsetBuiltInAndPrefersPopulatedLocalizedAlias()
        {
            var emptyBip = new FakeParam { BuiltInName = "MATERIAL_ID_PARAM", HasValue = true, ElementIdValue = -1 };
            var populatedRu = new FakeParam { DisplayName = "Материал", HasValue = true, ElementIdValue = 99 };

            var res = ResolveAgainst(
                LocalizedParameterKind.RailingMaterial,
                new[] { emptyBip, populatedRu },
                forWrite: false,
                isPreferredForRead: p => p.HasValue && p.ElementIdValue > 0);

            Assert.Equal(ParameterResolutionStatus.Found, res.Status);
            Assert.Same(populatedRu, res.Parameter);
            Assert.Equal(99, res.Parameter.ElementIdValue);
        }

        [Theory]
        [InlineData("ColumnWidth", "b")]
        [InlineData("ColumnWidth", "B")]
        [InlineData("ColumnWidth", "Width")]
        [InlineData("ColumnWidth", "Ширина")]
        [InlineData("ColumnWidth", "ширина")]
        [InlineData("ColumnWidth", "Breite")]
        [InlineData("ColumnWidth", "Largeur")]
        [InlineData("ColumnWidth", "Anchura")]
        [InlineData("ColumnWidth", "Ancho")]
        [InlineData("ColumnRoundDiameter", "b")]
        [InlineData("ColumnRoundDiameter", "Diameter")]
        [InlineData("ColumnRoundDiameter", "Диаметр")]
        [InlineData("ColumnRoundDiameter", "Durchmesser")]
        [InlineData("ColumnRoundDiameter", "Diamètre")]
        [InlineData("ColumnRoundDiameter", "Diámetro")]
        [InlineData("ColumnDepth", "h")]
        [InlineData("ColumnDepth", "Depth")]
        [InlineData("ColumnDepth", "Глубина")]
        [InlineData("ColumnDepth", "Высота")]
        [InlineData("ColumnDepth", "Tiefe")]
        [InlineData("ColumnDepth", "Höhe")]
        [InlineData("ColumnDepth", "Profondeur")]
        [InlineData("ColumnDepth", "Profundidad")]
        [InlineData("ColumnDepth", "Altura")]
        public void OwnTypesColumnParameters_ResolveLocalizedAliasesCaseInsensitively(
            string kindName,
            string paramDisplayName)
        {
            var kind = (LocalizedParameterKind)Enum.Parse(typeof(LocalizedParameterKind), kindName);
            var p = new FakeParam { DisplayName = " " + paramDisplayName + " ", DoubleValue = 1.25 };
            var unrelated = new FakeParam { DisplayName = "OtherParam", DoubleValue = 9.0 };

            var res = ResolveAgainst(kind, new[] { unrelated, p }, forWrite: true);
            Assert.Equal(ParameterResolutionStatus.Found, res.Status);
            Assert.Same(p, res.Parameter);
            Assert.False(res.MatchedByBuiltIn);
        }

        [Theory]
        [InlineData("RailingWidth", "Width")]
        [InlineData("RailingWidth", "width")]
        [InlineData("RailingWidth", "Ширина")]
        [InlineData("RailingWidth", "ШИРИНА")]
        [InlineData("RailingWidth", "Breite")]
        [InlineData("RailingWidth", "Largeur")]
        [InlineData("RailingWidth", "Anchura")]
        [InlineData("RailingWidth", "Диаметр")]
        [InlineData("RailingDepth", "Depth")]
        [InlineData("RailingDepth", "Глубина")]
        [InlineData("RailingDepth", "Tiefe")]
        [InlineData("RailingDepth", "Profondeur")]
        [InlineData("RailingDepth", "Profundidad")]
        [InlineData("RailingDepth", "Высота")]
        [InlineData("RailingThickness", "Thickness")]
        [InlineData("RailingThickness", "Толщина")]
        [InlineData("RailingThickness", "толщина")]
        [InlineData("RailingThickness", "Dicke")]
        [InlineData("RailingThickness", "Stärke")]
        [InlineData("RailingThickness", "Épaisseur")]
        [InlineData("RailingThickness", "Grosor")]
        [InlineData("RailingThickness", "Espesor")]
        [InlineData("RailingPanelWidth", "Panel Width")]
        [InlineData("RailingPanelWidth", "Ширина панели")]
        [InlineData("RailingPanelWidth", "Paneelbreite")]
        [InlineData("RailingPanelWidth", "Largeur de panneau")]
        [InlineData("RailingPanelWidth", "Anchura de panel")]
        [InlineData("RailingMaterial", "Material")]
        [InlineData("RailingMaterial", "MATERIAL")]
        [InlineData("RailingMaterial", "Материал")]
        [InlineData("RailingMaterial", "материал")]
        [InlineData("RailingMaterial", "Matériau")]
        [InlineData("RailingMaterial", "Materiale")]
        public void RailingTypesParameters_ResolveLocalizedAliasesCaseInsensitively(
            string kindName,
            string paramDisplayName)
        {
            var kind = (LocalizedParameterKind)Enum.Parse(typeof(LocalizedParameterKind), kindName);
            var p = new FakeParam { DisplayName = paramDisplayName, DoubleValue = 0.2, ElementIdValue = 123 };

            var writeRes = ResolveAgainst(kind, new[] { p }, forWrite: true);
            Assert.Equal(ParameterResolutionStatus.Found, writeRes.Status);
            Assert.Same(p, writeRes.Parameter);

            var readRes = ResolveAgainst(kind, new[] { p }, forWrite: false);
            Assert.Equal(ParameterResolutionStatus.Found, readRes.Status);
            Assert.Same(p, readRes.Parameter);
        }

        [Fact]
        public void FormatParameterSetFailureMessage_DescribesNotFoundReadOnlyAndWriteFailure()
        {
            string notFound = LocalizedParameterResolver.FormatParameterSetFailureMessage(
                "Column type 'Sample: 400x400'", "width", ParameterResolutionStatus.NotFound, null);
            Assert.Contains("no matching width parameter", notFound, StringComparison.OrdinalIgnoreCase);

            string readOnly = LocalizedParameterResolver.FormatParameterSetFailureMessage(
                "Column type 'Sample: 400x400'", "depth", ParameterResolutionStatus.ReadOnly, "Глубина");
            Assert.Contains("read-only", readOnly, StringComparison.OrdinalIgnoreCase);
            Assert.Contains("Глубина", readOnly, StringComparison.Ordinal);

            string setFailed = LocalizedParameterResolver.FormatParameterSetFailureMessage(
                "baluster 'Sample: 40x40'", "width", ParameterResolutionStatus.Found, "Breite");
            Assert.Contains("failed to set width", setFailed, StringComparison.OrdinalIgnoreCase);
            Assert.Contains("Breite", setFailed, StringComparison.Ordinal);
        }
    }
}
