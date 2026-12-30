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
            var detailed = ResolveMullionSegmentOverrides(spec, colCount, rowCount, invalidEntries);
            var result = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), string>(detailed.Count);
            foreach (var kv in detailed)
                result[kv.Key] = kv.Value.TypeName;
            return result;
        }

        internal static Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), MullionSegmentOverride> ResolveMullionSegmentOverrides(
            Dictionary<string, object> spec,
            int colCount,
            int rowCount,
            List<string> invalidEntries = null)
        {
            var result = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), MullionSegmentOverride>();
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
                double? rotDeg = CurtainTypeDiffHelper.TryReadOptionalDouble(item, "rotation_deg");
                bool mirrored = item.TryGetValue("mirrored", out var mObj) && mObj is bool mb && mb;
                result[(horiz, lineIdx, segIdx)] = new MullionSegmentOverride
                {
                    TypeName = typeName,
                    RotationDeg = rotDeg,
                    Mirrored = mirrored
                };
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
            var expanded = presentMullions?.Select(m => (m.Horizontal, m.LineIndex, m.SegmentIndex, m.MullionTypeName, (double?)null, false));
            return BuildCanonicalPulledCurtainSpec(
                columnSizes,
                rowSizes,
                defaultPanelName,
                defaultPanelFullName,
                defaultContinuous,
                defaultMullionBySlot,
                skippedGridSegments,
                expanded,
                panels,
                nodeJoins,
                mullionParams,
                panelParams,
                panelParamsByType);
        }

        internal static Dictionary<string, object> BuildCanonicalPulledCurtainSpec(
            IReadOnlyList<double> columnSizes,
            IReadOnlyList<double> rowSizes,
            string defaultPanelName,
            string defaultPanelFullName,
            string defaultContinuous,
            IDictionary<string, string> defaultMullionBySlot,
            IEnumerable<(bool Horizontal, int LineIndex, int SegmentIndex)> skippedGridSegments,
            IEnumerable<(bool Horizontal, int LineIndex, int SegmentIndex, string MullionTypeName, double? RotationDeg, bool Mirrored)> presentMullions,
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

            // 2. Per-segment present mullions -> mullion_types (diffs from wall type or non-default orientation) and remove_mullions
            var presentMap = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), MullionSegmentOverride>();
            if (presentMullions != null)
            {
                foreach (var m in presentMullions)
                {
                    if (!string.IsNullOrWhiteSpace(m.MullionTypeName))
                    {
                        double? cleanRot = m.RotationDeg.HasValue
                            ? (double?)Math.Round(m.RotationDeg.Value, 2)
                            : null;
                        presentMap[(m.Horizontal, m.LineIndex, m.SegmentIndex)] = new MullionSegmentOverride
                        {
                            TypeName = m.MullionTypeName.Trim(),
                            RotationDeg = cleanRot,
                            Mirrored = m.Mirrored
                        };
                    }
                }
            }

            var mullionTypesOut = new List<(int Col, int Row, string Side, string Type, double? RotationDeg, bool Mirrored)>();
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
                    if (presentMap.TryGetValue((false, lineIdx, r), out var actual))
                    {
                        bool typeDiffers = defType == null || !CurtainTypeDiffHelper.TypeNamesMatch(defType, actual.TypeName);
                        if (typeDiffers || actual.RotationDeg.HasValue || actual.Mirrored)
                            mullionTypesOut.Add((c, row, side, actual.TypeName, actual.RotationDeg, actual.Mirrored));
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
                    if (presentMap.TryGetValue((true, lineIdx, c), out var actual))
                    {
                        bool typeDiffers = defType == null || !CurtainTypeDiffHelper.TypeNamesMatch(defType, actual.TypeName);
                        if (typeDiffers || actual.RotationDeg.HasValue || actual.Mirrored)
                            mullionTypesOut.Add((col, row, side, actual.TypeName, actual.RotationDeg, actual.Mirrored));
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
                    .Select(x =>
                    {
                        var item = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["column"] = x.Col,
                            ["row"] = x.Row,
                            ["side"] = x.Side,
                            ["type"] = x.Type
                        };
                        if (x.RotationDeg.HasValue)
                            item["rotation_deg"] = Math.Round(x.RotationDeg.Value, 2);
                        if (x.Mirrored)
                            item["mirrored"] = true;
                        return (object)item;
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
            double? effOffsetY = snap.OffsetYMm ?? snap.OffsetMm;
            if (effOffsetY.HasValue)
                obj["offset_mm"] = Math.Round(effOffsetY.Value, 2);
            bool hasOffsetX = snap.OffsetXMm.HasValue && Math.Abs(snap.OffsetXMm.Value) > 0.05;
            if (hasOffsetX)
                obj["offset_x_mm"] = Math.Round(snap.OffsetXMm.Value, 2);
            if (effOffsetY.HasValue && (Math.Abs(effOffsetY.Value) > 0.05 || hasOffsetX))
                obj["offset_y_mm"] = Math.Round(effOffsetY.Value, 2);
            if (snap.AngleDeg.HasValue && Math.Abs(snap.AngleDeg.Value) > 0.05)
                obj["angle_deg"] = Math.Round(snap.AngleDeg.Value, 2);
            if (snap.ProfileCurves != null && snap.ProfileCurves.Count > 0)
                obj["profile_curves"] = CurtainMullionProfileHelper.CurvesToIrList(snap.ProfileCurves);
            if (snap.ProfilePolygon != null && snap.ProfilePolygon.Count >= 3)
                obj["profile_polygon"] = CurtainMullionProfileHelper.PolygonToIrList(snap.ProfilePolygon);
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

    /// <summary>
    /// Pure-managed validator, curve/arc tessellator, template candidate finder, and orientation planner
    /// for custom curtain mullion profiles (ARC-240 / #119). Zero RevitAPI runtime dependency.
    /// </summary>
    internal static class CurtainMullionProfileHelper
    {
        private const double MinSegmentLenMm = 0.05;
        private const double ClosureTolMm = 1.0;
        private const double MinProfileAreaMm2 = 0.5;

        private static readonly string[] MullionProfileTemplateNames =
        {
            "Metric Profile-Mullion.rft",
            "Metric Profile - Mullion.rft",
            "Метрическая система, профиль - Импост.rft",
            "Метрическая система, профиль - импост.rft",
            "Metric Profile.rft",
            "Метрическая система, профиль.rft"
        };

        internal static bool HasIncomingCustomProfile(Dictionary<string, object> def)
        {
            if (def == null)
                return false;
            if (def.TryGetValue("profile_curves", out var cObj) && cObj is IList<object> cList && cList.Count > 0)
                return true;
            if (def.TryGetValue("profile_polygon", out var pObj) && pObj is IList<object> pList && pList.Count >= 3)
                return true;
            return false;
        }

        internal static bool TryComputeRectangularHalfWidthsMm(
            double widthMm,
            double offsetXMm,
            out double width1Mm,
            out double width2Mm)
        {
            width1Mm = widthMm * 0.5 + offsetXMm;
            width2Mm = widthMm * 0.5 - offsetXMm;
            return widthMm > 0.5 && width1Mm > 0.5 && width2Mm > 0.5;
        }

        internal static MullionProfileSpec BuildShiftedRectangleProfile(double widthMm, double depthMm, double offsetXMm)
        {
            double hw = widthMm * 0.5;
            double hd = depthMm * 0.5;
            var poly = new List<double[]>
            {
                new[] { offsetXMm - hw, -hd },
                new[] { offsetXMm + hw, -hd },
                new[] { offsetXMm + hw, hd },
                new[] { offsetXMm - hw, hd }
            };
            var curves = new List<MullionProfileCurve2d>(4);
            for (int i = 0; i < 4; i++)
            {
                curves.Add(new MullionProfileCurve2d
                {
                    Type = "line",
                    Start = poly[i],
                    End = poly[(i + 1) % 4]
                });
            }
            return FinalizeSpec(curves, poly);
        }

        internal static MullionProfileSpec ParseAndValidateMullionProfile(
            Dictionary<string, object> def,
            double shiftXMm = 0.0)
        {
            var empty = new MullionProfileSpec { IsValid = false };
            if (def == null)
            {
                empty.ValidationError = "Mullion definition is null.";
                return empty;
            }

            if (def.TryGetValue("profile_curves", out var rawCurvesObj) && rawCurvesObj is IList<object> rawCurves && rawCurves.Count > 0)
            {
                var curves = new List<MullionProfileCurve2d>();
                foreach (var item in rawCurves)
                {
                    if (!(item is Dictionary<string, object> seg))
                        return InvalidSpec("profile_curves contains a non-object item.");
                    string kind = (JsonCodec.GetString(seg, "type", "line") ?? "line").Trim().ToLowerInvariant();
                    if (!TryReadPoint2(seg, "start", out double[] s) || !TryReadPoint2(seg, "end", out double[] e))
                        return InvalidSpec($"profile_curves segment ({kind}) is missing valid 2D start/end coordinates.");

                    var sShifted = new[] { s[0] + shiftXMm, s[1] };
                    var eShifted = new[] { e[0] + shiftXMm, e[1] };
                    double chord = Dist2(sShifted, eShifted);
                    if (chord < MinSegmentLenMm)
                        continue;

                    if (kind == "arc")
                    {
                        if (!TryReadPoint2(seg, "mid", out double[] m))
                            return InvalidSpec("profile_curves arc segment is missing valid 2D mid coordinate.");
                        var mShifted = new[] { m[0] + shiftXMm, m[1] };
                        if (TryFitArc2d(sShifted, mShifted, eShifted, out _, out _, out _, out _))
                        {
                            curves.Add(new MullionProfileCurve2d
                            {
                                Type = "arc",
                                Start = sShifted,
                                Mid = mShifted,
                                End = eShifted
                            });
                        }
                        else
                        {
                            // Nearly collinear 3-point arc degrades cleanly to a line segment.
                            curves.Add(new MullionProfileCurve2d
                            {
                                Type = "line",
                                Start = sShifted,
                                End = eShifted
                            });
                        }
                    }
                    else if (kind == "line")
                    {
                        curves.Add(new MullionProfileCurve2d
                        {
                            Type = "line",
                            Start = sShifted,
                            End = eShifted
                        });
                    }
                    else
                    {
                        return InvalidSpec($"Unsupported profile_curves segment type '{kind}'.");
                    }
                }

                if (curves.Count < 2)
                    return InvalidSpec("profile_curves must contain at least 2 non-degenerate curve segments.");

                // Validate loop connectivity and closure.
                for (int i = 0; i < curves.Count; i++)
                {
                    var curr = curves[i];
                    var next = curves[(i + 1) % curves.Count];
                    double gap = Dist2(curr.End, next.Start);
                    if (gap > ClosureTolMm)
                    {
                        return InvalidSpec(string.Format(
                            CultureInfo.InvariantCulture,
                            "profile_curves loop is not closed between segment {0} and {1} (gap {2:F2} mm > {3:F1} mm).",
                            i, (i + 1) % curves.Count, gap, ClosureTolMm));
                    }
                    if (gap > 1e-6)
                    {
                        // Snap micro-gap for clean Revit closed CurveLoop creation.
                        next.Start = new[] { curr.End[0], curr.End[1] };
                    }
                }

                var poly = TessellateCurvesToPolygon(curves);
                return FinalizeSpec(curves, poly);
            }

            if (def.TryGetValue("profile_polygon", out var rawPolyObj) && rawPolyObj is IList<object> rawPoly && rawPoly.Count >= 3)
            {
                var pts = new List<double[]>();
                foreach (var item in rawPoly)
                {
                    if (!TryParsePoint2Obj(item, out double[] pt))
                        return InvalidSpec("profile_polygon contains an invalid 2D coordinate.");
                    var shifted = new[] { pt[0] + shiftXMm, pt[1] };
                    if (pts.Count == 0 || Dist2(pts[pts.Count - 1], shifted) >= MinSegmentLenMm)
                        pts.Add(shifted);
                }
                if (pts.Count >= 2 && Dist2(pts[0], pts[pts.Count - 1]) < MinSegmentLenMm)
                    pts.RemoveAt(pts.Count - 1);
                if (pts.Count < 3)
                    return InvalidSpec("profile_polygon must contain at least 3 distinct vertices.");

                var curves = new List<MullionProfileCurve2d>(pts.Count);
                for (int i = 0; i < pts.Count; i++)
                {
                    curves.Add(new MullionProfileCurve2d
                    {
                        Type = "line",
                        Start = pts[i],
                        End = pts[(i + 1) % pts.Count]
                    });
                }
                return FinalizeSpec(curves, pts);
            }

            empty.ValidationError = "No profile_curves or profile_polygon specified.";
            return empty;
        }

        internal static List<double[]> TessellateCurvesToPolygon(IReadOnlyList<MullionProfileCurve2d> curves)
        {
            var pts = new List<double[]>();
            void Push(double u, double v)
            {
                if (pts.Count > 0 && Math.Sqrt((pts[pts.Count - 1][0] - u) * (pts[pts.Count - 1][0] - u) + (pts[pts.Count - 1][1] - v) * (pts[pts.Count - 1][1] - v)) < 1e-3)
                    return;
                pts.Add(new[] { Math.Round(u, 3), Math.Round(v, 3) });
            }

            if (curves == null)
                return pts;

            foreach (var seg in curves)
            {
                if (seg?.Start == null || seg.End == null || seg.Start.Length < 2 || seg.End.Length < 2)
                    continue;
                Push(seg.Start[0], seg.Start[1]);
                if (string.Equals(seg.Type, "arc", StringComparison.OrdinalIgnoreCase) &&
                    seg.Mid != null && seg.Mid.Length >= 2 &&
                    TryFitArc2d(seg.Start, seg.Mid, seg.End, out double[] center, out double radius, out double startAng, out double sweep))
                {
                    int steps = Math.Max(4, Math.Min(64, (int)Math.Ceiling(Math.Abs(sweep) / (Math.PI / 16.0))));
                    for (int i = 1; i < steps; i++)
                    {
                        double a = startAng + sweep * ((double)i / steps);
                        Push(center[0] + radius * Math.Cos(a), center[1] + radius * Math.Sin(a));
                    }
                }
                Push(seg.End[0], seg.End[1]);
            }

            if (pts.Count >= 2 && Dist2(pts[0], pts[pts.Count - 1]) < 1e-2)
                pts.RemoveAt(pts.Count - 1);
            return pts;
        }

        internal static bool TryFitArc2d(
            double[] a,
            double[] b,
            double[] c,
            out double[] center,
            out double radius,
            out double startAng,
            out double sweep)
        {
            center = null;
            radius = 0.0;
            startAng = 0.0;
            sweep = 0.0;
            if (a == null || b == null || c == null || a.Length < 2 || b.Length < 2 || c.Length < 2)
                return false;

            double ax = a[0], ay = a[1];
            double bx = b[0], by = b[1];
            double cx = c[0], cy = c[1];
            double d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
            if (Math.Abs(d) < 1e-6)
                return false;

            double a2 = ax * ax + ay * ay;
            double b2 = bx * bx + by * by;
            double c2 = cx * cx + cy * cy;
            double ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
            double uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
            if (double.IsNaN(ux) || double.IsInfinity(ux) || double.IsNaN(uy) || double.IsInfinity(uy))
                return false;

            radius = Math.Sqrt((ax - ux) * (ax - ux) + (ay - uy) * (ay - uy));
            if (radius < 0.05 || radius > 1e7)
                return false;

            startAng = Math.Atan2(ay - uy, ax - ux);
            double midAng = Math.Atan2(by - uy, bx - ux);
            double endAng = Math.Atan2(cy - uy, cx - ux);

            double NormPos(double delta)
            {
                double r = delta % (2.0 * Math.PI);
                return r < 0.0 ? r + 2.0 * Math.PI : r;
            }

            double dMid = NormPos(midAng - startAng);
            double dEnd = NormPos(endAng - startAng);
            if (dEnd < 1e-6)
                return false;

            sweep = dMid < dEnd ? dEnd : dEnd - 2.0 * Math.PI;
            center = new[] { ux, uy };
            return Math.Abs(sweep) > 1e-4 && Math.Abs(sweep) < 2.0 * Math.PI - 1e-4;
        }

        internal static List<string> FindMullionProfileTemplateCandidates(
            string revitVersion,
            string appTemplatePath,
            string envOverride,
            string commonAppData)
        {
            var relPaths = new List<string>();
            foreach (var bn in MullionProfileTemplateNames)
            {
                relPaths.Add(bn);
                relPaths.Add(System.IO.Path.Combine("English", bn));
                relPaths.Add(System.IO.Path.Combine("Russian", bn));
            }

            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddCandidate(string candidatePath)
            {
                if (string.IsNullOrWhiteSpace(candidatePath))
                    return;
                string normalized = candidatePath.Trim();
                if (IsImperialPath(normalized))
                    return;
                if (seen.Add(normalized))
                    results.Add(normalized);
            }

            void ExpandRoot(string rootPath)
            {
                if (string.IsNullOrWhiteSpace(rootPath))
                    return;
                string trimmed = rootPath.Trim();
                if (trimmed.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    AddCandidate(trimmed);
                    return;
                }
                foreach (var rel in relPaths)
                    AddCandidate(System.IO.Path.Combine(trimmed, rel));
            }

            ExpandRoot(envOverride);
            ExpandRoot(appTemplatePath);
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                ExpandRoot(System.IO.Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates"));
            }

            return results;
        }

        internal static string BuildProfileFamilyName(string mullionTypeName)
        {
            string raw = string.IsNullOrWhiteSpace(mullionTypeName) ? "Custom" : mullionTypeName.Trim();
            var chars = new char[raw.Length];
            for (int i = 0; i < raw.Length; i++)
            {
                char ch = raw[i];
                bool forbidden = ch == '\\' || ch == ':' || ch == '{' || ch == '}' || ch == '[' || ch == ']' ||
                                 ch == '|' || ch == ';' || ch == '<' || ch == '>' || ch == '?' || ch == '`' ||
                                 ch == '~' || ch == '/' || ch == '*' || ch == '"';
                chars[i] = forbidden ? '_' : ch;
            }
            string clean = new string(chars).Trim();
            if (clean.Length > 48)
                clean = clean.Substring(0, 48).TrimEnd();
            return "bimmux_MullionProfile_" + clean;
        }

        /// <summary>
        /// Splits a full 2D circle into two closed semicircular 3-point arcs (CCW).
        /// </summary>
        internal static List<MullionProfileCurve2d> SplitFullCircleToTwoArcs(double centerU, double centerV, double radiusMm)
        {
            if (double.IsNaN(centerU) || double.IsInfinity(centerU) ||
                double.IsNaN(centerV) || double.IsInfinity(centerV) ||
                double.IsNaN(radiusMm) || double.IsInfinity(radiusMm) ||
                radiusMm < MinSegmentLenMm)
            {
                return new List<MullionProfileCurve2d>();
            }
            return new List<MullionProfileCurve2d>(2)
            {
                new MullionProfileCurve2d
                {
                    Type = "arc",
                    Start = new[] { Math.Round(centerU + radiusMm, 3), Math.Round(centerV, 3) },
                    Mid = new[] { Math.Round(centerU, 3), Math.Round(centerV + radiusMm, 3) },
                    End = new[] { Math.Round(centerU - radiusMm, 3), Math.Round(centerV, 3) }
                },
                new MullionProfileCurve2d
                {
                    Type = "arc",
                    Start = new[] { Math.Round(centerU - radiusMm, 3), Math.Round(centerV, 3) },
                    Mid = new[] { Math.Round(centerU, 3), Math.Round(centerV - radiusMm, 3) },
                    End = new[] { Math.Round(centerU + radiusMm, 3), Math.Round(centerV, 3) }
                }
            };
        }

        private static MullionProfileCurve2d CloneCurve(MullionProfileCurve2d c, bool reverse)
        {
            var s = reverse ? c.End : c.Start;
            var e = reverse ? c.Start : c.End;
            return new MullionProfileCurve2d
            {
                Type = c.Type,
                Start = new[] { s[0], s[1] },
                Mid = c.Mid != null ? new[] { c.Mid[0], c.Mid[1] } : null,
                End = new[] { e[0], e[1] }
            };
        }

        /// <summary>
        /// Chains unordered, arbitrarily directed 2D line/arc segments into a closed, head-to-tail,
        /// CCW-oriented curve loop starting deterministically at the lexicographically smallest vertex.
        /// Returns null when the segments cannot form a closed loop within <paramref name="tolMm"/>.
        /// </summary>
        internal static List<MullionProfileCurve2d> ChainAndOrientCurveLoop(
            IReadOnlyList<MullionProfileCurve2d> rawCurves,
            double tolMm = ClosureTolMm)
        {
            if (rawCurves == null || rawCurves.Count < 2)
                return null;

            var usable = new List<MullionProfileCurve2d>(rawCurves.Count);
            foreach (var c in rawCurves)
            {
                if (c?.Start == null || c.End == null || c.Start.Length < 2 || c.End.Length < 2)
                    continue;
                if (Dist2(c.Start, c.End) < MinSegmentLenMm)
                    continue;
                usable.Add(CloneCurve(c, reverse: false));
            }
            if (usable.Count < 2)
                return null;

            var used = new bool[usable.Count];
            var ordered = new List<MullionProfileCurve2d>(usable.Count) { usable[0] };
            used[0] = true;

            for (int step = 1; step < usable.Count; step++)
            {
                var curEnd = ordered[ordered.Count - 1].End;
                int bestIdx = -1;
                bool bestRev = false;
                double bestDist = double.MaxValue;
                for (int i = 0; i < usable.Count; i++)
                {
                    if (used[i]) continue;
                    double ds = Dist2(curEnd, usable[i].Start);
                    if (ds < bestDist)
                    {
                        bestDist = ds;
                        bestIdx = i;
                        bestRev = false;
                    }
                    double de = Dist2(curEnd, usable[i].End);
                    if (de < bestDist)
                    {
                        bestDist = de;
                        bestIdx = i;
                        bestRev = true;
                    }
                }
                if (bestIdx < 0 || bestDist > tolMm)
                    return null;

                used[bestIdx] = true;
                var next = CloneCurve(usable[bestIdx], bestRev);
                if (bestDist > 1e-6)
                    next.Start = new[] { curEnd[0], curEnd[1] };
                ordered.Add(next);
            }

            double closeGap = Dist2(ordered[ordered.Count - 1].End, ordered[0].Start);
            if (closeGap > tolMm)
                return null;
            if (closeGap > 1e-6)
                ordered[ordered.Count - 1].End = new[] { ordered[0].Start[0], ordered[0].Start[1] };

            // Ensure consistent CCW orientation (positive signed area).
            var poly = TessellateCurvesToPolygon(ordered);
            if (poly.Count < 3)
                return null;
            double area2 = 0.0;
            for (int i = 0; i < poly.Count; i++)
            {
                var a = poly[i];
                var b = poly[(i + 1) % poly.Count];
                area2 += a[0] * b[1] - b[0] * a[1];
            }
            if (Math.Abs(area2) * 0.5 < MinProfileAreaMm2)
                return null;
            if (area2 < 0.0)
            {
                var reversed = new List<MullionProfileCurve2d>(ordered.Count);
                for (int i = ordered.Count - 1; i >= 0; i--)
                    reversed.Add(CloneCurve(ordered[i], reverse: true));
                ordered = reversed;
            }

            // Canonical rotation: start at the curve whose Start has minimum (u, v).
            int startIdx = 0;
            for (int i = 1; i < ordered.Count; i++)
            {
                var a = ordered[i].Start;
                var b = ordered[startIdx].Start;
                if (a[0] < b[0] - 1e-4 || (Math.Abs(a[0] - b[0]) <= 1e-4 && a[1] < b[1] - 1e-4))
                    startIdx = i;
            }
            if (startIdx > 0)
            {
                var rotated = new List<MullionProfileCurve2d>(ordered.Count);
                for (int i = 0; i < ordered.Count; i++)
                    rotated.Add(ordered[(startIdx + i) % ordered.Count]);
                ordered = rotated;
            }

            return ordered;
        }

        /// <summary>
        /// Compares an existing custom Revit profile against an expected (already offset_x-shifted) IR profile.
        /// Invariant to cyclic start vertex and loop winding while catching shape, arc, and offset_x edits.
        /// </summary>
        internal static bool ProfilesMatch(
            IReadOnlyList<MullionProfileCurve2d> actualCurves,
            IReadOnlyList<double[]> actualPoly,
            MullionProfileSpec expected,
            double tolMm,
            out string diffReason)
        {
            diffReason = null;
            if (expected == null || !expected.IsValid)
                return true;

            var actPoly = (actualPoly != null && actualPoly.Count >= 3)
                ? actualPoly
                : TessellateCurvesToPolygon(actualCurves);
            if (actPoly == null || actPoly.Count < 3)
            {
                diffReason = "Revit profile has no valid closed geometry vs IR custom profile";
                return false;
            }

            double actMinU = double.MaxValue, actMaxU = double.MinValue;
            double actMinV = double.MaxValue, actMaxV = double.MinValue;
            double actArea2 = 0.0;
            for (int i = 0; i < actPoly.Count; i++)
            {
                var a = actPoly[i];
                var b = actPoly[(i + 1) % actPoly.Count];
                actArea2 += a[0] * b[1] - b[0] * a[1];
                if (a[0] < actMinU) actMinU = a[0];
                if (a[0] > actMaxU) actMaxU = a[0];
                if (a[1] < actMinV) actMinV = a[1];
                if (a[1] > actMaxV) actMaxV = a[1];
            }
            double actArea = Math.Abs(actArea2) * 0.5;

            if (Math.Abs(actMinU - expected.MinU) > tolMm ||
                Math.Abs(actMaxU - expected.MaxU) > tolMm ||
                Math.Abs(actMinV - expected.MinV) > tolMm ||
                Math.Abs(actMaxV - expected.MaxV) > tolMm)
            {
                diffReason = string.Format(
                    CultureInfo.InvariantCulture,
                    "profile bounds differ: Revit=[{0:F1}..{1:F1}, {2:F1}..{3:F1}] mm vs IR=[{4:F1}..{5:F1}, {6:F1}..{7:F1}] mm",
                    actMinU, actMaxU, actMinV, actMaxV, expected.MinU, expected.MaxU, expected.MinV, expected.MaxV);
                return false;
            }

            double areaTol = Math.Max(2.0, expected.AreaMm2 * 0.01);
            if (Math.Abs(actArea - expected.AreaMm2) > areaTol)
            {
                diffReason = string.Format(
                    CultureInfo.InvariantCulture,
                    "profile area differs: Revit={0:F1} mm^2 vs IR={1:F1} mm^2",
                    actArea, expected.AreaMm2);
                return false;
            }

            if (actualCurves != null && actualCurves.Count > 0 && expected.Curves != null && expected.Curves.Count > 0)
            {
                bool actHasArc = actualCurves.Any(c => string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase));
                bool expHasArc = expected.Curves.Any(c => string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase));
                if (actHasArc != expHasArc)
                {
                    diffReason = actHasArc
                        ? "Revit profile has arc segments vs IR straight polygon profile"
                        : "Revit profile has only straight segments vs IR arc profile";
                    return false;
                }
            }

            double maxDist = Math.Max(
                MaxVertexToPolygonEdgeDist(actPoly, expected.Polygon),
                MaxVertexToPolygonEdgeDist(expected.Polygon, actPoly));
            if (maxDist > tolMm)
            {
                diffReason = string.Format(
                    CultureInfo.InvariantCulture,
                    "profile contour deviates by {0:F1} mm (tolerance {1:F1} mm)",
                    maxDist, tolMm);
                return false;
            }

            return true;
        }

        private static double MaxVertexToPolygonEdgeDist(IReadOnlyList<double[]> pts, IReadOnlyList<double[]> poly)
        {
            double worst = 0.0;
            for (int i = 0; i < pts.Count; i++)
            {
                var p = pts[i];
                double best = double.MaxValue;
                for (int j = 0; j < poly.Count; j++)
                {
                    double d = PointToSegmentDist2(p, poly[j], poly[(j + 1) % poly.Count]);
                    if (d < best) best = d;
                }
                if (best > worst) worst = best;
            }
            return worst;
        }

        private static double PointToSegmentDist2(double[] p, double[] a, double[] b)
        {
            double abx = b[0] - a[0];
            double aby = b[1] - a[1];
            double lenSq = abx * abx + aby * aby;
            if (lenSq < 1e-12)
                return Dist2(p, a);
            double t = ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / lenSq;
            if (t < 0.0) t = 0.0;
            else if (t > 1.0) t = 1.0;
            double px = a[0] + t * abx;
            double py = a[1] + t * aby;
            double dx = p[0] - px;
            double dy = p[1] - py;
            return Math.Sqrt(dx * dx + dy * dy);
        }

        internal static MullionOrientationPlan PlanMullionOrientation(
            double? desiredRotationDeg,
            bool desiredMirrored,
            bool canFlipWorkPlane,
            bool canFlipFacing,
            bool canFlipHand,
            bool isWorkPlaneFlipped,
            bool isFacingFlipped,
            bool isHandFlipped,
            bool hasWritableAngleParam,
            double? currentAngleDeg,
            double typeAngleDeg = 0.0)
        {
            var plan = new MullionOrientationPlan();
            var issues = new List<string>();

            bool currentlyMirrored = isWorkPlaneFlipped || isFacingFlipped || isHandFlipped;
            if (desiredMirrored != currentlyMirrored)
            {
                if (!desiredMirrored)
                {
                    // Reset whichever axis is currently flipped so un-mirroring restores default orientation.
                    if (isWorkPlaneFlipped && canFlipWorkPlane)
                        plan.FlipWorkPlane = true;
                    else if (isFacingFlipped && canFlipFacing)
                        plan.FlipFacing = true;
                    else if (isHandFlipped && canFlipHand)
                        plan.FlipHand = true;
                    else
                    {
                        plan.UnsupportedFlip = true;
                        issues.Add("Revit Mullion family does not expose a flip control to reset its mirrored state.");
                    }
                }
                else
                {
                    if (canFlipWorkPlane)
                        plan.FlipWorkPlane = true;
                    else if (canFlipFacing)
                        plan.FlipFacing = true;
                    else if (canFlipHand)
                        plan.FlipHand = true;
                    else
                    {
                        plan.UnsupportedFlip = true;
                        issues.Add("Revit Mullion family does not expose work-plane, facing, or hand flip controls.");
                    }
                }
            }

            // Canonical contract: rotation_deg is the absolute per-segment profile angle in degrees
            // (overriding typeAngleDeg when specified; null resets back to typeAngleDeg).
            double targetAngleDeg = (desiredRotationDeg.HasValue && !double.IsNaN(desiredRotationDeg.Value) && !double.IsInfinity(desiredRotationDeg.Value))
                ? desiredRotationDeg.Value
                : typeAngleDeg;
            double normTarget = NormalizeAngleDeg(targetAngleDeg);
            double cur = NormalizeAngleDeg(currentAngleDeg ?? typeAngleDeg);
            if (Math.Abs(NormalizeAngleDeg(normTarget - cur)) > 0.05)
            {
                if (hasWritableAngleParam)
                {
                    plan.SetAngleDeg = normTarget;
                }
                else if (desiredRotationDeg.HasValue)
                {
                    plan.UnsupportedRotation = true;
                    issues.Add(string.Format(
                        CultureInfo.InvariantCulture,
                        "Per-segment rotation ({0:F1} deg) is not writable on this Revit Mullion instance (Angle is type-driven on standard mullions).",
                        normTarget));
                }
            }

            if (issues.Count > 0)
                plan.Diagnostic = string.Join(" ", issues);

            return plan;
        }

        internal static List<object> CurvesToIrList(IReadOnlyList<MullionProfileCurve2d> curves)
        {
            var list = new List<object>();
            if (curves == null)
                return list;
            foreach (var c in curves)
            {
                if (c?.Start == null || c.End == null || c.Start.Length < 2 || c.End.Length < 2)
                    continue;
                var obj = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase) ? "arc" : "line",
                    ["start"] = new List<object> { Math.Round(c.Start[0], 3), Math.Round(c.Start[1], 3) }
                };
                if (string.Equals(c.Type, "arc", StringComparison.OrdinalIgnoreCase) && c.Mid != null && c.Mid.Length >= 2)
                    obj["mid"] = new List<object> { Math.Round(c.Mid[0], 3), Math.Round(c.Mid[1], 3) };
                obj["end"] = new List<object> { Math.Round(c.End[0], 3), Math.Round(c.End[1], 3) };
                list.Add(obj);
            }
            return list;
        }

        internal static List<object> PolygonToIrList(IReadOnlyList<double[]> polygon)
        {
            var list = new List<object>();
            if (polygon == null)
                return list;
            foreach (var p in polygon)
            {
                if (p == null || p.Length < 2)
                    continue;
                list.Add(new List<object> { Math.Round(p[0], 3), Math.Round(p[1], 3) });
            }
            return list;
        }

        private static MullionProfileSpec FinalizeSpec(List<MullionProfileCurve2d> curves, List<double[]> poly)
        {
            if (poly == null || poly.Count < 3)
                return InvalidSpec("Mullion profile tessellation produced fewer than 3 points.");

            double area2 = 0.0;
            double minU = double.MaxValue, maxU = double.MinValue;
            double minV = double.MaxValue, maxV = double.MinValue;
            for (int i = 0; i < poly.Count; i++)
            {
                var a = poly[i];
                var b = poly[(i + 1) % poly.Count];
                area2 += a[0] * b[1] - b[0] * a[1];
                if (a[0] < minU) minU = a[0];
                if (a[0] > maxU) maxU = a[0];
                if (a[1] < minV) minV = a[1];
                if (a[1] > maxV) maxV = a[1];
            }
            double area = Math.Abs(area2) * 0.5;
            if (area < MinProfileAreaMm2)
                return InvalidSpec(string.Format(CultureInfo.InvariantCulture, "Mullion profile enclosed area ({0:F3} mm^2) is too small.", area));

            return new MullionProfileSpec
            {
                Curves = curves,
                Polygon = poly,
                MinU = minU,
                MaxU = maxU,
                MinV = minV,
                MaxV = maxV,
                AreaMm2 = area,
                IsValid = true
            };
        }

        private static MullionProfileSpec InvalidSpec(string error) =>
            new MullionProfileSpec { IsValid = false, ValidationError = error };

        private static bool TryReadPoint2(Dictionary<string, object> obj, string key, out double[] pt)
        {
            pt = null;
            return obj != null && obj.TryGetValue(key, out var raw) && TryParsePoint2Obj(raw, out pt);
        }

        private static bool TryParsePoint2Obj(object raw, out double[] pt)
        {
            pt = null;
            if (!(raw is IList<object> arr) || arr.Count < 2)
                return false;
            try
            {
                double u = Convert.ToDouble(arr[0], CultureInfo.InvariantCulture);
                double v = Convert.ToDouble(arr[1], CultureInfo.InvariantCulture);
                if (double.IsNaN(u) || double.IsInfinity(u) || double.IsNaN(v) || double.IsInfinity(v))
                    return false;
                pt = new[] { u, v };
                return true;
            }
            catch
            {
                return false;
            }
        }

        private static double Dist2(double[] a, double[] b)
        {
            double dx = a[0] - b[0];
            double dy = a[1] - b[1];
            return Math.Sqrt(dx * dx + dy * dy);
        }

        private static double NormalizeAngleDeg(double deg)
        {
            double a = deg % 360.0;
            if (a >= 180.0) a -= 360.0;
            if (a < -180.0) a += 360.0;
            return a;
        }

        private static bool IsImperialPath(string path)
        {
            if (string.IsNullOrWhiteSpace(path))
                return false;
            var segs = path.Split(new[] { '\\', '/' }, StringSplitOptions.RemoveEmptyEntries);
            foreach (var seg in segs)
            {
                if (seg.Equals("English-Imperial", StringComparison.OrdinalIgnoreCase) ||
                    seg.Equals("English_I", StringComparison.OrdinalIgnoreCase) ||
                    seg.IndexOf("Imperial", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    return true;
                }
            }
            return false;
        }
    }
}
