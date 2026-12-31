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

    internal sealed class MullionProfileCurve2d
    {
        public string Type { get; set; }
        public double[] Start { get; set; }
        public double[] Mid { get; set; }
        public double[] End { get; set; }
    }

    internal sealed class MullionProfileSpec
    {
        public List<MullionProfileCurve2d> Curves { get; set; } = new List<MullionProfileCurve2d>();
        public List<double[]> Polygon { get; set; } = new List<double[]>();
        public double MinU { get; set; }
        public double MaxU { get; set; }
        public double MinV { get; set; }
        public double MaxV { get; set; }
        public double WidthMm => MaxU - MinU;
        public double DepthMm => MaxV - MinV;
        public double AreaMm2 { get; set; }
        public bool HasCustomProfile => Curves.Count > 0 || Polygon.Count >= 3;
        public bool IsValid { get; set; }
        public string ValidationError { get; set; }
    }

    internal sealed class MullionSegmentOverride
    {
        public string TypeName { get; set; }
        public double? RotationDeg { get; set; }
        public bool Mirrored { get; set; }
    }

    internal sealed class MullionOrientationPlan
    {
        public bool FlipWorkPlane { get; set; }
        public bool FlipFacing { get; set; }
        public bool FlipHand { get; set; }
        public double? SetAngleDeg { get; set; }
        public bool UnsupportedFlip { get; set; }
        public bool UnsupportedRotation { get; set; }
        public string Diagnostic { get; set; }
    }

    internal sealed class MullionTypeSnapshot
    {
        public string TypeName { get; set; }
        public double? WidthMm { get; set; }
        public double? DepthMm { get; set; }
        public double? OffsetMm { get; set; }
        public double? OffsetXMm { get; set; }
        public double? OffsetYMm { get; set; }
        public double? AngleDeg { get; set; }
        public string ProfileFamilyName { get; set; }
        public List<MullionProfileCurve2d> ProfileCurves { get; set; }
        public List<double[]> ProfilePolygon { get; set; }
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
        internal const double AngleTolDeg = 0.5;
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

            bool actualHasCustomProfile =
                !string.IsNullOrWhiteSpace(actual.ProfileFamilyName) ||
                (actual.ProfileCurves != null && actual.ProfileCurves.Count > 0) ||
                (actual.ProfilePolygon != null && actual.ProfilePolygon.Count >= 3);
            bool irHasCustomProfile = CurtainMullionProfileHelper.HasIncomingCustomProfile(irMullionDef);
            double? expOffsetX = TryReadOptionalDouble(irMullionDef, "offset_x_mm");

            if (actualHasCustomProfile && irHasCustomProfile)
            {
                var expectedSpec = CurtainMullionProfileHelper.ParseAndValidateMullionProfile(
                    irMullionDef,
                    shiftXMm: expOffsetX ?? 0.0);
                bool hasActualGeom = (actual.ProfileCurves != null && actual.ProfileCurves.Count >= 2) ||
                                     (actual.ProfilePolygon != null && actual.ProfilePolygon.Count >= 3);
                if (hasActualGeom && expectedSpec.IsValid)
                {
                    if (!CurtainMullionProfileHelper.ProfilesMatch(
                            actual.ProfileCurves,
                            actual.ProfilePolygon,
                            expectedSpec,
                            DimensionTolMm,
                            out string profileDiffReason))
                    {
                        diffs.Add($"profile: {profileDiffReason}");
                    }
                }
                else
                {
                    // Fallback when actual Revit profile geometry could not be extracted: compare profile extents/offset_x if known.
                    double? expWidth = TryReadOptionalDouble(irMullionDef, "width_mm")
                        ?? (expectedSpec.IsValid ? (double?)expectedSpec.WidthMm : null);
                    if (expWidth.HasValue && actual.WidthMm.HasValue &&
                        Math.Abs(actual.WidthMm.Value - expWidth.Value) > DimensionTolMm)
                    {
                        diffs.Add(string.Format(
                            CultureInfo.InvariantCulture,
                            "width: Revit={0:F1} mm vs IR={1:F1} mm",
                            actual.WidthMm.Value,
                            expWidth.Value));
                    }
                    double? expDepth = TryReadOptionalDouble(irMullionDef, "depth_mm")
                        ?? (expectedSpec.IsValid ? (double?)expectedSpec.DepthMm : null);
                    if (expDepth.HasValue && actual.DepthMm.HasValue &&
                        Math.Abs(actual.DepthMm.Value - expDepth.Value) > DimensionTolMm)
                    {
                        diffs.Add(string.Format(
                            CultureInfo.InvariantCulture,
                            "depth: Revit={0:F1} mm vs IR={1:F1} mm",
                            actual.DepthMm.Value,
                            expDepth.Value));
                    }
                    if (expOffsetX.HasValue && actual.OffsetXMm.HasValue &&
                        Math.Abs(actual.OffsetXMm.Value - expOffsetX.Value) > DimensionTolMm)
                    {
                        diffs.Add(string.Format(
                            CultureInfo.InvariantCulture,
                            "offset_x: Revit={0:F1} mm vs IR={1:F1} mm",
                            actual.OffsetXMm.Value,
                            expOffsetX.Value));
                    }
                }
            }
            else if (actualHasCustomProfile && !irHasCustomProfile)
            {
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

                // Shifted rectangular IR mullion that uses a baked custom profile family (|offset_x| >= width/2):
                // compare against the shifted-rectangle profile geometry so updates are detected and unchanged types stay idempotent.
                if (expOffsetX.HasValue && Math.Abs(expOffsetX.Value) > 0.05 &&
                    expWidth.HasValue && expDepth.HasValue &&
                    !CurtainMullionProfileHelper.TryComputeRectangularHalfWidthsMm(expWidth.Value, expOffsetX.Value, out _, out _))
                {
                    var expectedShifted = CurtainMullionProfileHelper.BuildShiftedRectangleProfile(
                        expWidth.Value, expDepth.Value, expOffsetX.Value);
                    bool hasActualGeom = (actual.ProfileCurves != null && actual.ProfileCurves.Count >= 2) ||
                                         (actual.ProfilePolygon != null && actual.ProfilePolygon.Count >= 3);
                    if (hasActualGeom && expectedShifted.IsValid &&
                        !CurtainMullionProfileHelper.ProfilesMatch(
                            actual.ProfileCurves,
                            actual.ProfilePolygon,
                            expectedShifted,
                            DimensionTolMm,
                            out string profileDiffReason))
                    {
                        diffs.Add($"profile: {profileDiffReason}");
                    }
                }
                else if (expOffsetX.HasValue && actual.OffsetXMm.HasValue &&
                    Math.Abs(actual.OffsetXMm.Value - expOffsetX.Value) > DimensionTolMm)
                {
                    diffs.Add(string.Format(
                        CultureInfo.InvariantCulture,
                        "offset_x: Revit={0:F1} mm vs IR={1:F1} mm",
                        actual.OffsetXMm.Value,
                        expOffsetX.Value));
                }
            }
            else
            {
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

                if (expOffsetX.HasValue)
                {
                    double actOffsetX = actual.OffsetXMm ?? 0.0;
                    if (Math.Abs(actOffsetX - expOffsetX.Value) > DimensionTolMm)
                    {
                        diffs.Add(string.Format(
                            CultureInfo.InvariantCulture,
                            "offset_x: Revit={0:F1} mm vs IR={1:F1} mm",
                            actOffsetX,
                            expOffsetX.Value));
                    }
                }

                if (irHasCustomProfile)
                {
                    diffs.Add("profile: Revit uses rectangular profile vs IR custom profile");
                }
            }

            double? expOffsetY = TryReadOptionalDouble(irMullionDef, "offset_y_mm", "offset_mm");
            double? actOffsetY = actual.OffsetYMm ?? actual.OffsetMm;
            if (expOffsetY.HasValue && actOffsetY.HasValue &&
                Math.Abs(actOffsetY.Value - expOffsetY.Value) > DimensionTolMm)
            {
                diffs.Add(string.Format(
                    CultureInfo.InvariantCulture,
                    "offset: Revit={0:F1} mm vs IR={1:F1} mm",
                    actOffsetY.Value,
                    expOffsetY.Value));
            }

            double? expAngle = TryReadOptionalDouble(irMullionDef, "angle_deg");
            if (expAngle.HasValue)
            {
                double actAngle = actual.AngleDeg ?? 0.0;
                if (Math.Abs(actAngle - expAngle.Value) > AngleTolDeg)
                {
                    diffs.Add(string.Format(
                        CultureInfo.InvariantCulture,
                        "angle: Revit={0:F1} deg vs IR={1:F1} deg",
                        actAngle,
                        expAngle.Value));
                }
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
}
