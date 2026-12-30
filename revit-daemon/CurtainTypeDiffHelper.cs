using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace Bimmux.RevitDaemon
{
    internal enum SystemTypeEnsureOutcome
    {
        Unchanged = 0,
        Created = 1,
        Updated = 2
    }

    internal enum ExistingTypeAction
    {
        NoChange = 0,
        UpdateOwnedInPlace = 1,
        WarnUnownedDiffers = 2
    }

    internal sealed class TypeDiffEvaluation
    {
        public ExistingTypeAction Action { get; set; }
        public string WarningCode { get; set; }
        public List<string> Differences { get; set; } = new List<string>();
        public Dictionary<string, object> Warning { get; set; }
    }

    internal sealed class CurtainWallTypeSnapshot
    {
        public string TypeName { get; set; }
        public string VerticalInteriorMullion { get; set; }
        public string VerticalBorder1Mullion { get; set; }
        public string VerticalBorder2Mullion { get; set; }
        public string HorizontalInteriorMullion { get; set; }
        public string HorizontalBorder1Mullion { get; set; }
        public string HorizontalBorder2Mullion { get; set; }
        public string DefaultPanelName { get; set; }
        public string DefaultPanelFullName { get; set; }
        public double? DefaultPanelThicknessMm { get; set; }
        public int? VerticalGridLayout { get; set; }
        public int? HorizontalGridLayout { get; set; }
        public double? VerticalGridSpacingMm { get; set; }
        public double? HorizontalGridSpacingMm { get; set; }
        public string ContinuousJoinCondition { get; set; }
    }

    internal sealed class CurtainPanelTypeSnapshot
    {
        public string TypeName { get; set; }
        public double? ThicknessMm { get; set; }
        public double? OffsetMm { get; set; }
        public string MaterialName { get; set; }
    }

    internal sealed class MullionTypeSnapshot
    {
        public string TypeName { get; set; }
        public double? WidthMm { get; set; }
        public double? DepthMm { get; set; }
        public double? OffsetMm { get; set; }
        public string MaterialName { get; set; }
    }

    internal sealed class CompoundSystemTypeSnapshot
    {
        public string Kind { get; set; }
        public string TypeName { get; set; }
        public double? TotalThicknessMm { get; set; }
        public int? LayerCount { get; set; }
        public List<double> LayerThicknessesMm { get; set; } = new List<double>();
        public List<string> LayerMaterials { get; set; } = new List<string>();
        public bool IsIncompatibleWallKind { get; set; }
    }

    /// <summary>
    /// Pure-managed ownership and composition diff engine for curtain wall types, curtain panel types,
    /// mullion types, and compound system types (wall/floor/roof/ceiling/toposolid).
    /// Zero RevitAPI runtime dependency so all policies execute directly in headless xUnit tests.
    /// </summary>
    internal static class CurtainTypeDiffHelper
    {
        internal const double ThicknessTolMm = 1.0;
        internal const double DimensionTolMm = 1.0;
        internal const string OwnedTypeCommentToken = "[bimmux:owned]";
        internal const string CodeCurtainTypeDiffers = "CURTAIN_TYPE_DIFFERS";
        internal const string CodeSystemTypeDiffers = "SYSTEM_TYPE_DIFFERS";

        /// <summary>
        /// Returns true only when a Revit ElementType was created/owned by bimmux (via BimmuxOwnershipSchema
        /// <c>bimmux_created</c> or recognized type-comment ownership marker) and not marked <c>adopted_native</c>.
        /// Pre-existing project/user types return false and must never be silently mutated.
        /// </summary>
        internal static bool IsBimmuxOwnedType(string originOwner, string typeComments = null)
        {
            if (ElementTracker.IsAdoptedNativeOwner(originOwner))
                return false;
            if (string.Equals(originOwner?.Trim(), ElementTracker.OriginOwnerBimmuxCreated, StringComparison.OrdinalIgnoreCase))
                return true;
            if (!string.IsNullOrWhiteSpace(typeComments))
            {
                string trimmed = typeComments.Trim();
                if (string.Equals(trimmed, BimBuilder.OwnTypeMark, StringComparison.OrdinalIgnoreCase) ||
                    trimmed.IndexOf(OwnedTypeCommentToken, StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    return true;
                }
            }
            return false;
        }

        internal static string AppendOwnedTypeCommentToken(string existingComments)
        {
            if (string.IsNullOrWhiteSpace(existingComments))
                return OwnedTypeCommentToken;
            if (existingComments.IndexOf(OwnedTypeCommentToken, StringComparison.OrdinalIgnoreCase) >= 0)
                return existingComments;
            return existingComments.TrimEnd() + " " + OwnedTypeCommentToken;
        }

        internal static bool TryParseGridLayout(object raw, out int layout)
        {
            layout = 0;
            if (raw == null)
                return false;
            if (raw is int i)
            {
                layout = i;
                return i >= 0 && i <= 4;
            }
            if (raw is long l)
            {
                layout = (int)l;
                return l >= 0 && l <= 4;
            }
            if (raw is double d && !double.IsNaN(d) && !double.IsInfinity(d))
            {
                int rounded = (int)Math.Round(d);
                if (Math.Abs(d - rounded) < 1e-6 && rounded >= 0 && rounded <= 4)
                {
                    layout = rounded;
                    return true;
                }
                return false;
            }

            string s = Convert.ToString(raw, CultureInfo.InvariantCulture)?.Trim().ToLowerInvariant();
            if (string.IsNullOrEmpty(s))
                return false;
            if (int.TryParse(s, NumberStyles.Integer, CultureInfo.InvariantCulture, out int parsed) && parsed >= 0 && parsed <= 4)
            {
                layout = parsed;
                return true;
            }

            switch (s.Replace(" ", "_").Replace("-", "_"))
            {
                case "none":
                    layout = 0;
                    return true;
                case "fixed_distance":
                    layout = 1;
                    return true;
                case "fixed_number":
                    layout = 2;
                    return true;
                case "maximum_spacing":
                    layout = 3;
                    return true;
                case "minimum_spacing":
                    layout = 4;
                    return true;
                default:
                    return false;
            }
        }

        internal static string FormatGridLayout(int layout)
        {
            switch (layout)
            {
                case 0: return "None";
                case 1: return "FixedDistance";
                case 2: return "FixedNumber";
                case 3: return "MaximumSpacing";
                case 4: return "MinimumSpacing";
                default: return layout.ToString(CultureInfo.InvariantCulture);
            }
        }

        internal static bool TryReadOptionalGridLayout(Dictionary<string, object> obj, string primaryKey, string aliasKey, out int layout)
        {
            layout = 0;
            if (obj == null)
                return false;
            if (obj.TryGetValue(primaryKey, out var raw1) && TryParseGridLayout(raw1, out layout))
                return true;
            if (!string.IsNullOrEmpty(aliasKey) && obj.TryGetValue(aliasKey, out var raw2) && TryParseGridLayout(raw2, out layout))
                return true;
            return false;
        }

        internal static double? TryReadOptionalDouble(Dictionary<string, object> obj, string primaryKey, string aliasKey = null)
        {
            if (obj == null)
                return null;
            if (obj.TryGetValue(primaryKey, out var raw1) && TryConvertFiniteDouble(raw1, out double v1))
                return v1;
            if (!string.IsNullOrEmpty(aliasKey) && obj.TryGetValue(aliasKey, out var raw2) && TryConvertFiniteDouble(raw2, out double v2))
                return v2;
            return null;
        }

        internal static TypeDiffEvaluation EvaluateCurtainWallType(
            string typeName,
            CurtainWallTypeSnapshot actual,
            Dictionary<string, object> irCurtainDef,
            double? expectedPanelThicknessMm,
            bool isBimmuxOwned)
        {
            var directDiffs = new List<string>();
            var allDiffs = new List<string>();
            actual ??= new CurtainWallTypeSnapshot { TypeName = typeName };

            if (irCurtainDef == null)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            var mullions = JsonCodec.FindObject(irCurtainDef, "mullions");
            if (mullions != null)
            {
                CompareMullionSlot("v_interior (vertical)", JsonCodec.GetString(mullions, "vertical"), actual.VerticalInteriorMullion, directDiffs, allDiffs);
                CompareMullionSlot("v_border1 (left)", JsonCodec.GetString(mullions, "left"), actual.VerticalBorder1Mullion, directDiffs, allDiffs);
                CompareMullionSlot("v_border2 (right)", JsonCodec.GetString(mullions, "right"), actual.VerticalBorder2Mullion, directDiffs, allDiffs);
                CompareMullionSlot("h_interior (horizontal)", JsonCodec.GetString(mullions, "horizontal"), actual.HorizontalInteriorMullion, directDiffs, allDiffs);
                CompareMullionSlot("h_border1 (bottom)", JsonCodec.GetString(mullions, "bottom"), actual.HorizontalBorder1Mullion, directDiffs, allDiffs);
                CompareMullionSlot("h_border2 (top)", JsonCodec.GetString(mullions, "top"), actual.HorizontalBorder2Mullion, directDiffs, allDiffs);
            }

            string expectedPanel = NormalizeName(JsonCodec.GetString(irCurtainDef, "panel"));
            if (expectedPanel != null)
            {
                if (!TypeNamesMatch(expectedPanel, actual.DefaultPanelName, actual.DefaultPanelFullName))
                {
                    string actLabel = NormalizeName(actual.DefaultPanelName) ?? NormalizeName(actual.DefaultPanelFullName) ?? "<None>";
                    string diff = $"default panel: Revit='{actLabel}' vs IR='{expectedPanel}'";
                    directDiffs.Add(diff);
                    allDiffs.Add(diff);
                }
            }

            double? expPanelThick = TryReadOptionalDouble(irCurtainDef, "panel_thickness_mm") ?? expectedPanelThicknessMm;
            if (expPanelThick.HasValue && actual.DefaultPanelThicknessMm.HasValue &&
                Math.Abs(actual.DefaultPanelThicknessMm.Value - expPanelThick.Value) > ThicknessTolMm)
            {
                allDiffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "panel thickness: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.DefaultPanelThicknessMm.Value,
                    expPanelThick.Value));
            }

            if (TryReadOptionalGridLayout(irCurtainDef, "vertical_layout", "v_layout", out int expVLayout) &&
                actual.VerticalGridLayout.HasValue &&
                actual.VerticalGridLayout.Value != expVLayout)
            {
                string diff = $"vertical grid layout: Revit='{FormatGridLayout(actual.VerticalGridLayout.Value)}' vs IR='{FormatGridLayout(expVLayout)}'";
                directDiffs.Add(diff);
                allDiffs.Add(diff);
            }

            if (TryReadOptionalGridLayout(irCurtainDef, "horizontal_layout", "h_layout", out int expHLayout) &&
                actual.HorizontalGridLayout.HasValue &&
                actual.HorizontalGridLayout.Value != expHLayout)
            {
                string diff = $"horizontal grid layout: Revit='{FormatGridLayout(actual.HorizontalGridLayout.Value)}' vs IR='{FormatGridLayout(expHLayout)}'";
                directDiffs.Add(diff);
                allDiffs.Add(diff);
            }

            double? expVSpacing = TryReadOptionalDouble(irCurtainDef, "vertical_spacing_mm", "v_spacing_mm");
            if (expVSpacing.HasValue && actual.VerticalGridSpacingMm.HasValue &&
                Math.Abs(actual.VerticalGridSpacingMm.Value - expVSpacing.Value) > DimensionTolMm)
            {
                string diff = string.Format(
                    CultureInfo.InvariantCulture,
                    "vertical grid spacing: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.VerticalGridSpacingMm.Value,
                    expVSpacing.Value);
                directDiffs.Add(diff);
                allDiffs.Add(diff);
            }

            double? expHSpacing = TryReadOptionalDouble(irCurtainDef, "horizontal_spacing_mm", "h_spacing_mm");
            if (expHSpacing.HasValue && actual.HorizontalGridSpacingMm.HasValue &&
                Math.Abs(actual.HorizontalGridSpacingMm.Value - expHSpacing.Value) > DimensionTolMm)
            {
                string diff = string.Format(
                    CultureInfo.InvariantCulture,
                    "horizontal grid spacing: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.HorizontalGridSpacingMm.Value,
                    expHSpacing.Value);
                directDiffs.Add(diff);
                allDiffs.Add(diff);
            }

            string expContinuous = NormalizeName(JsonCodec.GetString(irCurtainDef, "continuous"));
            string actContinuous = NormalizeName(actual.ContinuousJoinCondition);
            if (expContinuous != null && actContinuous != null &&
                !string.Equals(expContinuous, actContinuous, StringComparison.OrdinalIgnoreCase))
            {
                string diff = $"join condition: Revit='{actContinuous}' vs IR='{expContinuous}'";
                directDiffs.Add(diff);
                allDiffs.Add(diff);
            }

            if (isBimmuxOwned)
            {
                if (directDiffs.Count == 0)
                    return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

                return new TypeDiffEvaluation
                {
                    Action = ExistingTypeAction.UpdateOwnedInPlace,
                    Differences = directDiffs
                };
            }

            if (allDiffs.Count == 0)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            return new TypeDiffEvaluation
            {
                Action = ExistingTypeAction.WarnUnownedDiffers,
                WarningCode = CodeCurtainTypeDiffers,
                Differences = allDiffs,
                Warning = BuildDiffWarning(
                    source: "curtain_wall",
                    code: CodeCurtainTypeDiffers,
                    typeKind: "curtain_wall",
                    typeName: typeName,
                    diffs: allDiffs)
            };
        }

        internal static TypeDiffEvaluation EvaluateCurtainPanelType(
            string typeName,
            CurtainPanelTypeSnapshot actual,
            Dictionary<string, object> irPanelDef,
            bool isBimmuxOwned)
        {
            var diffs = new List<string>();
            actual ??= new CurtainPanelTypeSnapshot { TypeName = typeName };

            if (irPanelDef == null)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            double? expThick = TryReadOptionalDouble(irPanelDef, "thickness_mm");
            if (expThick.HasValue && actual.ThicknessMm.HasValue &&
                Math.Abs(actual.ThicknessMm.Value - expThick.Value) > ThicknessTolMm)
            {
                diffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "thickness: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.ThicknessMm.Value,
                    expThick.Value));
            }

            double? expOffset = TryReadOptionalDouble(irPanelDef, "offset_mm");
            if (expOffset.HasValue && actual.OffsetMm.HasValue &&
                Math.Abs(actual.OffsetMm.Value - expOffset.Value) > DimensionTolMm)
            {
                diffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "offset: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.OffsetMm.Value,
                    expOffset.Value));
            }

            string expMat = NormalizeName(JsonCodec.GetString(irPanelDef, "material"));
            if (expMat != null)
            {
                string actMat = NormalizeName(actual.MaterialName);
                if (!string.Equals(expMat, actMat, StringComparison.OrdinalIgnoreCase))
                {
                    diffs.Add($"material: Revit='{actMat ?? "<None>"}' vs IR='{expMat}'");
                }
            }

            if (diffs.Count == 0)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            if (isBimmuxOwned)
            {
                return new TypeDiffEvaluation
                {
                    Action = ExistingTypeAction.UpdateOwnedInPlace,
                    Differences = diffs
                };
            }

            return new TypeDiffEvaluation
            {
                Action = ExistingTypeAction.WarnUnownedDiffers,
                WarningCode = CodeCurtainTypeDiffers,
                Differences = diffs,
                Warning = BuildDiffWarning(
                    source: "curtain_wall",
                    code: CodeCurtainTypeDiffers,
                    typeKind: "curtain_panel",
                    typeName: typeName,
                    diffs: diffs)
            };
        }

        internal static TypeDiffEvaluation EvaluateMullionType(
            string typeName,
            MullionTypeSnapshot actual,
            Dictionary<string, object> irMullionDef,
            bool isBimmuxOwned)
        {
            var diffs = new List<string>();
            actual ??= new MullionTypeSnapshot { TypeName = typeName };

            if (irMullionDef == null)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            double? expWidth = TryReadOptionalDouble(irMullionDef, "width_mm");
            if (expWidth.HasValue && actual.WidthMm.HasValue &&
                Math.Abs(actual.WidthMm.Value - expWidth.Value) > DimensionTolMm)
            {
                diffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "width: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.WidthMm.Value,
                    expWidth.Value));
            }

            double? expDepth = TryReadOptionalDouble(irMullionDef, "depth_mm");
            if (expDepth.HasValue && actual.DepthMm.HasValue &&
                Math.Abs(actual.DepthMm.Value - expDepth.Value) > DimensionTolMm)
            {
                diffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "depth: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.DepthMm.Value,
                    expDepth.Value));
            }

            double? expOffset = TryReadOptionalDouble(irMullionDef, "offset_mm");
            if (expOffset.HasValue && actual.OffsetMm.HasValue &&
                Math.Abs(actual.OffsetMm.Value - expOffset.Value) > DimensionTolMm)
            {
                diffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "offset: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.OffsetMm.Value,
                    expOffset.Value));
            }

            string expMat = NormalizeName(JsonCodec.GetString(irMullionDef, "material"));
            if (expMat != null)
            {
                string actMat = NormalizeName(actual.MaterialName);
                if (!string.Equals(expMat, actMat, StringComparison.OrdinalIgnoreCase))
                {
                    diffs.Add($"material: Revit='{actMat ?? "<None>"}' vs IR='{expMat}'");
                }
            }

            if (diffs.Count == 0)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            if (isBimmuxOwned)
            {
                return new TypeDiffEvaluation
                {
                    Action = ExistingTypeAction.UpdateOwnedInPlace,
                    Differences = diffs
                };
            }

            return new TypeDiffEvaluation
            {
                Action = ExistingTypeAction.WarnUnownedDiffers,
                WarningCode = CodeCurtainTypeDiffers,
                Differences = diffs,
                Warning = BuildDiffWarning(
                    source: "curtain_wall",
                    code: CodeCurtainTypeDiffers,
                    typeKind: "mullion",
                    typeName: typeName,
                    diffs: diffs)
            };
        }

        internal static TypeDiffEvaluation EvaluateCompoundSystemType(
            string kind,
            string typeName,
            CompoundSystemTypeSnapshot actual,
            Dictionary<string, object> irSysDef,
            bool isBimmuxOwned)
        {
            actual ??= new CompoundSystemTypeSnapshot { Kind = kind, TypeName = typeName };
            if (irSysDef == null)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            var unownedDiffs = new List<string>();
            var ownedDiffs = new List<string>();

            if (actual.IsIncompatibleWallKind)
            {
                string diff = "wall kind: Revit type is not a compound Basic wall";
                unownedDiffs.Add(diff);
                ownedDiffs.Add(diff);
            }

            var layersList = new List<Dictionary<string, object>>();
            if (irSysDef.TryGetValue("layers", out var lObj) && lObj is IList<object> rawLayers)
            {
                foreach (var item in rawLayers)
                {
                    if (item is Dictionary<string, object> ld)
                        layersList.Add(ld);
                }
            }

            double? expectedTotalMm = null;
            int? expectedLayerCount = null;
            if (layersList.Count > 0)
            {
                double sum = 0.0;
                foreach (var layer in layersList)
                {
                    double? lt = TryReadOptionalDouble(layer, "thickness_mm");
                    if (lt.HasValue && lt.Value > 0.0)
                        sum += lt.Value;
                }
                expectedTotalMm = sum;
                expectedLayerCount = layersList.Count;
            }
            else
            {
                double? th = TryReadOptionalDouble(irSysDef, "thickness_mm");
                if (th.HasValue && th.Value > 0.1)
                    expectedTotalMm = th.Value;
            }

            if (expectedTotalMm.HasValue && actual.TotalThicknessMm.HasValue &&
                Math.Abs(actual.TotalThicknessMm.Value - expectedTotalMm.Value) > ThicknessTolMm)
            {
                string diff = string.Format(
                    CultureInfo.InvariantCulture,
                    "total thickness: Revit={0:F1} mm vs IR={1:F1} mm",
                    actual.TotalThicknessMm.Value,
                    expectedTotalMm.Value);
                unownedDiffs.Add(diff);
                ownedDiffs.Add(diff);
            }

            if (expectedLayerCount.HasValue && actual.LayerCount.HasValue &&
                actual.LayerCount.Value != expectedLayerCount.Value)
            {
                string diff = string.Format(
                    CultureInfo.InvariantCulture,
                    "layer count: Revit={0} vs IR={1}",
                    actual.LayerCount.Value,
                    expectedLayerCount.Value);
                unownedDiffs.Add(diff);
                ownedDiffs.Add(diff);
            }

            // For bimmux-owned types, also detect per-layer thickness/material drift when total & count match.
            if (isBimmuxOwned && ownedDiffs.Count == 0 && !actual.IsIncompatibleWallKind)
            {
                if (layersList.Count > 0 && actual.LayerThicknessesMm != null && actual.LayerThicknessesMm.Count == layersList.Count)
                {
                    for (int i = 0; i < layersList.Count; i++)
                    {
                        double expLayerThick = TryReadOptionalDouble(layersList[i], "thickness_mm") ?? 0.0;
                        if (Math.Abs(actual.LayerThicknessesMm[i] - expLayerThick) > ThicknessTolMm)
                        {
                            ownedDiffs.Add(string.Format(
                                CultureInfo.InvariantCulture,
                                "layer[{0}] thickness: Revit={1:F1} mm vs IR={2:F1} mm",
                                i,
                                actual.LayerThicknessesMm[i],
                                expLayerThick));
                        }

                        string expMat = NormalizeName(JsonCodec.GetString(layersList[i], "material"));
                        if (expMat != null && actual.LayerMaterials != null && i < actual.LayerMaterials.Count)
                        {
                            string actMat = NormalizeName(actual.LayerMaterials[i]);
                            if (!string.Equals(expMat, actMat, StringComparison.OrdinalIgnoreCase))
                                ownedDiffs.Add($"layer[{i}] material: Revit='{actMat ?? "<None>"}' vs IR='{expMat}'");
                        }
                    }
                }
                else if (layersList.Count == 0)
                {
                    string expMat = NormalizeName(JsonCodec.GetString(irSysDef, "material"));
                    if (expMat != null && actual.LayerMaterials != null && actual.LayerMaterials.Count == 1)
                    {
                        string actMat = NormalizeName(actual.LayerMaterials[0]);
                        if (!string.Equals(expMat, actMat, StringComparison.OrdinalIgnoreCase))
                            ownedDiffs.Add($"material: Revit='{actMat ?? "<None>"}' vs IR='{expMat}'");
                    }
                }
            }

            if (isBimmuxOwned)
            {
                if (ownedDiffs.Count == 0 || actual.IsIncompatibleWallKind)
                    return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

                return new TypeDiffEvaluation
                {
                    Action = ExistingTypeAction.UpdateOwnedInPlace,
                    Differences = ownedDiffs
                };
            }

            if (unownedDiffs.Count == 0)
                return new TypeDiffEvaluation { Action = ExistingTypeAction.NoChange };

            return new TypeDiffEvaluation
            {
                Action = ExistingTypeAction.WarnUnownedDiffers,
                WarningCode = CodeSystemTypeDiffers,
                Differences = unownedDiffs,
                Warning = BuildDiffWarning(
                    source: "pass0_system_types",
                    code: CodeSystemTypeDiffers,
                    typeKind: kind,
                    typeName: typeName,
                    diffs: unownedDiffs)
            };
        }

        private static void CompareMullionSlot(
            string slotLabel,
            string expectedRaw,
            string actualRaw,
            List<string> directDiffs,
            List<string> allDiffs)
        {
            string expected = NormalizeName(expectedRaw);
            string actual = NormalizeName(actualRaw);
            if (string.Equals(expected, actual, StringComparison.OrdinalIgnoreCase))
                return;

            string diff = $"{slotLabel} mullion: Revit='{actual ?? "<None>"}' vs IR='{expected ?? "<None>"}'";
            directDiffs.Add(diff);
            allDiffs.Add(diff);
        }

        internal static bool TypeNamesMatch(string expected, string actualName, string actualFullName = null)
        {
            string exp = NormalizeName(expected);
            string act = NormalizeName(actualName);
            string actFull = NormalizeName(actualFullName);
            if (exp == null && act == null && actFull == null)
                return true;
            if (exp == null)
                return false;
            if (act != null && string.Equals(exp, act, StringComparison.OrdinalIgnoreCase))
                return true;
            if (actFull != null && string.Equals(exp, actFull, StringComparison.OrdinalIgnoreCase))
                return true;

            int expColon = exp.IndexOf(':');
            if (expColon >= 0 && act != null)
            {
                string expSuffix = exp.Substring(expColon + 1).Trim();
                if (string.Equals(expSuffix, act, StringComparison.OrdinalIgnoreCase))
                    return true;
            }
            if (act != null)
            {
                int actColon = act.IndexOf(':');
                if (actColon >= 0)
                {
                    string actSuffix = act.Substring(actColon + 1).Trim();
                    if (string.Equals(exp, actSuffix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }
            return false;
        }

        private static string NormalizeName(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw))
                return null;
            string trimmed = raw.Trim();
            if (string.Equals(trimmed, "<None>", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(trimmed, "None", StringComparison.OrdinalIgnoreCase))
            {
                return null;
            }
            return trimmed;
        }

        private static bool TryConvertFiniteDouble(object raw, out double value)
        {
            value = 0.0;
            if (raw == null)
                return false;
            try
            {
                double d = Convert.ToDouble(raw, CultureInfo.InvariantCulture);
                if (double.IsNaN(d) || double.IsInfinity(d))
                    return false;
                value = d;
                return true;
            }
            catch
            {
                return false;
            }
        }

        private static Dictionary<string, object> BuildDiffWarning(
            string source,
            string code,
            string typeKind,
            string typeName,
            List<string> diffs)
        {
            string message =
                $"Existing project {typeKind} type '{typeName}' is not owned by bimmux and differs from IR ({string.Join("; ", diffs)}). " +
                "Left unchanged; rename the type in IR or align the Revit type manually.";

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = source,
                ["severity"] = "warning",
                ["code"] = code,
                ["type_kind"] = typeKind,
                ["type_name"] = typeName,
                ["sync_key"] = typeName,
                ["differences"] = diffs.Cast<object>().ToList(),
                ["message"] = message
            };
        }
    }

    internal sealed class PulledCurtainMaterialSpec
    {
        public string Name { get; set; }
        public int[] ColorRgb { get; set; }
        public int? Transparency { get; set; }
    }

    /// <summary>
    /// Pure-managed helpers for curtain wall per-segment mullion overrides, removed grid segments / merged cells,
    /// per-node mullion joins, non-destructive panel updates, and deterministic canonical pull output.
    /// Zero RevitAPI runtime dependency so all logic executes directly in headless xUnit tests.
    /// </summary>
    internal static class CurtainFidelityHelper
    {
        internal static bool IsEmptyPanelTypeName(string name)
        {
            if (string.IsNullOrWhiteSpace(name))
                return false;
            string t = name.Trim();
            if (string.Equals(t, "Empty", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(t, "Empty System Panel: Empty", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(t, "Empty Panel", StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }
            return t.IndexOf("Empty System Panel", StringComparison.OrdinalIgnoreCase) >= 0 ||
                   t.IndexOf("Пустая", StringComparison.OrdinalIgnoreCase) >= 0 ||
                   t.IndexOf("Пустой", StringComparison.OrdinalIgnoreCase) >= 0;
        }

        /// <summary>
        /// Returns true only when <c>curtain.panels</c> is explicitly provided in the IR spec.
        /// Omitting <c>curtain.panels</c> on an update must NOT revert existing custom panels to default.
        /// </summary>
        internal static bool ShouldSyncCellPanels(Dictionary<string, object> spec)
        {
            return spec != null && spec.TryGetValue("panels", out var raw) && raw != null;
        }

        internal static bool TryParseSideToSegment(
            int column,
            int row,
            string sideRaw,
            int colCount,
            int rowCount,
            out bool horizontal,
            out int lineIndex,
            out int segmentIndex)
        {
            horizontal = false;
            lineIndex = -1;
            segmentIndex = -1;
            if (column < 0 || row < 0 || column >= colCount || row >= rowCount || string.IsNullOrWhiteSpace(sideRaw))
                return false;
            switch (sideRaw.Trim().ToLowerInvariant())
            {
                case "left":
                    horizontal = false;
                    lineIndex = column;
                    segmentIndex = row;
                    return true;
                case "right":
                    horizontal = false;
                    lineIndex = column + 1;
                    segmentIndex = row;
                    return true;
                case "bottom":
                    horizontal = true;
                    lineIndex = row;
                    segmentIndex = column;
                    return true;
                case "top":
                    horizontal = true;
                    lineIndex = row + 1;
                    segmentIndex = column;
                    return true;
                default:
                    return false;
            }
        }

        internal static (int Column, int Row, string Side) CanonicalSideForLine(
            bool horizontal,
            int lineIndex,
            int segmentIndex,
            int colCount,
            int rowCount)
        {
            if (!horizontal)
            {
                bool isRight = lineIndex == colCount;
                return (isRight ? colCount - 1 : lineIndex, segmentIndex, isRight ? "right" : "left");
            }
            else
            {
                bool isTop = lineIndex == rowCount;
                return (segmentIndex, isTop ? rowCount - 1 : lineIndex, isTop ? "top" : "bottom");
            }
        }

        internal static string SlotNameForLine(bool horizontal, int lineIndex, int colCount, int rowCount)
        {
            if (!horizontal)
            {
                if (lineIndex == 0) return "left";
                if (lineIndex == colCount) return "right";
                return "vertical";
            }
            else
            {
                if (lineIndex == 0) return "bottom";
                if (lineIndex == rowCount) return "top";
                return "horizontal";
            }
        }

        /// <summary>
        /// Parses both <c>removed_grid_segments</c> and <c>merged_cells</c> into canonical interior segments:
        /// <c>(Horizontal: u=true/v=false, LineIndex: 0..interiorCount-1, SegmentIndex: 0..crossCount-1)</c>.
        /// </summary>
        internal static List<(bool Horizontal, int LineIndex, int SegmentIndex)> ResolveRemovedGridSegments(
            Dictionary<string, object> spec,
            int colCount,
            int rowCount,
            List<string> invalidEntries = null)
        {
            var set = new HashSet<(bool Horizontal, int LineIndex, int SegmentIndex)>();
            if (spec == null || colCount <= 0 || rowCount <= 0)
                return new List<(bool, int, int)>();

            if (spec.TryGetValue("removed_grid_segments", out var rawSegs) && rawSegs is IList<object> segList)
            {
                foreach (var item in segList.OfType<Dictionary<string, object>>())
                {
                    string axis = (JsonCodec.GetString(item, "axis", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    if (!TryReadNonNegInt(item, "line_index", out int lineIdx) ||
                        !TryReadNonNegInt(item, "segment_index", out int segIdx))
                    {
                        invalidEntries?.Add($"axis='{axis}' (missing line_index/segment_index)");
                        continue;
                    }
                    if (axis == "u")
                    {
                        if (lineIdx >= rowCount - 1 || segIdx >= colCount)
                        {
                            invalidEntries?.Add($"u line {lineIdx} seg {segIdx}");
                            continue;
                        }
                        set.Add((true, lineIdx, segIdx));
                    }
                    else if (axis == "v")
                    {
                        if (lineIdx >= colCount - 1 || segIdx >= rowCount)
                        {
                            invalidEntries?.Add($"v line {lineIdx} seg {segIdx}");
                            continue;
                        }
                        set.Add((false, lineIdx, segIdx));
                    }
                    else
                    {
                        invalidEntries?.Add($"axis='{axis}' line {lineIdx} seg {segIdx}");
                    }
                }
            }

            if (spec.TryGetValue("merged_cells", out var rawMerged) && rawMerged is IList<object> mergedList)
            {
                foreach (var item in mergedList.OfType<Dictionary<string, object>>())
                {
                    int col = -1, row = -1, colSpan = 0, rowSpan = 0;
                    if (!TryReadNonNegInt(item, "column", out col) ||
                        !TryReadNonNegInt(item, "row", out row) ||
                        !TryReadNonNegInt(item, "col_span", out colSpan) ||
                        !TryReadNonNegInt(item, "row_span", out rowSpan) ||
                        colSpan < 1 || rowSpan < 1 ||
                        col + colSpan > colCount || row + rowSpan > rowCount)
                    {
                        invalidEntries?.Add($"merged_cell {col}/{row} {colSpan}x{rowSpan}");
                        continue;
                    }
                    for (int dc = 0; dc < colSpan - 1; dc++)
                    {
                        for (int dr = 0; dr < rowSpan; dr++)
                            set.Add((false, col + dc, row + dr));
                    }
                    for (int dr = 0; dr < rowSpan - 1; dr++)
                    {
                        for (int dc = 0; dc < colSpan; dc++)
                            set.Add((true, row + dr, col + dc));
                    }
                }
            }

            return set
                .OrderBy(x => x.Horizontal ? 0 : 1) // "u" before "v"
                .ThenBy(x => x.LineIndex)
                .ThenBy(x => x.SegmentIndex)
                .ToList();
        }

        internal static Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), string> ResolveMullionTypeOverrides(
            Dictionary<string, object> spec,
            int colCount,
            int rowCount,
            List<string> invalidEntries = null)
        {
            var result = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), string>();
            if (spec == null || !spec.TryGetValue("mullion_types", out var raw) || !(raw is IList<object> list))
                return result;

            foreach (var item in list.OfType<Dictionary<string, object>>())
            {
                if (!TryReadNonNegInt(item, "column", out int col) ||
                    !TryReadNonNegInt(item, "row", out int row))
                {
                    invalidEntries?.Add("missing column/row");
                    continue;
                }
                string side = JsonCodec.GetString(item, "side", string.Empty);
                string typeName = JsonCodec.GetString(item, "type", string.Empty)?.Trim();
                if (string.IsNullOrEmpty(typeName) ||
                    !TryParseSideToSegment(col, row, side, colCount, rowCount, out bool horiz, out int lineIdx, out int segIdx))
                {
                    invalidEntries?.Add($"{col}/{row} {side} -> '{typeName}'");
                    continue;
                }
                result[(horiz, lineIdx, segIdx)] = typeName;
            }
            return result;
        }

        internal static Dictionary<(int UIndex, int VIndex), string> ResolveMullionJoinOverrides(
            Dictionary<string, object> spec,
            int colCount,
            int rowCount,
            List<string> invalidEntries = null)
        {
            var result = new Dictionary<(int UIndex, int VIndex), string>();
            if (spec == null || !spec.TryGetValue("mullion_joins", out var raw) || !(raw is IList<object> list))
                return result;

            foreach (var item in list.OfType<Dictionary<string, object>>())
            {
                if (!TryReadNonNegInt(item, "u_index", out int uIdx) ||
                    !TryReadNonNegInt(item, "v_index", out int vIdx))
                {
                    invalidEntries?.Add("missing u_index/v_index");
                    continue;
                }
                string cont = (JsonCodec.GetString(item, "continuous", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (uIdx > rowCount || vIdx > colCount || (cont != "vertical" && cont != "horizontal"))
                {
                    invalidEntries?.Add($"u={uIdx}, v={vIdx}, continuous='{cont}'");
                    continue;
                }
                result[(uIdx, vIdx)] = cont;
            }
            return result;
        }

        /// <summary>
        /// Infers whether vertical or horizontal mullions are continuous at a grid intersection node
        /// by comparing how close each direction's mullion curve endpoints reach the node coordinate.
        /// </summary>
        internal static string DetectNodeContinuousDirection(
            double nodeAlongFt,
            double nodeZFt,
            IReadOnlyList<(double Z0, double Z1, double WidthFt)> verticalMullions,
            IReadOnlyList<(double U0, double U1, double WidthFt)> horizontalMullions)
        {
            if (verticalMullions == null || verticalMullions.Count == 0 ||
                horizontalMullions == null || horizontalMullions.Count == 0)
            {
                return null;
            }

            double MinGapToNode(double nodeCoord, IEnumerable<(double A, double B)> spans)
            {
                double best = double.MaxValue;
                foreach (var (a, b) in spans)
                {
                    double lo = Math.Min(a, b);
                    double hi = Math.Max(a, b);
                    double gap = (nodeCoord >= lo && nodeCoord <= hi)
                        ? 0.0
                        : Math.Min(Math.Abs(nodeCoord - lo), Math.Abs(nodeCoord - hi));
                    if (gap < best) best = gap;
                }
                return best;
            }

            double vGap = MinGapToNode(nodeZFt, verticalMullions.Select(m => (m.Z0, m.Z1)));
            double hGap = MinGapToNode(nodeAlongFt, horizontalMullions.Select(m => (m.U0, m.U1)));

            const double ReachTolFt = 0.01;  // ~3 mm
            const double BreakMinFt = 0.015; // ~4.5 mm

            if (vGap <= ReachTolFt && hGap >= BreakMinFt && hGap > vGap + 0.005)
                return "vertical";
            if (hGap <= ReachTolFt && vGap >= BreakMinFt && vGap > hGap + 0.005)
                return "horizontal";
            return null;
        }

        /// <summary>
        /// Builds the canonical, deterministically ordered IR <c>curtain</c> object for Revit pull
        /// so <c>pull -&gt; apply -&gt; pull -&gt; plan</c> produces an identical content hash (<c>noop</c>).
        /// </summary>
        internal static Dictionary<string, object> BuildCanonicalPulledCurtainSpec(
            IReadOnlyList<double> columnSizes,
            IReadOnlyList<double> rowSizes,
            string defaultPanelName,
            string defaultPanelFullName,
            string defaultContinuous,
            IDictionary<string, string> defaultMullionBySlot,
            IEnumerable<(bool Horizontal, int LineIndex, int SegmentIndex)> skippedGridSegments,
            IEnumerable<(bool Horizontal, int LineIndex, int SegmentIndex, string MullionTypeName)> presentMullions,
            IEnumerable<(int Column, int Row, string PanelTypeName, string PanelFullName)> panels,
            IEnumerable<(int UIndex, int VIndex, string Continuous)> nodeJoins,
            Dictionary<string, object> mullionParams = null,
            Dictionary<string, object> panelParams = null,
            Dictionary<string, Dictionary<string, object>> panelParamsByType = null)
        {
            int colCount = columnSizes?.Count ?? 0;
            int rowCount = rowSizes?.Count ?? 0;
            var res = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["columns"] = (columnSizes ?? Array.Empty<double>()).Select(x => (object)x).ToList(),
                ["rows"] = (rowSizes ?? Array.Empty<double>()).Select(x => (object)x).ToList()
            };

            // 1. Canonical removed_grid_segments
            var skippedSet = new HashSet<(bool Horizontal, int LineIndex, int SegmentIndex)>();
            if (skippedGridSegments != null)
            {
                foreach (var s in skippedGridSegments)
                {
                    if (s.Horizontal && s.LineIndex >= 0 && s.LineIndex < rowCount - 1 && s.SegmentIndex >= 0 && s.SegmentIndex < colCount)
                        skippedSet.Add(s);
                    else if (!s.Horizontal && s.LineIndex >= 0 && s.LineIndex < colCount - 1 && s.SegmentIndex >= 0 && s.SegmentIndex < rowCount)
                        skippedSet.Add(s);
                }
            }

            // Convert interior line indices (0..n-2) to full line indices (1..n-1) for mullion lookup.
            var skippedFullLineSet = new HashSet<(bool Horizontal, int FullLineIndex, int SegmentIndex)>();
            foreach (var s in skippedSet)
                skippedFullLineSet.Add((s.Horizontal, s.LineIndex + 1, s.SegmentIndex));

            // 2. Per-segment present mullions -> mullion_types (diffs from wall type) and remove_mullions (missing defaults)
            var presentMap = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), string>();
            if (presentMullions != null)
            {
                foreach (var m in presentMullions)
                {
                    if (!string.IsNullOrWhiteSpace(m.MullionTypeName))
                        presentMap[(m.Horizontal, m.LineIndex, m.SegmentIndex)] = m.MullionTypeName.Trim();
                }
            }

            var mullionTypesOut = new List<(int Col, int Row, string Side, string Type)>();
            var removeMullionsOut = new List<(int Col, int Row, string Side)>();

            string DefaultMullionFor(bool horizontal, int lineIdx)
            {
                if (defaultMullionBySlot == null) return null;
                string slot = SlotNameForLine(horizontal, lineIdx, colCount, rowCount);
                return defaultMullionBySlot.TryGetValue(slot, out var name) && !string.IsNullOrWhiteSpace(name)
                    ? name.Trim()
                    : null;
            }

            // Vertical lines 0..colCount, segments 0..rowCount-1
            for (int lineIdx = 0; lineIdx <= colCount; lineIdx++)
            {
                string defType = DefaultMullionFor(false, lineIdx);
                for (int r = 0; r < rowCount; r++)
                {
                    if (skippedFullLineSet.Contains((false, lineIdx, r)))
                        continue;
                    var (c, row, side) = CanonicalSideForLine(false, lineIdx, r, colCount, rowCount);
                    if (presentMap.TryGetValue((false, lineIdx, r), out var actualType))
                    {
                        if (defType == null || !CurtainTypeDiffHelper.TypeNamesMatch(defType, actualType))
                            mullionTypesOut.Add((c, row, side, actualType));
                    }
                    else if (defType != null)
                    {
                        removeMullionsOut.Add((c, row, side));
                    }
                }
            }

            // Horizontal lines 0..rowCount, segments 0..colCount-1
            for (int lineIdx = 0; lineIdx <= rowCount; lineIdx++)
            {
                string defType = DefaultMullionFor(true, lineIdx);
                for (int c = 0; c < colCount; c++)
                {
                    if (skippedFullLineSet.Contains((true, lineIdx, c)))
                        continue;
                    var (col, row, side) = CanonicalSideForLine(true, lineIdx, c, colCount, rowCount);
                    if (presentMap.TryGetValue((true, lineIdx, c), out var actualType))
                    {
                        if (defType == null || !CurtainTypeDiffHelper.TypeNamesMatch(defType, actualType))
                            mullionTypesOut.Add((col, row, side, actualType));
                    }
                    else if (defType != null)
                    {
                        removeMullionsOut.Add((col, row, side));
                    }
                }
            }

            // 3. Per-cell panels differing from wall type default (including Empty panels)
            var panelsOut = new List<(int Col, int Row, string Type)>();
            if (panels != null)
            {
                var seenCells = new HashSet<(int, int)>();
                foreach (var p in panels.OrderBy(x => x.Column).ThenBy(x => x.Row))
                {
                    if (p.Column < 0 || p.Row < 0 || !seenCells.Add((p.Column, p.Row)))
                        continue;
                    string actualName = string.IsNullOrWhiteSpace(p.PanelTypeName) ? p.PanelFullName?.Trim() : p.PanelTypeName.Trim();
                    if (string.IsNullOrEmpty(actualName))
                        continue;
                    bool isEmpty = IsEmptyPanelTypeName(actualName) || IsEmptyPanelTypeName(p.PanelFullName);
                    string emittedName = isEmpty ? "Empty" : actualName;
                    bool matchesDefault = !string.IsNullOrWhiteSpace(defaultPanelName) &&
                        CurtainTypeDiffHelper.TypeNamesMatch(defaultPanelName, actualName, p.PanelFullName);
                    if (!matchesDefault)
                        panelsOut.Add((p.Column, p.Row, emittedName));
                }
            }

            // 4. Per-node mullion_joins differing from wall type default continuous direction
            string normDefaultCont = string.Equals(defaultContinuous?.Trim(), "horizontal", StringComparison.OrdinalIgnoreCase)
                ? "horizontal"
                : "vertical";
            var joinsOut = new List<(int UIndex, int VIndex, string Continuous)>();
            if (nodeJoins != null)
            {
                var seenNodes = new HashSet<(int, int)>();
                foreach (var j in nodeJoins.OrderBy(x => x.UIndex).ThenBy(x => x.VIndex))
                {
                    if (j.UIndex < 0 || j.UIndex > rowCount || j.VIndex < 0 || j.VIndex > colCount)
                        continue;
                    string cont = (j.Continuous ?? string.Empty).Trim().ToLowerInvariant();
                    if ((cont != "vertical" && cont != "horizontal") || cont == normDefaultCont)
                        continue;
                    if (seenNodes.Add((j.UIndex, j.VIndex)))
                        joinsOut.Add((j.UIndex, j.VIndex, cont));
                }
            }

            if (panelsOut.Count > 0)
            {
                res["panels"] = panelsOut
                    .OrderBy(x => x.Col)
                    .ThenBy(x => x.Row)
                    .Select(x => (object)new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["column"] = x.Col,
                        ["row"] = x.Row,
                        ["type"] = x.Type
                    })
                    .ToList();
            }

            if (removeMullionsOut.Count > 0)
            {
                res["remove_mullions"] = removeMullionsOut
                    .OrderBy(x => x.Col)
                    .ThenBy(x => x.Row)
                    .ThenBy(x => x.Side, StringComparer.Ordinal)
                    .Select(x => (object)new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["column"] = x.Col,
                        ["row"] = x.Row,
                        ["side"] = x.Side
                    })
                    .ToList();
            }

            if (mullionTypesOut.Count > 0)
            {
                res["mullion_types"] = mullionTypesOut
                    .OrderBy(x => x.Col)
                    .ThenBy(x => x.Row)
                    .ThenBy(x => x.Side, StringComparer.Ordinal)
                    .Select(x => (object)new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["column"] = x.Col,
                        ["row"] = x.Row,
                        ["side"] = x.Side,
                        ["type"] = x.Type
                    })
                    .ToList();
            }

            if (skippedSet.Count > 0)
            {
                res["removed_grid_segments"] = skippedSet
                    .OrderBy(x => x.Horizontal ? 0 : 1)
                    .ThenBy(x => x.LineIndex)
                    .ThenBy(x => x.SegmentIndex)
                    .Select(x => (object)new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["axis"] = x.Horizontal ? "u" : "v",
                        ["line_index"] = x.LineIndex,
                        ["segment_index"] = x.SegmentIndex
                    })
                    .ToList();
            }

            if (joinsOut.Count > 0)
            {
                res["mullion_joins"] = joinsOut
                    .OrderBy(x => x.UIndex)
                    .ThenBy(x => x.VIndex)
                    .Select(x => (object)new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["u_index"] = x.UIndex,
                        ["v_index"] = x.VIndex,
                        ["continuous"] = x.Continuous
                    })
                    .ToList();
            }

            if (mullionParams != null && mullionParams.Count > 0)
                res["mullion_parameters"] = mullionParams;
            if (panelParams != null && panelParams.Count > 0)
                res["panel_parameters"] = panelParams;
            if (panelParamsByType != null && panelParamsByType.Count > 0)
            {
                res["panel_parameters_by_type"] = panelParamsByType.ToDictionary(
                    kv => kv.Key,
                    kv => (object)kv.Value,
                    StringComparer.Ordinal);
            }

            return res;
        }

        internal static bool TryRegisterPulledMullionSystemType(
            MullionTypeSnapshot snap,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys)
        {
            if (snap == null || string.IsNullOrWhiteSpace(snap.TypeName) || outSystemTypes == null || seenSystemTypeKeys == null)
                return false;
            string name = snap.TypeName.Trim();
            if (!seenSystemTypeKeys.Add("mullion:" + name.ToLowerInvariant()))
                return false;
            var obj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "mullion",
                ["name"] = name
            };
            if (snap.WidthMm.HasValue && snap.WidthMm.Value > 0.0)
                obj["width_mm"] = Math.Round(snap.WidthMm.Value, 2);
            if (snap.DepthMm.HasValue && snap.DepthMm.Value > 0.0)
                obj["depth_mm"] = Math.Round(snap.DepthMm.Value, 2);
            if (snap.OffsetMm.HasValue)
                obj["offset_mm"] = Math.Round(snap.OffsetMm.Value, 2);
            if (!string.IsNullOrWhiteSpace(snap.MaterialName))
                obj["material"] = snap.MaterialName.Trim();
            outSystemTypes.Add(obj);
            return true;
        }

        internal static bool TryRegisterPulledPanelSystemType(
            CurtainPanelTypeSnapshot snap,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys)
        {
            if (snap == null || string.IsNullOrWhiteSpace(snap.TypeName) || outSystemTypes == null || seenSystemTypeKeys == null)
                return false;
            string name = snap.TypeName.Trim();
            if (IsEmptyPanelTypeName(name))
                return false;
            if (!seenSystemTypeKeys.Add("curtain_panel:" + name.ToLowerInvariant()))
                return false;
            var obj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "curtain_panel",
                ["name"] = name
            };
            if (snap.ThicknessMm.HasValue && snap.ThicknessMm.Value > 0.0)
                obj["thickness_mm"] = Math.Round(snap.ThicknessMm.Value, 2);
            if (snap.OffsetMm.HasValue)
                obj["offset_mm"] = Math.Round(snap.OffsetMm.Value, 2);
            if (!string.IsNullOrWhiteSpace(snap.MaterialName))
                obj["material"] = snap.MaterialName.Trim();
            outSystemTypes.Add(obj);
            return true;
        }

        internal static bool TryRegisterPulledCurtainWallSystemType(
            CurtainWallTypeSnapshot snap,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys)
        {
            if (snap == null || string.IsNullOrWhiteSpace(snap.TypeName) || outSystemTypes == null || seenSystemTypeKeys == null)
                return false;
            string name = snap.TypeName.Trim();
            if (!seenSystemTypeKeys.Add("wall:" + name.ToLowerInvariant()))
                return false;

            var mullions = new Dictionary<string, object>(StringComparer.Ordinal);
            void AddSlot(string slot, string val)
            {
                if (!string.IsNullOrWhiteSpace(val))
                    mullions[slot] = val.Trim();
            }
            AddSlot("left", snap.VerticalBorder1Mullion);
            AddSlot("right", snap.VerticalBorder2Mullion);
            AddSlot("bottom", snap.HorizontalBorder1Mullion);
            AddSlot("top", snap.HorizontalBorder2Mullion);
            AddSlot("vertical", snap.VerticalInteriorMullion);
            AddSlot("horizontal", snap.HorizontalInteriorMullion);

            var curtainObj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["mullions"] = mullions
            };
            if (!string.IsNullOrWhiteSpace(snap.DefaultPanelName) && !IsEmptyPanelTypeName(snap.DefaultPanelName))
                curtainObj["panel"] = snap.DefaultPanelName.Trim();
            if (!string.IsNullOrWhiteSpace(snap.ContinuousJoinCondition))
                curtainObj["continuous"] = snap.ContinuousJoinCondition.Trim().ToLowerInvariant();

            outSystemTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = "wall",
                ["name"] = name,
                ["curtain"] = curtainObj
            });
            return true;
        }

        internal static bool TryRegisterPulledMaterial(
            PulledCurtainMaterialSpec mat,
            List<object> outMaterials,
            HashSet<string> seenMaterialKeys)
        {
            if (mat == null || string.IsNullOrWhiteSpace(mat.Name) || outMaterials == null || seenMaterialKeys == null)
                return false;
            string name = mat.Name.Trim();
            if (!seenMaterialKeys.Add(name.ToLowerInvariant()))
                return false;
            var obj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["name"] = name
            };
            if (mat.ColorRgb != null && mat.ColorRgb.Length == 3)
                obj["color_rgb"] = new List<object> { mat.ColorRgb[0], mat.ColorRgb[1], mat.ColorRgb[2] };
            if (mat.Transparency.HasValue && mat.Transparency.Value >= 0 && mat.Transparency.Value <= 100)
                obj["transparency"] = mat.Transparency.Value;
            outMaterials.Add(obj);
            return true;
        }

        /// <summary>
        /// Computes connected logical cell components across removed interior grid segments
        /// (matching <c>bimmux-geom::curtain_merged_components</c>). Each component is sorted by (Column, Row).
        /// </summary>
        internal static List<List<(int Column, int Row)>> ComputeMergedCellComponents(
            int colCount,
            int rowCount,
            IEnumerable<(bool Horizontal, int LineIndex, int SegmentIndex)> skippedGridSegments)
        {
            var components = new List<List<(int Column, int Row)>>();
            if (colCount <= 0 || rowCount <= 0)
                return components;

            var skipped = new HashSet<(bool Horizontal, int LineIndex, int SegmentIndex)>();
            if (skippedGridSegments != null)
            {
                foreach (var s in skippedGridSegments)
                    skipped.Add(s);
            }

            var visited = new bool[colCount, rowCount];
            var queue = new Queue<(int Column, int Row)>();
            for (int c = 0; c < colCount; c++)
            {
                for (int r = 0; r < rowCount; r++)
                {
                    if (visited[c, r])
                        continue;
                    var comp = new List<(int Column, int Row)>();
                    visited[c, r] = true;
                    queue.Enqueue((c, r));
                    while (queue.Count > 0)
                    {
                        var (cc, rr) = queue.Dequeue();
                        comp.Add((cc, rr));
                        // Right neighbor across interior V-line cc (between col cc and cc+1)
                        if (cc + 1 < colCount && !visited[cc + 1, rr] && skipped.Contains((false, cc, rr)))
                        {
                            visited[cc + 1, rr] = true;
                            queue.Enqueue((cc + 1, rr));
                        }
                        // Left neighbor across interior V-line cc-1
                        if (cc > 0 && !visited[cc - 1, rr] && skipped.Contains((false, cc - 1, rr)))
                        {
                            visited[cc - 1, rr] = true;
                            queue.Enqueue((cc - 1, rr));
                        }
                        // Upper neighbor across interior U-line rr (between row rr and rr+1)
                        if (rr + 1 < rowCount && !visited[cc, rr + 1] && skipped.Contains((true, rr, cc)))
                        {
                            visited[cc, rr + 1] = true;
                            queue.Enqueue((cc, rr + 1));
                        }
                        // Lower neighbor across interior U-line rr-1
                        if (rr > 0 && !visited[cc, rr - 1] && skipped.Contains((true, rr - 1, cc)))
                        {
                            visited[cc, rr - 1] = true;
                            queue.Enqueue((cc, rr - 1));
                        }
                    }
                    comp.Sort((a, b) => a.Column != b.Column ? a.Column.CompareTo(b.Column) : a.Row.CompareTo(b.Row));
                    components.Add(comp);
                }
            }
            return components;
        }

        /// <summary>
        /// Matches each Revit curtain panel/insert 1-to-1 to its exact merged cell component so non-rectangular
        /// (e.g. L-shaped) merged panels never steal unmerged neighbor cells inside their bounding box.
        /// </summary>
        internal static Dictionary<(int Column, int Row), TPanel> AssignPanelsToMergedComponents<TPanel>(
            int colCount,
            int rowCount,
            IReadOnlyList<double> vBounds,
            IReadOnlyList<double> uBounds,
            IReadOnlyList<List<(int Column, int Row)>> components,
            IReadOnlyList<(TPanel Panel, double? MinAlong, double? MaxAlong, double? MinZ, double? MaxZ, double? OriginAlong, double? OriginZ)> panels)
        {
            var result = new Dictionary<(int Column, int Row), TPanel>();
            if (components == null || components.Count == 0 || panels == null || panels.Count == 0)
                return result;

            var compBboxes = new (double MinAlong, double MaxAlong, double MinZ, double MaxZ)[components.Count];
            for (int k = 0; k < components.Count; k++)
            {
                double minA = double.MaxValue, maxA = double.MinValue, minZ = double.MaxValue, maxZ = double.MinValue;
                foreach (var (c, r) in components[k])
                {
                    if (vBounds[c] < minA) minA = vBounds[c];
                    if (vBounds[c + 1] > maxA) maxA = vBounds[c + 1];
                    if (uBounds[r] < minZ) minZ = uBounds[r];
                    if (uBounds[r + 1] > maxZ) maxZ = uBounds[r + 1];
                }
                compBboxes[k] = (minA, maxA, minZ, maxZ);
            }

            var usedPanels = new HashSet<int>();
            var usedComps = new HashSet<int>();

            // Pass 1: Global best-fit matching for panels with valid bounding boxes (order-independent).
            var bboxCandidates = new List<(double Error, int PanelIdx, int CompIdx)>();
            for (int pIdx = 0; pIdx < panels.Count; pIdx++)
            {
                var p = panels[pIdx];
                if (!p.MinAlong.HasValue || !p.MaxAlong.HasValue || !p.MinZ.HasValue || !p.MaxZ.HasValue)
                    continue;
                double pMinA = p.MinAlong.Value, pMaxA = p.MaxAlong.Value;
                double pMinZ = p.MinZ.Value, pMaxZ = p.MaxZ.Value;
                if (pMaxA - pMinA <= 1e-4 || pMaxZ - pMinZ <= 1e-4)
                    continue;

                for (int k = 0; k < components.Count; k++)
                {
                    var cb = compBboxes[k];
                    double overlapA = Math.Min(pMaxA, cb.MaxAlong) - Math.Max(pMinA, cb.MinAlong);
                    double overlapZ = Math.Min(pMaxZ, cb.MaxZ) - Math.Max(pMinZ, cb.MinZ);
                    if (overlapA <= 1e-4 || overlapZ <= 1e-4)
                        continue;

                    double err = Math.Abs(pMinA - cb.MinAlong)
                               + Math.Abs(pMaxA - cb.MaxAlong)
                               + Math.Abs(pMinZ - cb.MinZ)
                               + Math.Abs(pMaxZ - cb.MaxZ);
                    bboxCandidates.Add((err, pIdx, k));
                }
            }

            foreach (var cand in bboxCandidates.OrderBy(x => x.Error).ThenBy(x => x.PanelIdx).ThenBy(x => x.CompIdx))
            {
                if (!usedPanels.Contains(cand.PanelIdx) && !usedComps.Contains(cand.CompIdx))
                {
                    usedPanels.Add(cand.PanelIdx);
                    usedComps.Add(cand.CompIdx);
                    foreach (var cell in components[cand.CompIdx])
                        result[cell] = panels[cand.PanelIdx].Panel;
                }
            }

            // Pass 2: Fallback for remaining panels without bounding boxes (e.g. Empty System Panels) using origin.
            for (int pIdx = 0; pIdx < panels.Count; pIdx++)
            {
                if (usedPanels.Contains(pIdx))
                    continue;
                var p = panels[pIdx];
                if (!p.OriginAlong.HasValue || !p.OriginZ.HasValue)
                    continue;
                double oa = p.OriginAlong.Value;
                double oz = p.OriginZ.Value + 0.01;

                int bestComp = -1;
                double bestDist = double.MaxValue;
                double bestCenterDist = double.MaxValue;
                for (int k = 0; k < components.Count; k++)
                {
                    if (usedComps.Contains(k))
                        continue;
                    double minCellDist = double.MaxValue;
                    foreach (var (c, r) in components[k])
                    {
                        double da = oa < vBounds[c] ? vBounds[c] - oa : (oa > vBounds[c + 1] ? oa - vBounds[c + 1] : 0.0);
                        double dz = oz < uBounds[r] ? uBounds[r] - oz : (oz > uBounds[r + 1] ? oz - uBounds[r + 1] : 0.0);
                        double d = Math.Sqrt(da * da + dz * dz);
                        if (d < minCellDist) minCellDist = d;
                    }
                    var cb = compBboxes[k];
                    double ca = (cb.MinAlong + cb.MaxAlong) / 2.0;
                    double cz = (cb.MinZ + cb.MaxZ) / 2.0;
                    double centerDist = Math.Sqrt((oa - ca) * (oa - ca) + (oz - cz) * (oz - cz));

                    if (minCellDist < bestDist - 1e-6 || (Math.Abs(minCellDist - bestDist) <= 1e-6 && centerDist < bestCenterDist))
                    {
                        bestDist = minCellDist;
                        bestCenterDist = centerDist;
                        bestComp = k;
                    }
                }

                if (bestComp >= 0 && bestDist <= 0.5)
                {
                    usedPanels.Add(pIdx);
                    usedComps.Add(bestComp);
                    foreach (var cell in components[bestComp])
                        result[cell] = p.Panel;
                }
            }

            return result;
        }

        /// <summary>
        /// Pure-managed panel update planner that deduplicates merged panels BEFORE any Revit mutation:
        /// resolves one target type per distinct panel id (preferring any cell of that panel present in
        /// <paramref name="wantedByCell"/>, else <paramref name="defaultType"/>) and reports unmatched cells.
        /// </summary>
        internal static (List<(long PanelId, TType TargetType)> Updates, List<(int Column, int Row)> UnmatchedWantedCells)
            PlanCellPanelUpdates<TType>(
                IEnumerable<(long PanelId, int Column, int Row, bool IsInsert)> cellEntries,
                IDictionary<(int Column, int Row), TType> wantedByCell,
                TType defaultType,
                bool hasDefaultType)
        {
            var remainingWanted = wantedByCell != null
                ? new Dictionary<(int Column, int Row), TType>(wantedByCell)
                : new Dictionary<(int Column, int Row), TType>();

            var groups = new Dictionary<long, List<(int Column, int Row)>>();
            var groupOrder = new List<long>();
            if (cellEntries != null)
            {
                foreach (var entry in cellEntries)
                {
                    if (entry.IsInsert)
                    {
                        remainingWanted.Remove((entry.Column, entry.Row));
                        continue;
                    }
                    if (!groups.TryGetValue(entry.PanelId, out var list))
                    {
                        list = new List<(int Column, int Row)>();
                        groups[entry.PanelId] = list;
                        groupOrder.Add(entry.PanelId);
                    }
                    list.Add((entry.Column, entry.Row));
                }
            }

            var updates = new List<(long PanelId, TType TargetType)>();
            foreach (long panelId in groupOrder)
            {
                var cells = groups[panelId];
                cells.Sort((a, b) => a.Column != b.Column ? a.Column.CompareTo(b.Column) : a.Row.CompareTo(b.Row));
                bool foundOverride = false;
                TType chosen = defaultType;
                foreach (var cell in cells)
                {
                    if (!foundOverride && remainingWanted.TryGetValue(cell, out var overrideType))
                    {
                        chosen = overrideType;
                        foundOverride = true;
                    }
                    remainingWanted.Remove(cell);
                }

                if (foundOverride || hasDefaultType)
                    updates.Add((panelId, chosen));
            }

            var unmatched = remainingWanted.Keys
                .OrderBy(k => k.Column)
                .ThenBy(k => k.Row)
                .ToList();
            return (updates, unmatched);
        }

        private static bool TryReadNonNegInt(Dictionary<string, object> obj, string key, out int value)
        {
            value = -1;
            if (obj == null || !obj.TryGetValue(key, out var raw) || raw == null)
                return false;
            try
            {
                value = Convert.ToInt32(raw, CultureInfo.InvariantCulture);
                return value >= 0;
            }
            catch
            {
                return false;
            }
        }
    }
}
