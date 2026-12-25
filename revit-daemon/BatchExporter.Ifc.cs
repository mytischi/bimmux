using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed IFC export configuration loader, option merger, property-set validator,
    /// and streaming IFC STEP post-export verifier.
    /// Zero Revit API references so headless xUnit tests can invoke every method without RevitAPI.dll.
    /// </summary>
    internal sealed class ResolvedIfcExportPlan
    {
        public string ConfigurationPath { get; set; }
        public string PropertySetsPath { get; set; }
        public string PropertySetsSource { get; set; }
        public List<string> PropertySetNames { get; } = new List<string>();

        public string VersionToken { get; set; } = "IFC4RV";
        public int? VersionEnumInt { get; set; }
        public bool VersionFromPreset { get; set; }

        public int SpaceBoundaryLevel { get; set; } = 1;
        public bool SplitWallsAndColumns { get; set; }
        public bool ExportBaseQuantities { get; set; }
        public bool VisibleElementsOfCurrentView { get; set; }
        public bool UseActiveViewGeometry { get; set; }

        public long? ActivePhaseId { get; set; }
        public long? ActiveViewId { get; set; }
        public string SelectedSite { get; set; }
        public string PropertyMapping { get; set; }
        public bool? IncludeSteelElements { get; set; }

        public Dictionary<string, string> Options { get; } = new Dictionary<string, string>(StringComparer.Ordinal);
        public List<string> UnknownConfigKeys { get; } = new List<string>();
        public int ExplicitOptionsCount { get; set; }

        public string VersionDisplayName
        {
            get
            {
                if (!VersionFromPreset && VersionEnumInt.HasValue)
                {
                    if (IfcExportConfig.TryMapIfcVersionIntToName(VersionEnumInt.Value, out string name))
                        return name;
                    return VersionEnumInt.Value.ToString(CultureInfo.InvariantCulture);
                }
                return string.IsNullOrWhiteSpace(VersionToken) ? "IFC4RV" : VersionToken;
            }
        }
    }

    internal static class IfcExportConfig
    {
        private static readonly HashSet<string> KnownConfigKeys = new HashSet<string>(StringComparer.Ordinal)
        {
            "Name",
            "IFCVersion",
            "ExchangeRequirement",
            "FacilityType",
            "FacilityPredefinedType",
            "CategoryMapping",
            "PropertyMapping",
            "IFCFileType",
            "ActivePhaseId",
            "ActiveViewId",
            "SpaceBoundaries",
            "SplitWallsAndColumns",
            "IncludeSteelElements",
            "ProjectAddress",
            "Export2DElements",
            "ExportLinkedFiles",
            "VisibleElementsOfCurrentView",
            "ExportRoomsInView",
            "ExportInternalRevitPropertySets",
            "ExportIFCCommonPropertySets",
            "ExportBaseQuantities",
            "ExportCeilingGrids",
            "ExportMaterialPsets",
            "ExportSchedulesAsPsets",
            "ExportSpecificSchedules",
            "ExportUserDefinedPsets",
            "ExportUserDefinedPsetsFileName",
            "UseTypePropertiesInInstacePSets",
            "ExportUserDefinedParameterMapping",
            "ExportUserDefinedParameterMappingFileName",
            "ClassificationSettings",
            "TessellationLevelOfDetail",
            "UseCoarseTessellation",
            "ExportPartsAsBuildingElements",
            "ExportSolidModelRep",
            "UseActiveViewGeometry",
            "UseFamilyAndTypeNameForReference",
            "Use2DRoomBoundaryForVolume",
            "IncludeSiteElevation",
            "StoreIFCGUID",
            "AllowGUIDParameterOverride",
            "ExportBoundingBox",
            "UseOnlyTriangulation",
            "UseTypeNameOnlyForIfcType",
            "ExportHostAsSingleEntity",
            "OwnerHistoryLastModified",
            "ExportBarsInUniformSetsAsSeparateIFCEntities",
            "UseVisibleRevitNameAsEntityName",
            "ExportAdvancedSweptSolids",
            "SelectedSite",
            "SitePlacement",
            "GeoRefCRSName",
            "GeoRefCRSDesc",
            "GeoRefEPSGCode",
            "GeoRefGeodeticDatum",
            "GeoRefMapUnit",
            "ExcludeFilter",
            "COBieCompanyInfo",
            "COBieProjectInfo",
            "IsBuiltIn",
            "IsInSession"
        };

        private static readonly Dictionary<int, string> IfcVersionIntNames = new Dictionary<int, string>
        {
            [0] = "Default",
            [8] = "IFCBCA",
            [9] = "IFC2x2",
            [10] = "IFC2x3",
            [17] = "IFCCOBIE",
            [21] = "IFC2x3CV2",
            [23] = "IFC4",
            [24] = "IFC2x3FM",
            [25] = "IFC4RV",
            [26] = "IFC4DTV",
            [27] = "IFC2x3BFM",
            [29] = "IFC4x3",
            [30] = "IFCSG",
            [31] = "IFC4x3RV",
            [32] = "IFC4x3DTV"
        };

        private static readonly Dictionary<int, string> IfcFileFormatNames = new Dictionary<int, string>
        {
            [0] = "Ifc",
            [1] = "IfcXML",
            [2] = "IfcZIP",
            [3] = "IfcXMLZIP"
        };

        private static readonly Dictionary<int, string> LinkedFileExportNames = new Dictionary<int, string>
        {
            [0] = "DontExport",
            [1] = "ExportAsSeparate",
            [2] = "ExportSameProject",
            [3] = "ExportSameSite"
        };

        private static readonly Dictionary<int, string> ExchangeRequirementNames = new Dictionary<int, string>
        {
            [0] = "Architecture",
            [1] = "BuildingService",
            [2] = "Structural",
            [3] = "NotDefined"
        };

        private static readonly Dictionary<int, string> FacilityTypeNames = new Dictionary<int, string>
        {
            [0] = "NotDefined",
            [1] = "Building",
            [2] = "Bridge",
            [3] = "Railway",
            [4] = "Road",
            [5] = "MarineFacility"
        };

        private static readonly Dictionary<int, string> SitePlacementNames = new Dictionary<int, string>
        {
            [0] = "Shared",
            [1] = "Site",
            [2] = "Project",
            [3] = "Internal",
            [4] = "ProjectInTN",
            [5] = "InternalInTN"
        };

        internal static bool TryMapIfcVersionIntToName(int code, out string name)
        {
            return IfcVersionIntNames.TryGetValue(code, out name);
        }

        internal static bool CanIncludeSteelElements(string versionName)
        {
            if (string.IsNullOrWhiteSpace(versionName))
                return false;
            switch (versionName.Trim().ToUpperInvariant())
            {
                case "IFC2X3":
                case "IFCCOBIE":
                case "IFC2X3FM":
                case "IFC2X3BFM":
                case "IFC2X3CV2":
                    return true;
                default:
                    return false;
            }
        }

        /// <summary>
        /// Parses either a plain Revit IFC export configuration JSON object or a wrapped configuration
        /// whose <c>ExportConfigs[ActiveExportConfigIndex].IfcConfig.RevitSettingsJson</c> stores
        /// the Revit settings as an embedded JSON string.
        /// </summary>
        internal static Dictionary<string, object> ParseRevitIfcConfigJson(string jsonText, string sourcePath)
        {
            if (string.IsNullOrWhiteSpace(jsonText))
            {
                throw new BimmuxException(
                    "IFC_CONFIG_INVALID",
                    $"IFC configuration file '{sourcePath}' is empty.",
                    hint: "Export an IFC setup as JSON from Revit's IFC Export > Modify Setup dialog.");
            }

            Dictionary<string, object> root;
            try
            {
                root = JsonCodec.DeserializeObject(jsonText);
            }
            catch (Exception ex)
            {
                throw new BimmuxException(
                    "IFC_CONFIG_INVALID",
                    $"Invalid JSON in IFC configuration file '{sourcePath}': {ex.Message}",
                    hint: "Export an IFC setup as JSON from Revit's IFC Export > Modify Setup dialog.");
            }

            if (root.TryGetValue("ExportConfigs", out var configsObj) && configsObj is IList<object> configsList)
            {
                if (configsList.Count == 0)
                {
                    throw new BimmuxException(
                        "IFC_CONFIG_INVALID",
                        $"Wrapped IFC configuration '{sourcePath}' has an empty ExportConfigs array.",
                        hint: "Use a valid Revit IFC export configuration JSON file.");
                }

                int idx = JsonCodec.GetInt(root, "ActiveExportConfigIndex", 0);
                if (idx < 0 || idx >= configsList.Count)
                {
                    throw new BimmuxException(
                        "IFC_CONFIG_INVALID",
                        $"Wrapped IFC configuration '{sourcePath}' has out-of-range ActiveExportConfigIndex {idx} (count={configsList.Count}).",
                        hint: "Fix ActiveExportConfigIndex or export a plain Revit IFC configuration JSON file.");
                }

                var selected = configsList[idx] as Dictionary<string, object>;
                var ifcConfig = JsonCodec.FindObject(selected, "IfcConfig");
                string embedded = JsonCodec.GetString(ifcConfig, "RevitSettingsJson", null);
                if (string.IsNullOrWhiteSpace(embedded))
                {
                    throw new BimmuxException(
                        "IFC_CONFIG_INVALID",
                        $"Wrapped IFC configuration '{sourcePath}' is missing ExportConfigs[{idx}].IfcConfig.RevitSettingsJson.",
                        hint: "Export a plain Revit IFC configuration JSON file from Revit's IFC Export dialog.");
                }

                try
                {
                    return JsonCodec.DeserializeObject(embedded);
                }
                catch (Exception ex)
                {
                    throw new BimmuxException(
                        "IFC_CONFIG_INVALID",
                        $"Invalid embedded RevitSettingsJson in '{sourcePath}': {ex.Message}",
                        hint: "Verify the JSON inside ExportConfigs[].IfcConfig.RevitSettingsJson or export a plain Revit setup JSON.");
                }
            }

            return root;
        }

        /// <summary>
        /// Reads a Revit user-defined property sets file and returns all unique property set names
        /// declared by <c>PropertySet:</c> lines. Fails if the file is missing, unreadable, or has no sets.
        /// </summary>
        internal static List<string> ParseUserDefinedPropertySetNames(string filePath, string contextHint = null)
        {
            if (string.IsNullOrWhiteSpace(filePath) || !File.Exists(filePath))
            {
                throw new BimmuxException(
                    "IFC_PSETS_NOT_FOUND",
                    $"IFC user-defined property sets file not found: '{filePath}'.",
                    hint: contextHint ?? "Check formats.ifc.property_sets; relative paths are resolved from the preset file folder.");
            }

            try
            {
                using (var fs = new FileStream(filePath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                using (var reader = new StreamReader(fs, Encoding.UTF8, detectEncodingFromByteOrderMarks: true))
                {
                    return ParseUserDefinedPropertySetNamesFromLines(ReadLines(reader), filePath);
                }
            }
            catch (BimmuxException)
            {
                throw;
            }
            catch (Exception ex)
            {
                throw new BimmuxException(
                    "IFC_PSETS_UNREADABLE",
                    $"Failed reading IFC property sets file '{filePath}': {ex.Message}",
                    hint: "Ensure the file exists and is readable UTF-8 text.");
            }
        }

        internal static List<string> ParseUserDefinedPropertySetNamesFromLines(IEnumerable<string> lines, string sourceLabel)
        {
            var names = new List<string>();
            var seen = new HashSet<string>(StringComparer.Ordinal);

            foreach (string rawLine in lines)
            {
                if (rawLine == null) continue;
                string line = rawLine.TrimStart('\uFEFF');
                string trimmed = line.Trim();
                if (trimmed.Length == 0 || trimmed.StartsWith("#", StringComparison.Ordinal))
                    continue;

                if (!trimmed.StartsWith("PropertySet:", StringComparison.OrdinalIgnoreCase))
                    continue;

                string setName = null;
                string[] tabParts = line.Split(new[] { '\t' }, StringSplitOptions.RemoveEmptyEntries);
                if (tabParts.Length >= 2 && tabParts[0].Trim().Equals("PropertySet:", StringComparison.OrdinalIgnoreCase))
                {
                    setName = tabParts[1].Trim();
                }
                else
                {
                    string rest = trimmed.Substring("PropertySet:".Length).Trim();
                    string[] wsParts = rest.Split(new[] { ' ', '\t' }, StringSplitOptions.RemoveEmptyEntries);
                    if (wsParts.Length >= 1)
                        setName = wsParts[0].Trim();
                }

                if (!string.IsNullOrWhiteSpace(setName) && seen.Add(setName))
                    names.Add(setName);
            }

            if (names.Count == 0)
            {
                throw new BimmuxException(
                    "IFC_PSETS_INVALID",
                    $"IFC property sets file '{sourceLabel}' does not contain any 'PropertySet:' definition.",
                    hint: "A Revit user-defined property sets file needs at least one 'PropertySet:<TAB><Name><TAB>I|T<TAB><IfcClass>' line.");
            }

            return names;
        }

        private static IEnumerable<string> ReadLines(StreamReader reader)
        {
            string line;
            while ((line = reader.ReadLine()) != null)
                yield return line;
        }

        internal static string ResolvePath(string rawPath, string baseDir)
        {
            string trimmed = (rawPath ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(trimmed))
                return string.Empty;
            if (Path.IsPathRooted(trimmed))
                return Path.GetFullPath(trimmed);
            string root = !string.IsNullOrWhiteSpace(baseDir) ? baseDir : Directory.GetCurrentDirectory();
            return Path.GetFullPath(Path.Combine(root, trimmed));
        }

        /// <summary>
        /// Loads and merges <c>formats.ifc</c> settings (<c>configuration</c> &lt; <c>property_sets</c> &lt; <c>options</c>;
        /// <c>version</c> wins over <c>configuration</c>), validates all referenced files, and collects any unknown keys.
        /// </summary>
        internal static ResolvedIfcExportPlan ResolveIfcExportPlan(
            Dictionary<string, object> ifcCfg,
            string baseDir = null,
            CultureInfo optionCulture = null)
        {
            var plan = new ResolvedIfcExportPlan();
            var culture = optionCulture ?? CultureInfo.CurrentCulture;
            if (ifcCfg == null)
                return plan;

            string rawConfigPath = ReadOptionalStringField(ifcCfg, "configuration", "formats.ifc.configuration");
            string rawPsetsPath = ReadOptionalStringField(ifcCfg, "property_sets", "formats.ifc.property_sets");
            string rawVersion = ReadOptionalStringField(ifcCfg, "version", "formats.ifc.version", allowEmpty: true);

            Dictionary<string, object> explicitOptions = null;
            if (ifcCfg.TryGetValue("options", out var optsRaw) && optsRaw != null)
            {
                explicitOptions = optsRaw as Dictionary<string, object>;
                if (explicitOptions == null)
                {
                    throw new BimmuxException(
                        "INVALID_EXPORT_CONFIG",
                        "Invalid 'formats.ifc.options': expected a JSON/YAML object mapping option names to string, number, or boolean values.",
                        hint: "Set formats.ifc.options to a key-value map such as { ExportBaseQuantities: true }.");
                }
            }

            string psetsSource = null;

            // 1. Apply Revit IFC configuration JSON when specified
            if (!string.IsNullOrWhiteSpace(rawConfigPath))
            {
                string cfgPath = ResolvePath(rawConfigPath, baseDir);
                if (!File.Exists(cfgPath))
                {
                    throw new BimmuxException(
                        "IFC_CONFIG_NOT_FOUND",
                        $"IFC configuration file not found: '{cfgPath}' (from '{rawConfigPath}').",
                        hint: "Check formats.ifc.configuration in the export preset; relative paths are resolved from the preset file folder.");
                }

                string cfgText;
                try
                {
                    cfgText = File.ReadAllText(cfgPath, Encoding.UTF8);
                }
                catch (Exception ex)
                {
                    throw new BimmuxException(
                        "IFC_CONFIG_UNREADABLE",
                        $"Failed reading IFC configuration file '{cfgPath}': {ex.Message}",
                        hint: "Ensure formats.ifc.configuration points to a readable UTF-8 JSON file.");
                }

                plan.ConfigurationPath = cfgPath;
                // Revit's IFCExportConfiguration defaults SpaceBoundaries to 0 when a configuration file is loaded.
                plan.SpaceBoundaryLevel = 0;

                var cfgMap = ParseRevitIfcConfigJson(cfgText, cfgPath);
                string cfgDir = Path.GetDirectoryName(cfgPath);
                ApplyRevitConfigurationMap(plan, cfgMap, cfgDir, culture, ref psetsSource);
            }

            // 2. Apply formats.ifc.property_sets (wins over configuration)
            List<string> preValidatedPsetNames = null;
            string preValidatedPsetsPath = null;
            if (!string.IsNullOrWhiteSpace(rawPsetsPath))
            {
                string psetsPath = ResolvePath(rawPsetsPath, baseDir);
                preValidatedPsetNames = ParseUserDefinedPropertySetNames(
                    psetsPath,
                    "Check formats.ifc.property_sets in the export preset; relative paths are resolved from the preset file folder.");
                preValidatedPsetsPath = psetsPath;

                plan.Options["ExportUserDefinedPsets"] = "True";
                plan.Options["ExportUserDefinedPsetsFileName"] = psetsPath;
                // Clear document-bound PropertyMapping so Revit 2026 does not bypass ExportUserDefinedPsets.
                plan.PropertyMapping = null;
                psetsSource = "property_sets";
            }

            // 3. Apply formats.ifc.options (wins over both configuration and property_sets)
            bool optionsSetIncludeSteel = false;
            bool optionsSetPropertyMapping = false;
            if (explicitOptions != null && explicitOptions.Count > 0)
            {
                plan.ExplicitOptionsCount = explicitOptions.Count;
                foreach (var kv in explicitOptions)
                {
                    if (string.IsNullOrWhiteSpace(kv.Key))
                        continue;

                    string formatted = FormatExplicitOptionValue(kv.Key, kv.Value, culture);

                    if (string.Equals(kv.Key, "ExportUserDefinedPsetsFileName", StringComparison.Ordinal))
                    {
                        if (!string.IsNullOrWhiteSpace(formatted))
                        {
                            formatted = ResolvePath(formatted, baseDir);
                            psetsSource = "options";
                        }
                        plan.Options[kv.Key] = formatted;
                        plan.PropertyMapping = null;
                    }
                    else if (string.Equals(kv.Key, "ExportUserDefinedPsets", StringComparison.Ordinal))
                    {
                        plan.Options[kv.Key] = formatted;
                        if (bool.TryParse(formatted, out bool enableUdp) && enableUdp)
                            plan.PropertyMapping = null;
                    }
                    else if (string.Equals(kv.Key, "ActivePhaseId", StringComparison.Ordinal))
                    {
                        if (TryParseLong(kv.Value, out long phaseId))
                            plan.ActivePhaseId = phaseId;
                        plan.Options.Remove("ActivePhaseId");
                    }
                    else if (string.Equals(kv.Key, "ActiveViewId", StringComparison.Ordinal))
                    {
                        if (TryParseLong(kv.Value, out long viewId))
                            plan.ActiveViewId = viewId;
                        plan.Options.Remove("ActiveViewId");
                    }
                    else if (string.Equals(kv.Key, "SelectedSite", StringComparison.Ordinal))
                    {
                        plan.SelectedSite = formatted;
                        plan.Options.Remove("SelectedSite");
                    }
                    else
                    {
                        plan.Options[kv.Key] = formatted;
                        if (string.Equals(kv.Key, "ExportBaseQuantities", StringComparison.Ordinal) && bool.TryParse(formatted, out bool ebq))
                            plan.ExportBaseQuantities = ebq;
                        else if (string.Equals(kv.Key, "SpaceBoundaries", StringComparison.Ordinal) && int.TryParse(formatted, NumberStyles.Integer, CultureInfo.InvariantCulture, out int sb))
                            plan.SpaceBoundaryLevel = ClampSpaceBoundaries(sb);
                        else if (string.Equals(kv.Key, "SplitWallsAndColumns", StringComparison.Ordinal) && bool.TryParse(formatted, out bool swc))
                            plan.SplitWallsAndColumns = swc;
                        else if (string.Equals(kv.Key, "VisibleElementsOfCurrentView", StringComparison.Ordinal) && bool.TryParse(formatted, out bool vis))
                            plan.VisibleElementsOfCurrentView = vis;
                        else if (string.Equals(kv.Key, "UseActiveViewGeometry", StringComparison.Ordinal) && bool.TryParse(formatted, out bool uavg))
                            plan.UseActiveViewGeometry = uavg;
                        else if (string.Equals(kv.Key, "IncludeSteelElements", StringComparison.Ordinal))
                            optionsSetIncludeSteel = true;
                        else if (string.Equals(kv.Key, "PropertyMapping", StringComparison.Ordinal))
                        {
                            plan.PropertyMapping = formatted;
                            optionsSetPropertyMapping = true;
                        }
                    }
                }
            }

            // 4. Version precedence: explicit preset/CLI version wins over configuration, else default IFC4RV
            if (!string.IsNullOrWhiteSpace(rawVersion))
            {
                plan.VersionFromPreset = true;
                plan.VersionToken = rawVersion.Trim();
                plan.VersionEnumInt = null;
            }
            else if (string.IsNullOrEmpty(plan.ConfigurationPath) || (string.IsNullOrWhiteSpace(plan.VersionToken) && !plan.VersionEnumInt.HasValue))
            {
                plan.VersionFromPreset = true;
                plan.VersionToken = "IFC4RV";
                plan.VersionEnumInt = null;
            }

            // 5. Finalize IncludeSteelElements (Revit IFCExportConfiguration.UpdateOptions only enables it on IFC2x3)
            if (plan.IncludeSteelElements.HasValue && !optionsSetIncludeSteel)
            {
                bool allowed = CanIncludeSteelElements(plan.VersionDisplayName);
                plan.Options["IncludeSteelElements"] = allowed
                    ? (plan.IncludeSteelElements.Value ? "True" : "False")
                    : "false";
            }

            // 6. Finalize PropertyMapping if still active
            if (!string.IsNullOrWhiteSpace(plan.PropertyMapping) && !optionsSetPropertyMapping)
                plan.Options["PropertyMapping"] = plan.PropertyMapping;

            // 7. Validate effective ExportUserDefinedPsetsFileName (Revit silently ignores missing paths)
            bool effectiveUsePsets = plan.Options.TryGetValue("ExportUserDefinedPsets", out var udpRaw)
                && bool.TryParse(udpRaw, out bool udpEnabled)
                && udpEnabled;

            if (effectiveUsePsets)
            {
                plan.Options.TryGetValue("ExportUserDefinedPsetsFileName", out var effPsetsPath);
                if (string.IsNullOrWhiteSpace(effPsetsPath))
                {
                    throw new BimmuxException(
                        "IFC_PSETS_NOT_FOUND",
                        string.IsNullOrEmpty(plan.ConfigurationPath)
                            ? "ExportUserDefinedPsets is enabled, but ExportUserDefinedPsetsFileName is empty."
                            : $"ExportUserDefinedPsets is enabled in '{plan.ConfigurationPath}', but ExportUserDefinedPsetsFileName is empty.",
                        hint: "Set formats.ifc.property_sets in the export preset or specify ExportUserDefinedPsetsFileName.");
                }

                List<string> psetNames;
                if (preValidatedPsetNames != null && string.Equals(effPsetsPath, preValidatedPsetsPath, StringComparison.OrdinalIgnoreCase))
                {
                    psetNames = preValidatedPsetNames;
                }
                else
                {
                    string hint = string.Equals(psetsSource, "configuration", StringComparison.Ordinal)
                        ? "Set formats.ifc.property_sets in the export preset to override the missing path in the configuration, or fix ExportUserDefinedPsetsFileName."
                        : "Check the user-defined property sets file path in formats.ifc.property_sets or formats.ifc.options.";
                    psetNames = ParseUserDefinedPropertySetNames(effPsetsPath, hint);
                }

                plan.PropertySetsPath = effPsetsPath;
                plan.PropertySetsSource = psetsSource ?? "configuration";
                plan.PropertySetNames.AddRange(psetNames);
                plan.Options["ExportUserDefinedPsets"] = "True";
                plan.Options["ExportUserDefinedPsetsFileName"] = effPsetsPath;
            }
            else
            {
                plan.PropertySetsPath = null;
                plan.PropertySetsSource = null;
            }

            return plan;
        }

        private static void ApplyRevitConfigurationMap(
            ResolvedIfcExportPlan plan,
            Dictionary<string, object> cfgMap,
            string cfgDir,
            CultureInfo culture,
            ref string psetsSource)
        {
            var unknown = new HashSet<string>(StringComparer.Ordinal);

            foreach (var kv in cfgMap)
            {
                string key = kv.Key;
                object val = kv.Value;

                if (!KnownConfigKeys.Contains(key))
                {
                    unknown.Add(key);
                    continue;
                }

                if (val == null)
                    continue;

                switch (key)
                {
                    case "IsBuiltIn":
                    case "IsInSession":
                        break;

                    case "Name":
                        plan.Options["ConfigName"] = Convert.ToString(val, CultureInfo.InvariantCulture) ?? string.Empty;
                        break;

                    case "IFCVersion":
                        if (TryParseInt(val, out int verInt))
                        {
                            plan.VersionFromPreset = false;
                            plan.VersionEnumInt = verInt;
                            plan.VersionToken = TryMapIfcVersionIntToName(verInt, out string mapped) ? mapped : verInt.ToString(CultureInfo.InvariantCulture);
                        }
                        else
                        {
                            string verStr = Convert.ToString(val, CultureInfo.InvariantCulture)?.Trim();
                            if (!string.IsNullOrEmpty(verStr))
                            {
                                plan.VersionFromPreset = false;
                                plan.VersionEnumInt = null;
                                plan.VersionToken = verStr;
                            }
                        }
                        break;

                    case "SpaceBoundaries":
                        if (TryParseInt(val, out int sb))
                            plan.SpaceBoundaryLevel = ClampSpaceBoundaries(sb);
                        break;

                    case "SplitWallsAndColumns":
                        if (TryParseBool(val, out bool split))
                            plan.SplitWallsAndColumns = split;
                        break;

                    case "ExportBaseQuantities":
                        if (TryParseBool(val, out bool baseQty))
                        {
                            plan.ExportBaseQuantities = baseQty;
                            plan.Options["ExportBaseQuantities"] = baseQty ? "True" : "False";
                        }
                        break;

                    case "IncludeSteelElements":
                        if (TryParseBool(val, out bool steel))
                            plan.IncludeSteelElements = steel;
                        break;

                    case "ActivePhaseId":
                        if (TryParseLong(val, out long phaseId))
                            plan.ActivePhaseId = phaseId;
                        break;

                    case "ActiveViewId":
                        if (TryParseLong(val, out long viewId))
                            plan.ActiveViewId = viewId;
                        break;

                    case "SelectedSite":
                        plan.SelectedSite = Convert.ToString(val, CultureInfo.InvariantCulture);
                        break;

                    case "PropertyMapping":
                        plan.PropertyMapping = Convert.ToString(val, CultureInfo.InvariantCulture);
                        break;

                    case "VisibleElementsOfCurrentView":
                        if (TryParseBool(val, out bool visCur))
                        {
                            plan.VisibleElementsOfCurrentView = visCur;
                            plan.Options["VisibleElementsOfCurrentView"] = visCur ? "True" : "False";
                        }
                        break;

                    case "UseActiveViewGeometry":
                        if (TryParseBool(val, out bool useAct))
                        {
                            plan.UseActiveViewGeometry = useAct;
                            plan.Options["UseActiveViewGeometry"] = useAct ? "True" : "False";
                        }
                        break;

                    case "ProjectAddress":
                        if (val is Dictionary<string, object> addrObj)
                            plan.Options["ProjectAddress"] = JsonCodec.Serialize(addrObj);
                        else if (val is string addrStr)
                            plan.Options["ProjectAddress"] = addrStr;
                        break;

                    case "ClassificationSettings":
                        if (val is Dictionary<string, object> clsObj)
                            plan.Options["ClassificationSettings"] = JsonCodec.Serialize(clsObj);
                        else if (val is string clsStr)
                            plan.Options["ClassificationSettings"] = clsStr;
                        break;

                    case "IFCFileType":
                        plan.Options["IFCFileType"] = FormatEnumOption(val, IfcFileFormatNames);
                        break;

                    case "ExportLinkedFiles":
                        if (val is bool lfBool)
                            plan.Options["ExportLinkedFiles"] = lfBool ? "ExportAsSeparate" : "DontExport";
                        else
                            plan.Options["ExportLinkedFiles"] = FormatEnumOption(val, LinkedFileExportNames);
                        break;

                    case "ExchangeRequirement":
                        plan.Options["ExchangeRequirement"] = FormatEnumOption(val, ExchangeRequirementNames);
                        break;

                    case "FacilityType":
                        plan.Options["FacilityType"] = FormatEnumOption(val, FacilityTypeNames);
                        break;

                    case "SitePlacement":
                        plan.Options["SitePlacement"] = FormatEnumOption(val, SitePlacementNames);
                        break;

                    case "TessellationLevelOfDetail":
                        if (TryParseDouble(val, out double lod))
                            plan.Options["TessellationLevelOfDetail"] = lod.ToString(culture);
                        break;

                    case "ExportUserDefinedPsets":
                        if (TryParseBool(val, out bool useUdp))
                            plan.Options["ExportUserDefinedPsets"] = useUdp ? "True" : "False";
                        break;

                    case "ExportUserDefinedPsetsFileName":
                        {
                            string rawPath = Convert.ToString(val, CultureInfo.InvariantCulture) ?? string.Empty;
                            if (!string.IsNullOrWhiteSpace(rawPath))
                            {
                                plan.Options["ExportUserDefinedPsetsFileName"] = ResolvePath(rawPath, cfgDir);
                                psetsSource = "configuration";
                            }
                            else
                            {
                                plan.Options["ExportUserDefinedPsetsFileName"] = string.Empty;
                            }
                        }
                        break;

                    default:
                        if (val is bool b)
                            plan.Options[key] = b ? "True" : "False";
                        else if (val is double d)
                            plan.Options[key] = d.ToString(culture);
                        else if (val is float f)
                            plan.Options[key] = f.ToString(culture);
                        else if (val is int || val is long)
                            plan.Options[key] = Convert.ToInt64(val, CultureInfo.InvariantCulture).ToString(CultureInfo.InvariantCulture);
                        else
                            plan.Options[key] = Convert.ToString(val, CultureInfo.InvariantCulture) ?? string.Empty;
                        break;
                }
            }

            if (unknown.Count > 0)
            {
                var sorted = unknown.OrderBy(k => k, StringComparer.Ordinal).ToList();
                plan.UnknownConfigKeys.AddRange(sorted);
            }
        }

        private static string ReadOptionalStringField(
            Dictionary<string, object> dict,
            string key,
            string label,
            bool allowEmpty = false)
        {
            if (!dict.TryGetValue(key, out var raw) || raw == null)
                return null;
            if (!(raw is string s))
            {
                throw new BimmuxException(
                    "INVALID_EXPORT_CONFIG",
                    $"Invalid '{label}': expected a string.",
                    hint: $"Set {label} to a string value.");
            }
            if (!allowEmpty && string.IsNullOrWhiteSpace(s))
            {
                throw new BimmuxException(
                    "INVALID_EXPORT_CONFIG",
                    $"Invalid '{label}': path cannot be empty.",
                    hint: $"Provide a file path for {label} or omit the key.");
            }
            return s.Trim();
        }

        private static string FormatExplicitOptionValue(string key, object val, CultureInfo culture)
        {
            if (val == null || val is Dictionary<string, object> || val is IList<object>)
            {
                throw new BimmuxException(
                    "INVALID_EXPORT_CONFIG",
                    $"Invalid value for 'formats.ifc.options.{key}': expected string, number, or boolean.",
                    hint: "Each entry in formats.ifc.options must be a scalar value passed to IFCExportOptions.AddOption.");
            }
            if (val is bool b)
                return b ? "True" : "False";
            if (val is int || val is long)
                return Convert.ToInt64(val, CultureInfo.InvariantCulture).ToString(CultureInfo.InvariantCulture);
            if (val is double d)
                return d.ToString(culture);
            if (val is float f)
                return f.ToString(culture);
            if (val is decimal dec)
                return ((double)dec).ToString(culture);
            return Convert.ToString(val, CultureInfo.InvariantCulture) ?? string.Empty;
        }

        private static string FormatEnumOption(object val, Dictionary<int, string> map)
        {
            if (TryParseInt(val, out int code) && map.TryGetValue(code, out string name))
                return name;
            return Convert.ToString(val, CultureInfo.InvariantCulture) ?? string.Empty;
        }

        private static int ClampSpaceBoundaries(int value)
        {
            if (value < 0) return 0;
            if (value > 2) return 2;
            return value;
        }

        private static bool TryParseBool(object val, out bool result)
        {
            if (val is bool b) { result = b; return true; }
            if (val is string s && bool.TryParse(s.Trim(), out bool parsed)) { result = parsed; return true; }
            result = false;
            return false;
        }

        private static bool TryParseInt(object val, out int result)
        {
            if (val is int i) { result = i; return true; }
            if (val is long l && l >= int.MinValue && l <= int.MaxValue) { result = (int)l; return true; }
            if (val is double d && Math.Abs(d - Math.Truncate(d)) < 1e-9 && d >= int.MinValue && d <= int.MaxValue)
            {
                result = (int)Math.Truncate(d);
                return true;
            }
            if (val is string s && int.TryParse(s.Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out int parsed))
            {
                result = parsed;
                return true;
            }
            result = 0;
            return false;
        }

        private static bool TryParseLong(object val, out long result)
        {
            if (val is long l) { result = l; return true; }
            if (val is int i) { result = i; return true; }
            if (val is double d && Math.Abs(d - Math.Truncate(d)) < 1e-9 && d >= long.MinValue && d <= long.MaxValue)
            {
                result = (long)Math.Truncate(d);
                return true;
            }
            if (val is string s && long.TryParse(s.Trim(), NumberStyles.Integer, CultureInfo.InvariantCulture, out long parsed))
            {
                result = parsed;
                return true;
            }
            result = 0;
            return false;
        }

        private static bool TryParseDouble(object val, out double result)
        {
            if (val is double d) { result = d; return true; }
            if (val is float f) { result = f; return true; }
            if (val is int i) { result = i; return true; }
            if (val is long l) { result = l; return true; }
            if (val is decimal dec) { result = (double)dec; return true; }
            if (val is string s && double.TryParse(s.Trim(), NumberStyles.Float, CultureInfo.InvariantCulture, out double parsed))
            {
                result = parsed;
                return true;
            }
            result = 0.0;
            return false;
        }

        /// <summary>
        /// Decodes ISO 10303-21 (STEP / IFC) string escapes including <c>\X2\...\X0\</c>,
        /// <c>\X4\...\X0\</c>, <c>\X\XX</c>, <c>\S\c</c>, <c>\\</c>, and <c>''</c>.
        /// </summary>
        internal static string DecodeStepString(string raw)
        {
            if (string.IsNullOrEmpty(raw))
                return string.Empty;

            if (raw.IndexOf('\\') < 0 && raw.IndexOf("''", StringComparison.Ordinal) < 0)
                return raw;

            var sb = new StringBuilder(raw.Length);
            int i = 0;
            int n = raw.Length;

            while (i < n)
            {
                char c = raw[i];
                if (c == '\'' && i + 1 < n && raw[i + 1] == '\'')
                {
                    sb.Append('\'');
                    i += 2;
                    continue;
                }

                if (c == '\\' && i + 1 < n)
                {
                    char next = raw[i + 1];
                    if (next == '\\')
                    {
                        sb.Append('\\');
                        i += 2;
                        continue;
                    }

                    // \X2\HHHH...\X0\ (UTF-16BE hex code units)
                    if ((next == 'X' || next == 'x') && i + 3 < n && raw[i + 2] == '2' && raw[i + 3] == '\\')
                    {
                        int endIdx = IndexOfStepX0(raw, i + 4);
                        if (endIdx >= 0)
                        {
                            int hexStart = i + 4;
                            int hexLen = endIdx - hexStart;
                            if (hexLen > 0 && (hexLen % 4) == 0 && TryDecodeHexCodeUnits(raw, hexStart, hexLen, 4, sb))
                            {
                                i = endIdx + 4; // skip "\X0\"
                                continue;
                            }
                        }
                    }

                    // \X4\HHHHHHHH...\X0\ (UTF-32BE hex code points)
                    if ((next == 'X' || next == 'x') && i + 3 < n && raw[i + 2] == '4' && raw[i + 3] == '\\')
                    {
                        int endIdx = IndexOfStepX0(raw, i + 4);
                        if (endIdx >= 0)
                        {
                            int hexStart = i + 4;
                            int hexLen = endIdx - hexStart;
                            if (hexLen > 0 && (hexLen % 8) == 0 && TryDecodeHexCodeUnits(raw, hexStart, hexLen, 8, sb))
                            {
                                i = endIdx + 4;
                                continue;
                            }
                        }
                    }

                    // \X\HH (single ISO-8859-1 byte)
                    if ((next == 'X' || next == 'x') && i + 4 < n && raw[i + 2] == '\\')
                    {
                        if (TryParseHexInt(raw, i + 3, 2, out int byteVal))
                        {
                            sb.Append((char)byteVal);
                            i += 5;
                            continue;
                        }
                    }

                    // \S\c (ISO-8859-1 high-half char)
                    if ((next == 'S' || next == 's') && i + 3 < n && raw[i + 2] == '\\')
                    {
                        sb.Append((char)(raw[i + 3] + 0x80));
                        i += 4;
                        continue;
                    }
                }

                sb.Append(c);
                i++;
            }

            return sb.ToString();
        }

        private static int IndexOfStepX0(string s, int startIndex)
        {
            int idx = s.IndexOf("\\X0\\", startIndex, StringComparison.OrdinalIgnoreCase);
            return idx;
        }

        private static bool TryDecodeHexCodeUnits(string s, int start, int length, int digitsPerUnit, StringBuilder target)
        {
            int initialLen = target.Length;
            for (int pos = start; pos < start + length; pos += digitsPerUnit)
            {
                if (!TryParseHexInt(s, pos, digitsPerUnit, out int val))
                {
                    target.Length = initialLen;
                    return false;
                }

                if (digitsPerUnit == 4)
                {
                    target.Append((char)val);
                }
                else
                {
                    if (val < 0 || val > 0x10FFFF || (val >= 0xD800 && val <= 0xDFFF))
                    {
                        target.Length = initialLen;
                        return false;
                    }
                    target.Append(char.ConvertFromUtf32(val));
                }
            }
            return true;
        }

        private static bool TryParseHexInt(string s, int start, int count, out int value)
        {
            int acc = 0;
            for (int i = 0; i < count; i++)
            {
                char ch = s[start + i];
                int digit;
                if (ch >= '0' && ch <= '9') digit = ch - '0';
                else if (ch >= 'A' && ch <= 'F') digit = ch - 'A' + 10;
                else if (ch >= 'a' && ch <= 'f') digit = ch - 'a' + 10;
                else
                {
                    value = 0;
                    return false;
                }
                acc = (acc << 4) | digit;
            }
            value = acc;
            return true;
        }

        /// <summary>
        /// Streams an exported IFC file line-by-line (constant memory, safe for 100+ MB files) and
        /// returns true as soon as any <c>IFCPROPERTYSET</c> entity matches one of <paramref name="requestedSetNames"/>.
        /// Decodes IFC STEP <c>\X2\...\X0\</c> non-ASCII strings.
        /// </summary>
        internal static bool IfcFileContainsAnyPropertySet(
            string ifcPath,
            IEnumerable<string> requestedSetNames,
            out string matchedSetName)
        {
            matchedSetName = null;
            if (string.IsNullOrWhiteSpace(ifcPath) || !File.Exists(ifcPath) || requestedSetNames == null)
                return false;

            var targetNames = new HashSet<string>(
                requestedSetNames.Where(n => !string.IsNullOrWhiteSpace(n)),
                StringComparer.Ordinal);
            if (targetNames.Count == 0)
                return false;

            using (var fs = new FileStream(ifcPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite, bufferSize: 65536))
            using (var reader = new StreamReader(fs, Encoding.UTF8, detectEncodingFromByteOrderMarks: true, bufferSize: 65536))
            {
                string line;
                while ((line = reader.ReadLine()) != null)
                {
                    int idx = line.IndexOf("IFCPROPERTYSET", StringComparison.OrdinalIgnoreCase);
                    if (idx < 0)
                        continue;

                    if (idx > 0 && (char.IsLetterOrDigit(line[idx - 1]) || line[idx - 1] == '_'))
                        continue;

                    // Ensure we didn't match IFCPROPERTYSETTEMPLATE or IFCPROPERTYSETDEFINITION
                    int after = idx + "IFCPROPERTYSET".Length;
                    while (after < line.Length && char.IsWhiteSpace(line[after]))
                        after++;
                    if (after < line.Length && line[after] != '(')
                        continue;

                    string stmt = line;
                    int extraLines = 0;
                    while (stmt.IndexOf(';', idx) < 0 && extraLines < 16 && stmt.Length < 8192)
                    {
                        string next = reader.ReadLine();
                        if (next == null) break;
                        stmt += " " + next;
                        extraLines++;
                    }

                    if (TryExtractIfcPropertySetName(stmt, idx, out string rawName))
                    {
                        string decoded = DecodeStepString(rawName);
                        if (targetNames.Contains(decoded))
                        {
                            matchedSetName = decoded;
                            return true;
                        }
                    }
                }
            }

            return false;
        }

        /// <summary>
        /// Extracts the 3rd attribute (Name string literal) from <c>IFCPROPERTYSET(GlobalId, OwnerHistory, 'Name', ...)</c>.
        /// </summary>
        internal static bool TryExtractIfcPropertySetName(string statement, int keywordIndex, out string rawName)
        {
            rawName = null;
            int openParen = statement.IndexOf('(', keywordIndex + "IFCPROPERTYSET".Length);
            if (openParen < 0)
                return false;

            int argIndex = 0;
            int depth = 0;
            bool inString = false;
            int i = openParen + 1;
            int n = statement.Length;

            while (i < n)
            {
                char c = statement[i];
                if (inString)
                {
                    if (c == '\'')
                    {
                        if (i + 1 < n && statement[i + 1] == '\'')
                        {
                            i += 2;
                            continue;
                        }
                        inString = false;
                    }
                    i++;
                    continue;
                }

                if (argIndex == 2 && depth == 0)
                {
                    while (i < n && char.IsWhiteSpace(statement[i]))
                        i++;
                    if (i >= n || statement[i] != '\'')
                        return false;

                    int start = i + 1;
                    i = start;
                    while (i < n)
                    {
                        if (statement[i] == '\'')
                        {
                            if (i + 1 < n && statement[i + 1] == '\'')
                            {
                                i += 2;
                                continue;
                            }
                            rawName = statement.Substring(start, i - start);
                            return true;
                        }
                        i++;
                    }
                    return false;
                }

                if (c == '\'')
                {
                    inString = true;
                }
                else if (c == '(')
                {
                    depth++;
                }
                else if (c == ')')
                {
                    if (depth == 0)
                        return false;
                    depth--;
                }
                else if (c == ',' && depth == 0)
                {
                    argIndex++;
                }

                i++;
            }

            return false;
        }
    }
}
