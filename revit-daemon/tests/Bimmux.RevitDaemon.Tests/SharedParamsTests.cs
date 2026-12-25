using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;
using System.Threading;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for ARC-198 shared parameter parsing, binding planning,
    /// unit/culture-safe parameter value conversion, pull round-trip, and warning aggregation.
    /// Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class SharedParamsTests
    {
        private const string SampleSpfContent =
            "# Synthetic test shared parameter file\r\n" +
            "*META\tVERSION\tMINVERSION\r\n" +
            "META\t2\t1\r\n" +
            "*GROUP\tID\tNAME\r\n" +
            "GROUP\t1\tCommon\r\n" +
            "GROUP\t2\tQuantities\r\n" +
            "*PARAM\tGUID\tNAME\tDATATYPE\tDATACATEGORY\tGROUP\tVISIBLE\tDESCRIPTION\tUSERMODIFIABLE\tHIDEWHENNOVALUE\r\n" +
            "PARAM\t11111111-1111-1111-1111-111111111111\tTest_Code\tTEXT\t\t1\t1\tElement code\t1\t0\r\n" +
            "PARAM\t22222222-2222-2222-2222-222222222222\tTest_Area\tAREA\t\t2\t1\tПлощадь\t1\t0\r\n" +
            "PARAM\t33333333-3333-3333-3333-333333333333\tTest_Flag\tYESNO\t\t1\t1\tBoolean flag\t1\t0\r\n" +
            "PARAM\t44444444-4444-4444-4444-444444444444\tTest_Stage\tINTEGER\t\t1\t1\tStage\t1\t0\r\n" +
            "PARAM\t55555555-5555-5555-5555-555555555555\tTest_Кириллица\tTEXT\t\t1\t1\tПараметр\t1\t0\r\n";

        // ------------------------------------------------------------------
        // SharedParameterFile decoding & parsing
        // ------------------------------------------------------------------

        private static byte[] WithPreamble(Encoding enc, string text)
        {
            var pre = enc.GetPreamble();
            var body = enc.GetBytes(text);
            var buf = new byte[pre.Length + body.Length];
            Buffer.BlockCopy(pre, 0, buf, 0, pre.Length);
            Buffer.BlockCopy(body, 0, buf, pre.Length, body.Length);
            return buf;
        }

        [Fact]
        public void SharedParameterFile_DecodesUtf16LeUtf16BeAndUtf8()
        {
            var utf16LeBytes = WithPreamble(new UnicodeEncoding(bigEndian: false, byteOrderMark: true), SampleSpfContent);
            var utf16LeNoBomBytes = new UnicodeEncoding(bigEndian: false, byteOrderMark: false).GetBytes(SampleSpfContent);
            var utf16BeBytes = WithPreamble(new UnicodeEncoding(bigEndian: true, byteOrderMark: true), SampleSpfContent);
            var utf8BomBytes = WithPreamble(new UTF8Encoding(encoderShouldEmitUTF8Identifier: true), SampleSpfContent);
            var utf8PlainBytes = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false).GetBytes(SampleSpfContent);

            foreach (var bytes in new[] { utf16LeBytes, utf16LeNoBomBytes, utf16BeBytes, utf8BomBytes, utf8PlainBytes })
            {
                string decoded = SharedParameterFile.DecodeBytes(bytes);
                Assert.NotNull(decoded);
                var spf = SharedParameterFile.Parse(decoded);
                Assert.True(spf.IsValid);
                Assert.Equal(5, spf.ByName.Count);
                Assert.Equal(5, spf.ByGuid.Count);
                Assert.True(spf.ByName.TryGetValue("Test_Кириллица", out var cyrDef));
                Assert.Equal(new Guid("55555555-5555-5555-5555-555555555555"), cyrDef.Guid);
                Assert.Equal("TEXT", cyrDef.DataType);
                Assert.Equal("Common", cyrDef.GroupName);
            }
        }

        [Fact]
        public void SharedParameterFile_RejectsNonSharedParamText()
        {
            Assert.False(SharedParameterFile.Parse("hello world\nnot a shared param file").IsValid);
            Assert.False(SharedParameterFile.Parse("{\"schema_version\":\"0.3\"}").IsValid);
            Assert.False(SharedParameterFile.Parse("*META\tVERSION\nMETA\t2").IsValid);
        }

        [Fact]
        public void SharedParameterFile_TryResolve_SupportsNameGuidAndIgnoresBip()
        {
            var spf = SharedParameterFile.Parse(SampleSpfContent);
            Assert.True(spf.TryResolve("test_area", 12.5, out var byName));
            Assert.Equal("Test_Area", byName.Name);

            Assert.True(spf.TryResolve("guid:11111111-1111-1111-1111-111111111111", "A-01", out var byGuidKey));
            Assert.Equal("Test_Code", byGuidKey.Name);

            var guidVal = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["guid"] = "33333333-3333-3333-3333-333333333333",
                ["value"] = true
            };
            Assert.True(spf.TryResolve("CustomAlias", guidVal, out var byValGuid));
            Assert.Equal("Test_Flag", byValGuid.Name);

            Assert.False(spf.TryResolve("bip:ALL_MODEL_MARK", "M1", out _));
            Assert.False(spf.TryResolve("NotInFile_Param", "val", out _));
        }

        // ------------------------------------------------------------------
        // SharedParamBindingPlanner
        // ------------------------------------------------------------------

        [Fact]
        public void BindingPlanner_BatchesCategoriesIntoOneActionPerParameter()
        {
            var g1 = new Guid("11111111-1111-1111-1111-111111111111");
            var g2 = new Guid("22222222-2222-2222-2222-222222222222");
            var requests = new List<RequestedParamBinding>
            {
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = g1, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Walls" },
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = g1, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Floors" },
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = g1, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Walls" },
                new RequestedParamBinding { ParameterName = "Test_Area", Guid = g2, DataType = "AREA", IsInstance = false, CategoryKey = "OST_Doors" }
            };

            var plan = SharedParamBindingPlanner.Plan(new Dictionary<string, ExistingDocParamBinding>(), requests);
            Assert.Empty(plan.Warnings);
            Assert.Equal(2, plan.Actions.Count);

            var areaAct = plan.Actions.Single(a => a.Name == "Test_Area");
            Assert.False(areaAct.IsInstance);
            Assert.False(areaAct.AlreadyBoundInDoc);
            Assert.Equal(new[] { "OST_Doors" }, areaAct.CategoriesToAdd);

            var codeAct = plan.Actions.Single(a => a.Name == "Test_Code");
            Assert.True(codeAct.IsInstance);
            Assert.False(codeAct.AlreadyBoundInDoc);
            Assert.Equal(new[] { "OST_Floors", "OST_Walls" }, codeAct.CategoriesToAdd);
        }

        [Fact]
        public void BindingPlanner_ExistingBinding_AddsOnlyMissingCategoriesAndKeepsExisting()
        {
            var g1 = new Guid("11111111-1111-1111-1111-111111111111");
            var existing = new Dictionary<string, ExistingDocParamBinding>(StringComparer.OrdinalIgnoreCase)
            {
                ["Test_Code"] = new ExistingDocParamBinding
                {
                    Name = "Test_Code",
                    SharedGuid = g1,
                    IsInstance = true,
                    Categories = { "OST_Walls" }
                }
            };

            var requests = new List<RequestedParamBinding>
            {
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = g1, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Walls" },
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = g1, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Rooms" }
            };

            var plan = SharedParamBindingPlanner.Plan(existing, requests);
            Assert.Empty(plan.Warnings);
            Assert.Single(plan.Actions);
            var act = plan.Actions[0];
            Assert.True(act.AlreadyBoundInDoc);
            Assert.False(act.ReuseExistingDocDefinition);
            Assert.Equal(new[] { "OST_Rooms" }, act.CategoriesToAdd);
            Assert.Equal(new[] { "OST_Rooms", "OST_Walls" }, act.AllCategoriesAfter);
        }

        [Fact]
        public void BindingPlanner_InstanceVsTypeConflict_ExistingWinsElseInstanceWinsWithOneWarning()
        {
            var g1 = new Guid("11111111-1111-1111-1111-111111111111");
            var g2 = new Guid("22222222-2222-2222-2222-222222222222");
            var existing = new Dictionary<string, ExistingDocParamBinding>(StringComparer.OrdinalIgnoreCase)
            {
                ["ExistingType"] = new ExistingDocParamBinding
                {
                    Name = "ExistingType",
                    SharedGuid = g1,
                    IsInstance = false,
                    Categories = { "OST_Walls" }
                }
            };

            var requests = new List<RequestedParamBinding>
            {
                // Conflicts with existing Type binding -> existing Type wins
                new RequestedParamBinding { ParameterName = "ExistingType", Guid = g1, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Floors" },
                new RequestedParamBinding { ParameterName = "ExistingType", Guid = g1, DataType = "TEXT", IsInstance = false, CategoryKey = "OST_Doors" },
                // New param requested both ways -> Instance wins
                new RequestedParamBinding { ParameterName = "NewBoth", Guid = g2, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Walls" },
                new RequestedParamBinding { ParameterName = "NewBoth", Guid = g2, DataType = "TEXT", IsInstance = false, CategoryKey = "OST_Doors" }
            };

            var plan = SharedParamBindingPlanner.Plan(existing, requests);
            Assert.Equal(2, plan.Warnings.Count);
            Assert.All(plan.Warnings, w => Assert.Equal("SHARED_PARAM_BINDING_CONFLICT", w["code"]));

            var existingAct = plan.Actions.Single(a => a.Name == "ExistingType");
            Assert.False(existingAct.IsInstance);
            Assert.Equal(new[] { "OST_Doors" }, existingAct.CategoriesToAdd);
            Assert.False(plan.EffectiveIsInstanceByName["ExistingType"]);

            var newAct = plan.Actions.Single(a => a.Name == "NewBoth");
            Assert.True(newAct.IsInstance);
            Assert.Equal(new[] { "OST_Walls" }, newAct.CategoriesToAdd);
            Assert.True(plan.EffectiveIsInstanceByName["NewBoth"]);
        }

        [Fact]
        public void BindingPlanner_DifferentGuidSameName_ReusesExistingAndWarnsOnce()
        {
            var docGuid = new Guid("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa");
            var fileGuid = new Guid("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb");
            var existing = new Dictionary<string, ExistingDocParamBinding>(StringComparer.OrdinalIgnoreCase)
            {
                ["Test_Code"] = new ExistingDocParamBinding
                {
                    Name = "Test_Code",
                    SharedGuid = docGuid,
                    IsInstance = true,
                    Categories = { "OST_Walls" }
                }
            };

            var requests = new List<RequestedParamBinding>
            {
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = fileGuid, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Walls" },
                new RequestedParamBinding { ParameterName = "Test_Code", Guid = fileGuid, DataType = "TEXT", IsInstance = true, CategoryKey = "OST_Levels" }
            };

            var plan = SharedParamBindingPlanner.Plan(existing, requests);
            Assert.Single(plan.Warnings);
            Assert.Equal("SHARED_PARAM_GUID_MISMATCH", plan.Warnings[0]["code"]);
            Assert.True(SharedParamBindingPlanner.IsBoundWithOtherGuid(existing, "test_code", fileGuid));
            Assert.False(SharedParamBindingPlanner.IsBoundWithOtherGuid(existing, "Test_Code", docGuid));
            Assert.False(SharedParamBindingPlanner.IsBoundWithOtherGuid(existing, "Other", fileGuid));
            Assert.Single(plan.Actions);
            var act = plan.Actions[0];
            Assert.True(act.ReuseExistingDocDefinition);
            Assert.True(act.AlreadyBoundInDoc);
            Assert.Equal(docGuid, act.Guid);
            Assert.Equal(new[] { "OST_Levels" }, act.CategoriesToAdd);
        }

        // ------------------------------------------------------------------
        // ParameterValueConverter (units, invariant culture, Yes/No, invalid text, round-trip)
        // ------------------------------------------------------------------

        [Fact]
        public void ValueConverter_TextFormatting_UsesInvariantCultureAndDropsIntegralDecimal()
        {
            var prevCulture = Thread.CurrentThread.CurrentCulture;
            try
            {
                Thread.CurrentThread.CurrentCulture = CultureInfo.GetCultureInfo("ru-RU");

                Assert.True(ParameterValueConverter.TryFormatForStringParameter(1.5, out string s1, out _));
                Assert.Equal("1.5", s1);

                Assert.True(ParameterValueConverter.TryFormatForStringParameter(1.0, out string s2, out _));
                Assert.Equal("1", s2);

                Assert.True(ParameterValueConverter.TryFormatForStringParameter(-0.0, out string s3, out _));
                Assert.Equal("0", s3);

                Assert.True(ParameterValueConverter.TryFormatForStringParameter(3000.0, out string s4, out _));
                Assert.Equal("3000", s4);

                Assert.True(ParameterValueConverter.TryFormatForStringParameter(true, out string s5, out _));
                Assert.Equal("true", s5);

                Assert.False(ParameterValueConverter.TryFormatForStringParameter(double.NaN, out _, out _));
            }
            finally
            {
                Thread.CurrentThread.CurrentCulture = prevCulture;
            }
        }

        [Fact]
        public void ValueConverter_YesNo_AcceptsBoolAndZeroOne_RejectsInvalid()
        {
            Assert.True(ParameterValueConverter.TryConvertYesNo(true, out int v1, out _));
            Assert.Equal(1, v1);
            Assert.True(ParameterValueConverter.TryConvertYesNo(false, out int v2, out _));
            Assert.Equal(0, v2);
            Assert.True(ParameterValueConverter.TryConvertYesNo(1, out int v3, out _));
            Assert.Equal(1, v3);
            Assert.True(ParameterValueConverter.TryConvertYesNo(0L, out int v4, out _));
            Assert.Equal(0, v4);
            Assert.True(ParameterValueConverter.TryConvertYesNo("true", out int v5, out _));
            Assert.Equal(1, v5);
            Assert.True(ParameterValueConverter.TryConvertYesNo("0", out int v6, out _));
            Assert.Equal(0, v6);

            Assert.False(ParameterValueConverter.TryConvertYesNo(2, out _, out _));
            Assert.False(ParameterValueConverter.TryConvertYesNo("maybe", out _, out _));
            Assert.False(ParameterValueConverter.TryConvertYesNo("Да", out _, out _));
        }

        [Fact]
        public void ValueConverter_NumericParameters_RejectTextWithWarning()
        {
            Assert.False(ParameterValueConverter.TryConvertInteger("42", out _, out string intErr));
            Assert.Contains("Text value", intErr);
            Assert.False(ParameterValueConverter.TryConvertInteger(3.5, out _, out _));
            Assert.False(ParameterValueConverter.TryConvertInteger(true, out _, out _));
            Assert.True(ParameterValueConverter.TryConvertInteger(3.0, out int okInt, out _));
            Assert.Equal(3, okInt);

            Assert.False(ParameterValueConverter.TryConvertDoubleToRevitInternal("12.5", null, DoubleParameterKind.Area, 1.0 / 304.8, out _, out string dblErr));
            Assert.Contains("Text value", dblErr);
            Assert.False(ParameterValueConverter.TryConvertDoubleToRevitInternal("1,5", null, DoubleParameterKind.Number, 1.0 / 304.8, out _, out _));
            Assert.False(ParameterValueConverter.TryConvertDoubleToRevitInternal(true, null, DoubleParameterKind.Number, 1.0 / 304.8, out _, out _));
        }

        [Fact]
        public void ValueConverter_BareUnitsAndPullRoundTrip_MatchRevitInternalUnits()
        {
            const double mmToFt = 1.0 / 304.8;
            const double mToFt = 1.0 / 0.3048;

            // Area: bare m2 -> sq ft
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(10.0, null, DoubleParameterKind.Area, mmToFt, out double areaFt2, out _));
            Assert.Equal(10.0 / (0.3048 * 0.3048), areaFt2, 8);

            // Volume: bare m3 -> cu ft
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(2.5, null, DoubleParameterKind.Volume, mmToFt, out double volFt3, out _));
            Assert.Equal(2.5 / (0.3048 * 0.3048 * 0.3048), volFt3, 8);

            // Angle: bare degrees -> radians
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(90.0, null, DoubleParameterKind.Angle, mmToFt, out double angRad, out _));
            Assert.Equal(Math.PI / 2.0, angRad, 8);

            // Length: IR units (mm or m) -> ft
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(304.8, null, DoubleParameterKind.Length, mmToFt, out double lenMmFt, out _));
            Assert.Equal(1.0, lenMmFt, 8);
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(0.3048, null, DoubleParameterKind.Length, mToFt, out double lenMFt, out _));
            Assert.Equal(1.0, lenMFt, 8);

            // Number: stays as is
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(42.25, null, DoubleParameterKind.Number, mmToFt, out double numVal, out _));
            Assert.Equal(42.25, numVal, 8);

            // Slope: bare rise/run stays as is
            Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(0.05, null, DoubleParameterKind.Slope, mmToFt, out double slopeVal, out _));
            Assert.Equal(0.05, slopeVal, 8);

            // Pull -> Apply round-trip for every DoubleParameterKind (even when IR uses meters!)
            var cases = new[]
            {
                (DoubleParameterKind.Area, areaFt2),
                (DoubleParameterKind.Volume, volFt3),
                (DoubleParameterKind.Angle, angRad),
                (DoubleParameterKind.Length, 9.842519685), // 3000 mm
                (DoubleParameterKind.Slope, 0.083333),
                (DoubleParameterKind.Number, 123.456)
            };

            foreach (var (kind, internalVal) in cases)
            {
                object pulled = ParameterValueConverter.ConvertRevitInternalDoubleForPull(internalVal, kind);
                ParameterValueConverter.UnwrapValueAndUnit(pulled, out var eff, out var unit);
                Assert.True(ParameterValueConverter.TryConvertDoubleToRevitInternal(eff, unit, kind, mToFt, out double roundTripped, out _));
                Assert.Equal(internalVal, roundTripped, 4);
            }
        }

        [Fact]
        public void ValueConverter_EmptyStringDoesNotCauseEndlessMetadataUpdates()
        {
            // Missing param that will be bound -> update once
            Assert.True(ParameterValueConverter.IsEmptyOrMissingNeedsUpdate(
                paramExists: false, paramIsReadOnly: false, paramHasValue: false,
                isStringParam: false, currentStringValue: null, requestedRawValue: "", willBeBoundToTarget: true));

            // Existing string param with empty value and requested "" -> noop (no loop!)
            Assert.False(ParameterValueConverter.IsEmptyOrMissingNeedsUpdate(
                paramExists: true, paramIsReadOnly: false, paramHasValue: false,
                isStringParam: true, currentStringValue: "", requestedRawValue: "", willBeBoundToTarget: false));

            // Existing string param with empty value and requested "A1" -> update
            Assert.True(ParameterValueConverter.IsEmptyOrMissingNeedsUpdate(
                paramExists: true, paramIsReadOnly: false, paramHasValue: false,
                isStringParam: true, currentStringValue: null, requestedRawValue: "A1", willBeBoundToTarget: false));

            // Existing string param already populated -> noop
            Assert.False(ParameterValueConverter.IsEmptyOrMissingNeedsUpdate(
                paramExists: true, paramIsReadOnly: false, paramHasValue: true,
                isStringParam: true, currentStringValue: "A1", requestedRawValue: "A1", willBeBoundToTarget: false));

            // Missing param that CANNOT be bound (e.g. kind conflict) -> noop (no loop!)
            Assert.False(ParameterValueConverter.IsEmptyOrMissingNeedsUpdate(
                paramExists: false, paramIsReadOnly: false, paramHasValue: false,
                isStringParam: false, currentStringValue: null, requestedRawValue: "A1", willBeBoundToTarget: false));
        }

        // ------------------------------------------------------------------
        // ParameterWarningAggregator
        // ------------------------------------------------------------------

        [Fact]
        public void WarningAggregator_CollapsesThousandsIntoOnePerParamWithCap5AndHint()
        {
            var agg = new ParameterWarningAggregator();
            for (int i = 0; i < 10000; i++)
                agg.Record("Missing_Param", $"wall/{i}", isReadOnly: false);
            agg.Record("ReadOnly_Param", "wall/0", isReadOnly: true);

            var warningsNoSpf = new List<Dictionary<string, object>>();
            agg.FlushTo(warningsNoSpf, sharedParamsProvided: false);

            Assert.Equal(2, warningsNoSpf.Count);
            var wMissing = warningsNoSpf.Single(w => (string)w["parameter"] == "Missing_Param");
            Assert.Equal("parameter_applier", wMissing["source"]);
            Assert.Equal(10000, wMissing["count"]);
            var keys = Assert.IsType<List<object>>(wMissing["sync_keys"]);
            Assert.Equal(5, keys.Count);
            Assert.True(wMissing.ContainsKey("hint"));
            Assert.Contains("--shared-params", (string)wMissing["hint"]);

            var wReadOnly = warningsNoSpf.Single(w => (string)w["parameter"] == "ReadOnly_Param");
            Assert.Equal("parameter_applier", wReadOnly["source"]);
            Assert.Equal(1, wReadOnly["count"]);
            Assert.False(wReadOnly.ContainsKey("hint"));

            // When --shared-params WAS provided, do not add the "--shared-params" hint.
            var agg2 = new ParameterWarningAggregator();
            agg2.Record("NotInFile", "wall/1", isReadOnly: false);
            var warningsWithSpf = new List<Dictionary<string, object>>();
            agg2.FlushTo(warningsWithSpf, sharedParamsProvided: true);
            Assert.Single(warningsWithSpf);
            Assert.False(warningsWithSpf[0].ContainsKey("hint"));
        }

        // ------------------------------------------------------------------
        // IrCategoryResolver (levels, rooms, walls, columns, ramps, families)
        // ------------------------------------------------------------------

        [Fact]
        public void IrCategoryResolver_InfersLevelRoomAndElementCategories()
        {
            Assert.Equal("OST_Levels", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "level" }));
            Assert.Equal("OST_Rooms", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "room" }));
            Assert.Equal("OST_Areas", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "area" }));
            Assert.Equal("OST_Walls", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "wall" }));
            Assert.Equal("OST_StructuralColumns", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "column" }));
            Assert.Equal("OST_Columns", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "column", ["structural"] = false }));
            Assert.Equal("OST_Doors", IrCategoryResolver.InferCategoryKey(new Dictionary<string, object> { ["kind"] = "family_instance", ["category"] = "OST_Doors" }));

            var famCats = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase) { ["fam/win"] = "OST_Windows" };
            Assert.Equal("OST_Windows", IrCategoryResolver.InferCategoryKey(
                new Dictionary<string, object> { ["kind"] = "family_instance", ["family_ref"] = "fam/win" },
                famCats));
        }
    }
}
