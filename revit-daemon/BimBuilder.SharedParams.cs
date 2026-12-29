using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal enum DoubleParameterKind
    {
        Number,
        Length,
        Area,
        Volume,
        Angle,
        Slope
    }

    internal sealed class SharedParamDefinition
    {
        public Guid Guid { get; set; }
        public string Name { get; set; }
        public string DataType { get; set; }
        public string DataCategory { get; set; }
        public string GroupId { get; set; }
        public string GroupName { get; set; }
        public bool Visible { get; set; } = true;
        public string Description { get; set; }
        public bool UserModifiable { get; set; } = true;
        public bool HideWhenNoValue { get; set; }
    }

    /// <summary>
    /// Pure-managed parser for Revit shared parameter text files (UTF-16 LE/BE or UTF-8).
    /// </summary>
    internal sealed class SharedParameterFile
    {
        public string SourcePath { get; private set; }
        public bool IsValid { get; private set; }
        public Dictionary<string, string> Groups { get; } = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, SharedParamDefinition> ByName { get; } = new Dictionary<string, SharedParamDefinition>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<Guid, SharedParamDefinition> ByGuid { get; } = new Dictionary<Guid, SharedParamDefinition>();

        public static SharedParameterFile LoadFromPath(string path)
        {
            if (string.IsNullOrWhiteSpace(path))
                return null;
            if (!File.Exists(path))
                throw new BimmuxException(
                    "SHARED_PARAMS_NOT_FOUND",
                    $"Shared parameter file not found: '{path}'.",
                    hint: "Check the path passed to --shared-params (or shared_params in .bimmux/project.yaml).",
                    retryable: false);

            var bytes = File.ReadAllBytes(path);
            var text = DecodeBytes(bytes);
            if (text == null)
                throw new BimmuxException(
                    "INVALID_SHARED_PARAMS_FILE",
                    $"'{path}' is not a readable UTF-16 or UTF-8 Revit shared parameter file.",
                    hint: "Save the shared parameter file from Revit as UTF-16 LE (with BOM) or UTF-8 text.",
                    retryable: false);

            var parsed = Parse(text);
            parsed.SourcePath = path;
            if (!parsed.IsValid)
                throw new BimmuxException(
                    "INVALID_SHARED_PARAMS_FILE",
                    $"'{path}' is not a Revit shared parameter file (missing *META / *PARAM headers).",
                    hint: "Pass a tab-separated Revit shared parameter .txt file containing *META, *GROUP, and *PARAM sections.",
                    retryable: false);

            return parsed;
        }

        public static string DecodeBytes(byte[] bytes)
        {
            if (bytes == null)
                return null;
            if (bytes.Length >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE)
            {
                if ((bytes.Length - 2) % 2 != 0) return null;
                return Encoding.Unicode.GetString(bytes, 2, bytes.Length - 2);
            }
            if (bytes.Length >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF)
            {
                if ((bytes.Length - 2) % 2 != 0) return null;
                return Encoding.BigEndianUnicode.GetString(bytes, 2, bytes.Length - 2);
            }
            if (bytes.Length >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF)
            {
                return new UTF8Encoding(false, true).GetString(bytes, 3, bytes.Length - 3);
            }

            // Heuristic for BOM-less UTF-16 LE
            if (bytes.Length >= 4 && bytes.Length % 2 == 0)
            {
                int oddNulls = 0;
                for (int i = 1; i < bytes.Length; i += 2)
                {
                    if (bytes[i] == 0) oddNulls++;
                }
                if (oddNulls > bytes.Length / 6)
                    return Encoding.Unicode.GetString(bytes);
            }

            try
            {
                var strictUtf8 = new UTF8Encoding(false, true);
                var s = strictUtf8.GetString(bytes);
                return s.IndexOf('\0') >= 0 ? null : s;
            }
            catch
            {
                return null;
            }
        }

        public static SharedParameterFile Parse(string content)
        {
            var file = new SharedParameterFile();
            if (string.IsNullOrEmpty(content))
                return file;

            bool hasMeta = false;
            bool hasParamHeader = false;
            int colGuid = 1, colName = 2, colDataType = 3, colDataCat = 4, colGroup = 5, colVisible = 6, colDesc = 7, colUserMod = 8, colHideNoVal = 9;

            using (var reader = new StringReader(content))
            {
                string rawLine;
                while ((rawLine = reader.ReadLine()) != null)
                {
                    string line = rawLine.TrimStart('\uFEFF');
                    string trimmed = line.Trim();
                    if (trimmed.Length == 0 || trimmed.StartsWith("#", StringComparison.Ordinal))
                        continue;

                    var cols = line.Split('\t');
                    string tag = cols[0].Trim();

                    if (tag.Equals("*META", StringComparison.OrdinalIgnoreCase))
                    {
                        hasMeta = true;
                        continue;
                    }

                    if (tag.Equals("GROUP", StringComparison.OrdinalIgnoreCase) && cols.Length >= 3)
                    {
                        string gid = cols[1].Trim();
                        string gname = cols[2].Trim();
                        if (!string.IsNullOrEmpty(gid))
                            file.Groups[gid] = gname;
                        continue;
                    }

                    if (tag.Equals("*PARAM", StringComparison.OrdinalIgnoreCase))
                    {
                        bool seenGuid = false, seenName = false, seenDataType = false;
                        for (int i = 1; i < cols.Length; i++)
                        {
                            string h = cols[i].Trim().ToUpperInvariant();
                            switch (h)
                            {
                                case "GUID": colGuid = i; seenGuid = true; break;
                                case "NAME": colName = i; seenName = true; break;
                                case "DATATYPE": colDataType = i; seenDataType = true; break;
                                case "DATACATEGORY": colDataCat = i; break;
                                case "GROUP": colGroup = i; break;
                                case "VISIBLE": colVisible = i; break;
                                case "DESCRIPTION": colDesc = i; break;
                                case "USERMODIFIABLE": colUserMod = i; break;
                                case "HIDEWHENNOVALUE": colHideNoVal = i; break;
                            }
                        }
                        if (seenGuid && seenName && seenDataType)
                            hasParamHeader = true;
                        continue;
                    }

                    if (tag.Equals("PARAM", StringComparison.OrdinalIgnoreCase))
                    {
                        string GetCol(int idx) => (idx >= 0 && idx < cols.Length) ? cols[idx].Trim() : string.Empty;
                        string rawGuid = GetCol(colGuid);
                        string name = GetCol(colName);
                        string dataType = GetCol(colDataType);
                        if (string.IsNullOrEmpty(name) || string.IsNullOrEmpty(dataType))
                            continue;
                        if (!Guid.TryParse(rawGuid, out var guid))
                            continue;

                        string gid = GetCol(colGroup);
                        file.Groups.TryGetValue(gid, out string gname);
                        var def = new SharedParamDefinition
                        {
                            Guid = guid,
                            Name = name,
                            DataType = dataType.ToUpperInvariant(),
                            DataCategory = GetCol(colDataCat),
                            GroupId = gid,
                            GroupName = gname ?? string.Empty,
                            Visible = GetCol(colVisible) != "0",
                            Description = GetCol(colDesc),
                            UserModifiable = GetCol(colUserMod) != "0",
                            HideWhenNoValue = GetCol(colHideNoVal) == "1"
                        };

                        if (!file.ByGuid.ContainsKey(guid))
                            file.ByGuid[guid] = def;
                        if (!file.ByName.ContainsKey(name))
                            file.ByName[name] = def;
                    }
                }
            }

            file.IsValid = hasMeta && hasParamHeader;
            return file;
        }

        public bool TryResolve(string keyName, object rawValue, out SharedParamDefinition def)
        {
            def = null;
            if (BimBuilder.TryExtractBuiltInParameterName(keyName, rawValue, out _))
                return false;

            if (BimBuilder.TryExtractParameterGuid(keyName, rawValue, out var guid) &&
                ByGuid.TryGetValue(guid, out def))
                return true;

            if (!string.IsNullOrWhiteSpace(keyName) &&
                ByName.TryGetValue(keyName.Trim(), out def))
                return true;

            return false;
        }
    }

    internal sealed class ExistingDocParamBinding
    {
        public string Name { get; set; }
        public Guid? SharedGuid { get; set; }
        public bool IsInstance { get; set; }
        public HashSet<string> Categories { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
    }

    internal sealed class RequestedParamBinding
    {
        public string ParameterName { get; set; }
        public Guid Guid { get; set; }
        public string DataType { get; set; }
        public bool IsInstance { get; set; }
        public string CategoryKey { get; set; }
    }

    internal sealed class PlannedParamBinding
    {
        public string Name { get; set; }
        public Guid Guid { get; set; }
        public string DataType { get; set; }
        public bool IsInstance { get; set; }
        public bool AlreadyBoundInDoc { get; set; }
        public bool ReuseExistingDocDefinition { get; set; }
        public List<string> CategoriesToAdd { get; } = new List<string>();
        public List<string> AllCategoriesAfter { get; } = new List<string>();

        public Dictionary<string, object> ToResultDict(bool forApply)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["name"] = Name,
                ["guid"] = Guid.ToString(),
                ["data_type"] = DataType ?? string.Empty,
                ["binding"] = IsInstance ? "instance" : "type",
                ["action"] = AlreadyBoundInDoc
                    ? (forApply ? "categories_added" : "add_categories")
                    : (forApply ? "created" : "create"),
                ["categories"] = CategoriesToAdd.Cast<object>().ToList()
            };
        }
    }

    internal sealed class BindingPlanResult
    {
        public List<PlannedParamBinding> Actions { get; } = new List<PlannedParamBinding>();
        public List<Dictionary<string, object>> Warnings { get; } = new List<Dictionary<string, object>>();
        public Dictionary<string, bool> EffectiveIsInstanceByName { get; } = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, HashSet<string>> EffectiveCategoriesByName { get; } = new Dictionary<string, HashSet<string>>(StringComparer.OrdinalIgnoreCase);
        public HashSet<string> GuidMismatchNames { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
    }

    /// <summary>
    /// Pure-managed planner deciding which shared parameters to insert or re-insert in a Revit document,
    /// enforcing: never duplicate same-name parameters with different GUIDs, keep existing binding kind and
    /// categories, instance wins when a new name is requested both ways, and warn once per conflict.
    /// </summary>
    internal static class SharedParamBindingPlanner
    {
        public const string ProjectInformationCategory = "OST_ProjectInformation";

        /// <summary>True when the document binds a parameter with this name, but it is not the shared parameter from the file.</summary>
        public static bool IsBoundWithOtherGuid(
            IReadOnlyDictionary<string, ExistingDocParamBinding> existingByName,
            string name,
            Guid fileGuid) =>
            existingByName != null
            && name != null
            && existingByName.TryGetValue(name, out var existing)
            && existing != null
            && existing.SharedGuid != fileGuid;

        public static BindingPlanResult Plan(
            IReadOnlyDictionary<string, ExistingDocParamBinding> existingByName,
            IReadOnlyList<RequestedParamBinding> requests)
        {
            var result = new BindingPlanResult();
            if (requests == null || requests.Count == 0)
                return result;

            var grouped = new Dictionary<string, (SharedParamMeta Meta, HashSet<string> InstCats, HashSet<string> TypeCats)>(
                StringComparer.OrdinalIgnoreCase);

            foreach (var req in requests)
            {
                if (req == null || string.IsNullOrWhiteSpace(req.ParameterName) || string.IsNullOrWhiteSpace(req.CategoryKey))
                    continue;
                string pName = req.ParameterName.Trim();
                string catKey = req.CategoryKey.Trim();
                if (!grouped.TryGetValue(pName, out var entry))
                {
                    entry = (
                        new SharedParamMeta { Name = pName, Guid = req.Guid, DataType = req.DataType ?? string.Empty },
                        new HashSet<string>(StringComparer.OrdinalIgnoreCase),
                        new HashSet<string>(StringComparer.OrdinalIgnoreCase));
                    grouped[pName] = entry;
                }
                if (req.IsInstance)
                    entry.InstCats.Add(catKey);
                else
                    entry.TypeCats.Add(catKey);
            }

            foreach (var key in grouped.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
            {
                var (meta, instCats, typeCats) = grouped[key];
                ExistingDocParamBinding existing = null;
                if (existingByName != null)
                    existingByName.TryGetValue(meta.Name, out existing);

                bool winningIsInstance;
                bool reuseExistingDef = false;
                bool alreadyBound = existing != null;

                if (existing != null)
                {
                    winningIsInstance = existing.IsInstance;

                    bool guidDiffers = !existing.SharedGuid.HasValue
                        || existing.SharedGuid.Value == Guid.Empty
                        || existing.SharedGuid.Value != meta.Guid;
                    if (guidDiffers)
                    {
                        reuseExistingDef = true;
                        result.GuidMismatchNames.Add(existing.Name);
                        string existingDesc = (existing.SharedGuid.HasValue && existing.SharedGuid.Value != Guid.Empty)
                            ? $"GUID {existing.SharedGuid.Value}"
                            : "a non-shared project parameter";
                        result.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["code"] = "SHARED_PARAM_GUID_MISMATCH",
                            ["parameter"] = existing.Name,
                            ["message"] = $"Parameter '{existing.Name}' already exists in the document with {existingDesc} (file has GUID {meta.Guid}); using the existing parameter instead of creating a duplicate."
                        });
                    }

                    if (existing.IsInstance && typeCats.Count > 0)
                    {
                        result.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["code"] = "SHARED_PARAM_BINDING_CONFLICT",
                            ["parameter"] = existing.Name,
                            ["message"] = $"Parameter '{existing.Name}' is already bound as an instance parameter; cannot also bind as a type parameter. Keeping existing instance binding."
                        });
                    }
                    else if (!existing.IsInstance && instCats.Count > 0)
                    {
                        result.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["code"] = "SHARED_PARAM_BINDING_CONFLICT",
                            ["parameter"] = existing.Name,
                            ["message"] = $"Parameter '{existing.Name}' is already bound as a type parameter; cannot also bind as an instance parameter. Keeping existing type binding."
                        });
                    }
                }
                else
                {
                    if (instCats.Count > 0 && typeCats.Count > 0)
                    {
                        winningIsInstance = true;
                        result.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["code"] = "SHARED_PARAM_BINDING_CONFLICT",
                            ["parameter"] = meta.Name,
                            ["message"] = $"Parameter '{meta.Name}' was requested as both instance and type; binding as instance."
                        });
                    }
                    else
                    {
                        winningIsInstance = instCats.Count > 0;
                    }
                }

                var targetRequestedCats = winningIsInstance ? instCats : typeCats;
                var existingCats = existing?.Categories ?? new HashSet<string>(StringComparer.OrdinalIgnoreCase);

                var catsToAdd = new List<string>();
                foreach (var cat in targetRequestedCats.OrderBy(c => c, StringComparer.OrdinalIgnoreCase))
                {
                    if (!winningIsInstance && cat.Equals(ProjectInformationCategory, StringComparison.OrdinalIgnoreCase))
                        continue;
                    if (!existingCats.Contains(cat))
                        catsToAdd.Add(cat);
                }

                var allAfter = new HashSet<string>(existingCats, StringComparer.OrdinalIgnoreCase);
                foreach (var c in catsToAdd)
                    allAfter.Add(c);

                string canonicalName = existing?.Name ?? meta.Name;
                result.EffectiveIsInstanceByName[canonicalName] = winningIsInstance;
                result.EffectiveCategoriesByName[canonicalName] = allAfter;

                if (catsToAdd.Count > 0)
                {
                    var action = new PlannedParamBinding
                    {
                        Name = canonicalName,
                        Guid = (reuseExistingDef && existing?.SharedGuid != null && existing.SharedGuid.Value != Guid.Empty)
                            ? existing.SharedGuid.Value
                            : meta.Guid,
                        DataType = meta.DataType,
                        IsInstance = winningIsInstance,
                        AlreadyBoundInDoc = alreadyBound,
                        ReuseExistingDocDefinition = reuseExistingDef
                    };
                    action.CategoriesToAdd.AddRange(catsToAdd);
                    action.AllCategoriesAfter.AddRange(allAfter.OrderBy(c => c, StringComparer.OrdinalIgnoreCase));
                    result.Actions.Add(action);
                }
            }

            return result;
        }

        private sealed class SharedParamMeta
        {
            public string Name;
            public Guid Guid;
            public string DataType;
        }
    }

    /// <summary>
    /// Pure-managed parameter value converter and equality checker (locale-invariant, unit-safe).
    /// </summary>
    internal static class ParameterValueConverter
    {
        private const double MetersPerFoot = 0.3048;
        private const double MmPerFoot = 304.8;
        private const double SqMetersPerSqFoot = MetersPerFoot * MetersPerFoot;
        private const double CuMetersPerCuFoot = MetersPerFoot * MetersPerFoot * MetersPerFoot;

        public static void UnwrapValueAndUnit(object rawValue, out object effectiveValue, out string explicitUnit)
        {
            effectiveValue = rawValue;
            explicitUnit = null;
            if (rawValue is Dictionary<string, object> valDict && valDict.TryGetValue("value", out var innerVal))
            {
                effectiveValue = innerVal;
                explicitUnit = JsonCodec.GetString(valDict, "unit", string.Empty);
            }
        }

        public static bool IsEmptyStringRequest(object rawValue)
        {
            UnwrapValueAndUnit(rawValue, out var eff, out _);
            return eff is string s && s.Length == 0;
        }

        public static bool TryFormatForStringParameter(object effectiveValue, out string formatted, out string errorReason)
        {
            formatted = string.Empty;
            errorReason = null;
            if (effectiveValue == null)
                return false;

            if (effectiveValue is string s)
            {
                formatted = s;
                return true;
            }
            if (effectiveValue is bool b)
            {
                formatted = b ? "true" : "false";
                return true;
            }
            if (effectiveValue is int || effectiveValue is long || effectiveValue is short || effectiveValue is byte ||
                effectiveValue is sbyte || effectiveValue is uint || effectiveValue is ulong || effectiveValue is ushort)
            {
                formatted = Convert.ToString(effectiveValue, CultureInfo.InvariantCulture) ?? string.Empty;
                return true;
            }
            if (effectiveValue is double || effectiveValue is float || effectiveValue is decimal)
            {
                double d = Convert.ToDouble(effectiveValue, CultureInfo.InvariantCulture);
                if (double.IsNaN(d) || double.IsInfinity(d))
                {
                    errorReason = "Non-finite numeric value cannot be written to a text parameter.";
                    return false;
                }
                if (d == 0.0) d = 0.0;
                if (Math.Abs(d - Math.Truncate(d)) < 1e-9 && Math.Abs(d) < 1e15)
                    formatted = ((long)Math.Truncate(d)).ToString(CultureInfo.InvariantCulture);
                else
                    formatted = d.ToString("G15", CultureInfo.InvariantCulture);
                return true;
            }

            formatted = Convert.ToString(effectiveValue, CultureInfo.InvariantCulture) ?? string.Empty;
            return true;
        }

        public static bool TryConvertYesNo(object effectiveValue, out int revitInt, out string errorReason)
        {
            revitInt = 0;
            errorReason = null;
            if (effectiveValue == null)
            {
                errorReason = "Null value for Yes/No parameter.";
                return false;
            }
            if (effectiveValue is bool b)
            {
                revitInt = b ? 1 : 0;
                return true;
            }
            if (effectiveValue is int || effectiveValue is long || effectiveValue is short || effectiveValue is byte ||
                effectiveValue is sbyte || effectiveValue is uint || effectiveValue is ulong || effectiveValue is ushort)
            {
                long n = Convert.ToInt64(effectiveValue, CultureInfo.InvariantCulture);
                if (n == 0 || n == 1)
                {
                    revitInt = (int)n;
                    return true;
                }
                errorReason = $"Expected true/false or 0/1 for Yes/No parameter, got {n}.";
                return false;
            }
            if (effectiveValue is double || effectiveValue is float || effectiveValue is decimal)
            {
                double d = Convert.ToDouble(effectiveValue, CultureInfo.InvariantCulture);
                if (!double.IsNaN(d) && !double.IsInfinity(d))
                {
                    if (Math.Abs(d) < 1e-9) { revitInt = 0; return true; }
                    if (Math.Abs(d - 1.0) < 1e-9) { revitInt = 1; return true; }
                }
                errorReason = $"Expected true/false or 0/1 for Yes/No parameter, got {d.ToString(CultureInfo.InvariantCulture)}.";
                return false;
            }
            if (effectiveValue is string s)
            {
                string t = s.Trim();
                if (t.Equals("true", StringComparison.OrdinalIgnoreCase) || t == "1")
                {
                    revitInt = 1;
                    return true;
                }
                if (t.Equals("false", StringComparison.OrdinalIgnoreCase) || t == "0")
                {
                    revitInt = 0;
                    return true;
                }
                errorReason = $"Text value '{s}' is not valid for Yes/No parameter (expected true/false or 0/1).";
                return false;
            }

            errorReason = $"Unsupported value type '{effectiveValue.GetType().Name}' for Yes/No parameter.";
            return false;
        }

        /// <summary>
        /// Reads a plain number written as text ("42", "12.5"): some sources, such as Rhino UserText, hold only text.
        /// </summary>
        private static bool TryParseInvariantNumber(string text, out double number) =>
            double.TryParse(
                text,
                NumberStyles.AllowLeadingWhite | NumberStyles.AllowTrailingWhite | NumberStyles.AllowLeadingSign |
                NumberStyles.AllowDecimalPoint | NumberStyles.AllowExponent,
                CultureInfo.InvariantCulture,
                out number)
            && !double.IsNaN(number)
            && !double.IsInfinity(number);

        public static bool TryConvertInteger(object effectiveValue, out int revitInt, out string errorReason)
        {
            revitInt = 0;
            errorReason = null;
            if (effectiveValue == null)
            {
                errorReason = "Null value for integer parameter.";
                return false;
            }
            if (effectiveValue is string s)
            {
                if (!TryParseInvariantNumber(s, out double parsed))
                {
                    errorReason = $"Text value '{s}' cannot be written to an integer parameter; pass a number.";
                    return false;
                }
                effectiveValue = parsed;
            }
            if (effectiveValue is bool)
            {
                errorReason = "Boolean value cannot be written to a non-Yes/No integer parameter.";
                return false;
            }
            if (effectiveValue is int || effectiveValue is long || effectiveValue is short || effectiveValue is byte ||
                effectiveValue is sbyte || effectiveValue is uint || effectiveValue is ulong || effectiveValue is ushort)
            {
                try
                {
                    long n = Convert.ToInt64(effectiveValue, CultureInfo.InvariantCulture);
                    if (n < int.MinValue || n > int.MaxValue)
                    {
                        errorReason = $"Integer value {n} is out of 32-bit range.";
                        return false;
                    }
                    revitInt = (int)n;
                    return true;
                }
                catch
                {
                    errorReason = "Integer value is out of 32-bit range.";
                    return false;
                }
            }
            if (effectiveValue is double || effectiveValue is float || effectiveValue is decimal)
            {
                double d = Convert.ToDouble(effectiveValue, CultureInfo.InvariantCulture);
                if (double.IsNaN(d) || double.IsInfinity(d) || Math.Abs(d - Math.Truncate(d)) > 1e-9 ||
                    d < int.MinValue || d > int.MaxValue)
                {
                    errorReason = $"Non-integral numeric value {d.ToString(CultureInfo.InvariantCulture)} cannot be written to an integer parameter.";
                    return false;
                }
                revitInt = (int)Math.Truncate(d);
                return true;
            }

            errorReason = $"Unsupported value type '{effectiveValue.GetType().Name}' for integer parameter.";
            return false;
        }

        public static bool TryConvertDoubleToRevitInternal(
            object effectiveValue,
            string explicitUnit,
            DoubleParameterKind kind,
            double docUnitsToFeet,
            out double internalVal,
            out string errorReason)
        {
            internalVal = 0.0;
            errorReason = null;
            if (effectiveValue == null)
            {
                errorReason = "Null value for numeric parameter.";
                return false;
            }
            if (effectiveValue is string s)
            {
                if (!TryParseInvariantNumber(s, out double parsed))
                {
                    errorReason = $"Text value '{s}' cannot be written to a numeric parameter; pass a number.";
                    return false;
                }
                effectiveValue = parsed;
            }
            if (effectiveValue is bool)
            {
                errorReason = "Boolean value cannot be written to a numeric parameter.";
                return false;
            }

            double num;
            if (effectiveValue is double || effectiveValue is float || effectiveValue is decimal ||
                effectiveValue is int || effectiveValue is long || effectiveValue is short || effectiveValue is byte ||
                effectiveValue is sbyte || effectiveValue is uint || effectiveValue is ulong || effectiveValue is ushort)
            {
                num = Convert.ToDouble(effectiveValue, CultureInfo.InvariantCulture);
            }
            else
            {
                errorReason = $"Unsupported value type '{effectiveValue.GetType().Name}' for numeric parameter.";
                return false;
            }

            if (double.IsNaN(num) || double.IsInfinity(num))
            {
                errorReason = "Non-finite numeric value cannot be written to a numeric parameter.";
                return false;
            }

            if (!string.IsNullOrWhiteSpace(explicitUnit))
            {
                string u = explicitUnit.Trim().ToLowerInvariant();
                if (kind == DoubleParameterKind.Slope)
                {
                    if (u == "%" || u == "pct" || u == "percent")
                    {
                        internalVal = num / 100.0;
                        return true;
                    }
                    if (u == "ratio" || u == "rise/run")
                    {
                        internalVal = num;
                        return true;
                    }
                    if (u == "deg")
                    {
                        internalVal = Math.Tan(num * Math.PI / 180.0);
                        return true;
                    }
                }
                if (u == "ft2" || u == "ft²" || u == "sqft")
                {
                    internalVal = num;
                    return true;
                }
                if (u == "ft3" || u == "ft³" || u == "cuft")
                {
                    internalVal = num;
                    return true;
                }
                if (BimBuilder.TryConvertUnitToRevitInternal(num, u, out internalVal))
                    return true;

                errorReason = $"Unknown parameter unit '{explicitUnit}'.";
                return false;
            }

            switch (kind)
            {
                case DoubleParameterKind.Length:
                    internalVal = num * docUnitsToFeet;
                    return true;
                case DoubleParameterKind.Area:
                    internalVal = num / SqMetersPerSqFoot;
                    return true;
                case DoubleParameterKind.Volume:
                    internalVal = num / CuMetersPerCuFoot;
                    return true;
                case DoubleParameterKind.Angle:
                    internalVal = num * Math.PI / 180.0;
                    return true;
                case DoubleParameterKind.Slope:
                    // Revit stores Slope internally as rise/run ratio.
                    internalVal = num;
                    return true;
                case DoubleParameterKind.Number:
                default:
                    internalVal = num;
                    return true;
            }
        }

        /// <summary>
        /// Converts a Revit internal double value into a pull-friendly IR representation that
        /// <see cref="TryConvertDoubleToRevitInternal"/> writes back unchanged.
        /// </summary>
        public static object ConvertRevitInternalDoubleForPull(double rawInternal, DoubleParameterKind kind)
        {
            switch (kind)
            {
                case DoubleParameterKind.Area:
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["value"] = Math.Round(rawInternal * SqMetersPerSqFoot, 6),
                        ["unit"] = "m2"
                    };
                case DoubleParameterKind.Volume:
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["value"] = Math.Round(rawInternal * CuMetersPerCuFoot, 6),
                        ["unit"] = "m3"
                    };
                case DoubleParameterKind.Length:
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["value"] = Math.Round(rawInternal * MmPerFoot, 4),
                        ["unit"] = "mm"
                    };
                case DoubleParameterKind.Angle:
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["value"] = Math.Round(rawInternal * 180.0 / Math.PI, 6),
                        ["unit"] = "deg"
                    };
                case DoubleParameterKind.Slope:
                case DoubleParameterKind.Number:
                default:
                    return Math.Round(rawInternal, 6);
            }
        }

        public static bool IsEmptyOrMissingNeedsUpdate(
            bool paramExists,
            bool paramIsReadOnly,
            bool paramHasValue,
            bool isStringParam,
            string currentStringValue,
            object requestedRawValue,
            bool willBeBoundToTarget)
        {
            UnwrapValueAndUnit(requestedRawValue, out var eff, out _);
            if (eff == null)
                return false;

            if (!paramExists)
                return willBeBoundToTarget;

            if (paramIsReadOnly)
                return false;

            if (isStringParam)
            {
                if (!TryFormatForStringParameter(eff, out string desired, out _))
                    return false;
                if (desired.Length == 0)
                    return false;
                return !paramHasValue || string.IsNullOrEmpty(currentStringValue);
            }

            if (eff is string s && s.Length == 0)
                return false;

            return !paramHasValue;
        }
    }

    /// <summary>
    /// Aggregates "not found or read-only" parameter warnings to one entry per parameter name
    /// with total count, up to 5 sample sync_keys, and a --shared-params hint when not supplied.
    /// </summary>
    internal sealed class ParameterWarningAggregator
    {
        private sealed class Bucket
        {
            public string ParameterName;
            public int Count;
            public bool HasNotFound;
            public readonly List<string> SampleSyncKeys = new List<string>(5);
        }

        private readonly Dictionary<string, Bucket> _buckets = new Dictionary<string, Bucket>(StringComparer.OrdinalIgnoreCase);

        public void Record(string parameterName, string syncKey, bool isReadOnly)
        {
            if (string.IsNullOrWhiteSpace(parameterName))
                return;
            string key = parameterName.Trim();
            if (!_buckets.TryGetValue(key, out var b))
            {
                b = new Bucket { ParameterName = key };
                _buckets[key] = b;
            }
            b.Count++;
            if (!isReadOnly)
                b.HasNotFound = true;
            if (!string.IsNullOrWhiteSpace(syncKey) &&
                b.SampleSyncKeys.Count < 5 &&
                !b.SampleSyncKeys.Contains(syncKey))
            {
                b.SampleSyncKeys.Add(syncKey);
            }
        }

        public int Count => _buckets.Count;

        public void FlushTo(List<Dictionary<string, object>> warnings, bool sharedParamsProvided)
        {
            if (warnings == null || _buckets.Count == 0)
                return;

            foreach (var key in _buckets.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
            {
                var b = _buckets[key];
                string elemWord = b.Count == 1 ? "element" : "elements";
                string samplePart = b.SampleSyncKeys.Count == 0
                    ? string.Empty
                    : (b.Count > b.SampleSyncKeys.Count
                        ? $" (e.g. {string.Join(", ", b.SampleSyncKeys)}, ...)"
                        : $" ({string.Join(", ", b.SampleSyncKeys)})");

                var w = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "parameter_applier",
                    ["severity"] = "warning",
                    ["code"] = "PARAMETER_NOT_FOUND_OR_READ_ONLY",
                    ["parameter"] = b.ParameterName,
                    ["count"] = b.Count,
                    ["sync_keys"] = b.SampleSyncKeys.Cast<object>().ToList(),
                    ["message"] = $"Parameter '{b.ParameterName}' not found or read-only on {b.Count} {elemWord}{samplePart}."
                };
                if (b.SampleSyncKeys.Count > 0)
                    w["sync_key"] = b.SampleSyncKeys[0];
                if (!sharedParamsProvided && b.HasNotFound)
                    w["hint"] = "Pass --shared-params <file.txt> (or set shared_params in .bimmux/project.yaml) to bind missing parameters automatically.";
                warnings.Add(w);
            }

            _buckets.Clear();
        }
    }

    /// <summary>
    /// Pure-managed IR element -> BuiltInCategory key resolver used for upfront shared-parameter
    /// planning before elements are created in Revit.
    /// </summary>
    internal static class IrCategoryResolver
    {
        public static string InferCategoryKey(
            Dictionary<string, object> el,
            IReadOnlyDictionary<string, string> familyDefCategoriesByRefOrName = null,
            Func<string, string, string> lookupLoadedSymbolCategory = null)
        {
            if (el == null)
                return null;

            string explicitCat = JsonCodec.GetString(el, "category")?.Trim();
            if (!string.IsNullOrEmpty(explicitCat) && explicitCat.StartsWith("OST_", StringComparison.OrdinalIgnoreCase))
                return explicitCat;

            string kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            switch (kind)
            {
                case "level": return "OST_Levels";
                case "grid": return "OST_Grids";
                case "wall": return "OST_Walls";
                case "floor": return "OST_Floors";
                case "roof": return "OST_Roofs";
                case "ceiling": return "OST_Ceilings";
                case "toposolid": return "OST_Toposolid";
                case "property_line": return "OST_Site";
                case "column":
                    return JsonCodec.GetBool(el, "structural", true) ? "OST_StructuralColumns" : "OST_Columns";
                case "beam": return "OST_StructuralFraming";
                case "stair": return "OST_Stairs";
                case "ramp":
                    return string.Equals(BimBuilder.SelectRampRepresentation(el), "direct_shape", StringComparison.OrdinalIgnoreCase)
                        ? "OST_Ramps"
                        : "OST_Floors";
                case "railing": return "OST_StairsRailing";
                case "room": return "OST_Rooms";
                case "area": return "OST_Areas";
                case "pipe": return "OST_PipeCurves";
                case "duct": return "OST_DuctCurves";
                case "cable_tray": return "OST_CableTray";
                case "conduit": return "OST_Conduit";
                case "direct_shape":
                case "component_family":
                    return "OST_GenericModel";
                case "mep_equipment":
                case "family_instance":
                {
                    string fref = JsonCodec.GetString(el, "family_ref")?.Trim();
                    string fname = JsonCodec.GetString(el, "family_name")?.Trim();
                    string tname = JsonCodec.GetString(el, "type_name")?.Trim();
                    if (familyDefCategoriesByRefOrName != null)
                    {
                        if (!string.IsNullOrEmpty(fref) && familyDefCategoriesByRefOrName.TryGetValue(fref, out var c1))
                            return c1;
                        if (!string.IsNullOrEmpty(fname) && familyDefCategoriesByRefOrName.TryGetValue(fname, out var c2))
                            return c2;
                    }
                    if (lookupLoadedSymbolCategory != null && (!string.IsNullOrEmpty(fname) || !string.IsNullOrEmpty(tname)))
                    {
                        var symCat = lookupLoadedSymbolCategory(fname, tname);
                        if (!string.IsNullOrEmpty(symCat))
                            return symCat;
                    }
                    return kind == "mep_equipment" ? "OST_MechanicalEquipment" : "OST_GenericModel";
                }
                default:
                    return null;
            }
        }
    }

    /// <summary>
    /// Cached per-apply / per-plan Revit shared-parameter binding session.
    /// </summary>
    internal sealed class SharedParamSession
    {
        public SharedParameterFile File { get; }
        public Dictionary<string, ExistingDocParamBinding> ExistingBindings { get; } = new Dictionary<string, ExistingDocParamBinding>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, Definition> ExistingDefinitions { get; } = new Dictionary<string, Definition>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, ForgeTypeId> ExistingGroups { get; } = new Dictionary<string, ForgeTypeId>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, HashSet<string>> NewlyBoundByParam { get; } = new Dictionary<string, HashSet<string>>(StringComparer.OrdinalIgnoreCase);
        public List<PlannedParamBinding> ExecutedBindings { get; } = new List<PlannedParamBinding>();
        public HashSet<string> EmittedConflictKeys { get; } = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        public BindingPlanResult LastPlan { get; set; }

        public SharedParamSession(SharedParameterFile file, Document doc)
        {
            File = file;
            if (doc != null)
                ScanDocumentBindings(doc);
        }

        public void ScanDocumentBindings(Document doc)
        {
            ExistingBindings.Clear();
            ExistingDefinitions.Clear();
            ExistingGroups.Clear();

            var sharedGuidsById = new Dictionary<long, Guid>();
            foreach (SharedParameterElement spe in new FilteredElementCollector(doc).OfClass(typeof(SharedParameterElement)))
            {
                if (spe != null && spe.IsValidObject)
                    sharedGuidsById[spe.Id.Value] = spe.GuidValue;
            }

            var map = doc.ParameterBindings;
            if (map == null)
                return;

            var it = map.ForwardIterator();
            it.Reset();
            while (it.MoveNext())
            {
                var def = it.Key;
                var binding = it.Current as ElementBinding;
                if (def == null || binding == null || string.IsNullOrWhiteSpace(def.Name))
                    continue;

                string name = def.Name.Trim();
                Guid? sharedGuid = null;
                ForgeTypeId groupId = GroupTypeId.Data;
                if (def is InternalDefinition idef)
                {
                    if (sharedGuidsById.TryGetValue(idef.Id.Value, out var g))
                        sharedGuid = g;
                    try
                    {
                        var gType = idef.GetGroupTypeId();
                        if (gType != null && !gType.Empty())
                            groupId = gType;
                    }
                    catch { }
                }

                var info = new ExistingDocParamBinding
                {
                    Name = name,
                    SharedGuid = sharedGuid,
                    IsInstance = binding is InstanceBinding
                };

                if (binding.Categories != null)
                {
                    foreach (Category cat in binding.Categories)
                    {
                        if (cat == null) continue;
                        var catKey = CategoryToKey(cat);
                        if (!string.IsNullOrEmpty(catKey))
                            info.Categories.Add(catKey);
                    }
                }

                if (!ExistingBindings.ContainsKey(name))
                {
                    ExistingBindings[name] = info;
                    ExistingDefinitions[name] = def;
                    ExistingGroups[name] = groupId;
                }
            }
        }

        public static string CategoryToKey(Category cat)
        {
            if (cat == null) return null;
            var bic = (BuiltInCategory)cat.Id.Value;
            return Enum.IsDefined(typeof(BuiltInCategory), bic) ? bic.ToString() : null;
        }

        public static Category ResolveCategory(Document doc, string categoryKey)
        {
            if (doc == null || string.IsNullOrWhiteSpace(categoryKey))
                return null;
            if (!Enum.TryParse<BuiltInCategory>(categoryKey.Trim(), ignoreCase: true, out var bic))
                return null;
            if (bic == BuiltInCategory.INVALID || !Enum.IsDefined(typeof(BuiltInCategory), bic))
                return null;
            try
            {
                var cat = Category.GetCategory(doc, bic);
                return (cat != null && cat.AllowsBoundParameters) ? cat : null;
            }
            catch
            {
                return null;
            }
        }

        public bool TryResolveNameForGuidLookup(string keyName, object rawValue, out string fallbackDisplayName)
        {
            fallbackDisplayName = null;
            if (File == null)
                return false;
            if (File.TryResolve(keyName, rawValue, out var def))
            {
                fallbackDisplayName = def.Name;
                return true;
            }
            return false;
        }
    }

    internal static partial class BimBuilder
    {
        internal static DoubleParameterKind ClassifyDoubleParameterKind(Parameter param)
        {
            ForgeTypeId dt = null;
            try { dt = param?.Definition?.GetDataType(); } catch { }
            if (dt == null)
                return DoubleParameterKind.Number;

            if (dt.Equals(SpecTypeId.Length) ||
                dt.Equals(SpecTypeId.SectionDimension) ||
                dt.Equals(SpecTypeId.PipeSize) ||
                dt.Equals(SpecTypeId.DuctSize))
                return DoubleParameterKind.Length;
            if (dt.Equals(SpecTypeId.Area))
                return DoubleParameterKind.Area;
            if (dt.Equals(SpecTypeId.Volume))
                return DoubleParameterKind.Volume;
            if (dt.Equals(SpecTypeId.Angle))
                return DoubleParameterKind.Angle;
            if (dt.Equals(SpecTypeId.Slope))
                return DoubleParameterKind.Slope;
            return DoubleParameterKind.Number;
        }

        internal static bool IsYesNoParameter(Parameter param)
        {
            if (param == null || param.StorageType != StorageType.Integer)
                return false;
            try
            {
                var dt = param.Definition?.GetDataType();
                return dt != null && dt.Equals(SpecTypeId.Boolean.YesNo);
            }
            catch
            {
                return false;
            }
        }

        private static IEnumerable<(string Name, object Value, bool IsInstance)> EnumerateRequestedElementParameters(
            Dictionary<string, object> el,
            bool applyAnnotations)
        {
            if (el == null)
                yield break;

            if (el.TryGetValue("type_parameters", out var tpObj) && tpObj is Dictionary<string, object> tpMap)
            {
                foreach (var kv in tpMap)
                {
                    if (kv.Value != null)
                        yield return (kv.Key, kv.Value, false);
                }
            }

            if (el.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> pMap)
            {
                foreach (var kv in pMap)
                {
                    if (kv.Value != null)
                        yield return (kv.Key, kv.Value, true);
                }
            }

            if (applyAnnotations && el.TryGetValue("annotations", out var aObj) && aObj is IList<object> annList)
            {
                foreach (var item in annList)
                {
                    if (item is Dictionary<string, object> ann &&
                        ann.TryGetValue("write_parameters", out var wpObj) &&
                        wpObj is Dictionary<string, object> wpMap)
                    {
                        foreach (var kv in wpMap)
                        {
                            if (kv.Value != null)
                                yield return (kv.Key, kv.Value, true);
                        }
                    }
                }
            }
        }

        internal static Dictionary<string, object> ExtractProjectInfoParameters(
            Dictionary<string, object> ir,
            IList<string> onlyPatterns)
        {
            if (onlyPatterns != null && onlyPatterns.Count > 0)
                return null;
            if (ir == null || !ir.TryGetValue("project_info", out var piObj) || !(piObj is Dictionary<string, object> piDict))
                return null;
            if (!piDict.TryGetValue("parameters", out var pObj) || !(pObj is Dictionary<string, object> pMap) || pMap.Count == 0)
                return null;
            return pMap;
        }

        internal static BindingPlanResult PlanSharedParametersForIr(
            Document doc,
            Dictionary<string, object> ir,
            IList<Dictionary<string, object>> elements,
            SharedParamSession session,
            Dictionary<string, TrackRecord> tracked,
            bool applyAnnotations,
            IList<string> onlyPatterns,
            List<FamilySymbol> cachedSymbols = null)
        {
            if (session?.File == null)
                return new BindingPlanResult();

            var famDefCats = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            if (ir != null && ir.TryGetValue("family_definitions", out var fObj) && fObj is IList<object> fList)
            {
                foreach (var fd in fList.OfType<Dictionary<string, object>>())
                {
                    string cat = JsonCodec.GetString(fd, "category")?.Trim();
                    if (string.IsNullOrEmpty(cat) || !cat.StartsWith("OST_", StringComparison.OrdinalIgnoreCase))
                        continue;
                    string fk = JsonCodec.GetString(fd, "key")?.Trim();
                    string fn = JsonCodec.GetString(fd, "name")?.Trim();
                    if (!string.IsNullOrEmpty(fk) && !famDefCats.ContainsKey(fk)) famDefCats[fk] = cat;
                    if (!string.IsNullOrEmpty(fn) && !famDefCats.ContainsKey(fn)) famDefCats[fn] = cat;
                }
            }

            Dictionary<string, string> loadedSymCatByFamType = null;
            Dictionary<string, string> loadedSymCatByFam = null;
            string LookupLoadedSymbolCategory(string famName, string typeName)
            {
                if (loadedSymCatByFamType == null)
                {
                    loadedSymCatByFamType = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                    loadedSymCatByFam = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                    var syms = cachedSymbols ?? new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();
                    foreach (var s in syms)
                    {
                        if (s == null || !s.IsValidObject || s.Category == null) continue;
                        var ck = SharedParamSession.CategoryToKey(s.Category);
                        if (string.IsNullOrEmpty(ck)) continue;
                        string ftKey = (s.FamilyName ?? string.Empty) + "|" + (s.Name ?? string.Empty);
                        if (!loadedSymCatByFamType.ContainsKey(ftKey)) loadedSymCatByFamType[ftKey] = ck;
                        if (!string.IsNullOrEmpty(s.FamilyName) && !loadedSymCatByFam.ContainsKey(s.FamilyName))
                            loadedSymCatByFam[s.FamilyName] = ck;
                    }
                }
                if (!string.IsNullOrEmpty(famName) && !string.IsNullOrEmpty(typeName) &&
                    loadedSymCatByFamType.TryGetValue(famName + "|" + typeName, out var c1))
                    return c1;
                if (!string.IsNullOrEmpty(famName) && loadedSymCatByFam.TryGetValue(famName, out var c2))
                    return c2;
                return null;
            }

            var requests = new List<RequestedParamBinding>();
            var dedupe = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddReq(SharedParamDefinition def, bool isInstance, string catKey)
            {
                if (def == null || string.IsNullOrEmpty(catKey))
                    return;
                var cat = SharedParamSession.ResolveCategory(doc, catKey);
                if (cat == null)
                    return;
                string dk = def.Name + "|" + (isInstance ? "I" : "T") + "|" + catKey;
                if (!dedupe.Add(dk))
                    return;
                requests.Add(new RequestedParamBinding
                {
                    ParameterName = def.Name,
                    Guid = def.Guid,
                    DataType = def.DataType,
                    IsInstance = isInstance,
                    CategoryKey = catKey
                });
            }

            var projInfoParams = ExtractProjectInfoParameters(ir, onlyPatterns);
            if (projInfoParams != null && doc?.ProjectInformation != null)
            {
                var projInfo = doc.ProjectInformation;
                foreach (var kv in projInfoParams)
                {
                    if (kv.Value == null) continue;
                    if (!session.File.TryResolve(kv.Key, kv.Value, out var spDef)) continue;
                    if (ResolveProjectInfoParameter(projInfo, kv.Key, kv.Value, session, out _) != null
                        && !SharedParamBindingPlanner.IsBoundWithOtherGuid(session.ExistingBindings, spDef.Name, spDef.Guid))
                        continue;
                    AddReq(spDef, isInstance: true, SharedParamBindingPlanner.ProjectInformationCategory);
                }
            }

            var basicWallTypeNames = new HashSet<string>(
                new FilteredElementCollector(doc)
                    .OfClass(typeof(WallType))
                    .Cast<WallType>()
                    .Where(t => t.Kind == WallKind.Basic && !string.IsNullOrWhiteSpace(t.Name))
                    .Select(t => t.Name.Trim()),
                StringComparer.OrdinalIgnoreCase);
            var wallTypeDefaultPanelByName = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            if (ir != null && ir.TryGetValue("system_types", out var stObj) && stObj is IList<object> stList)
            {
                foreach (var st in stList.OfType<Dictionary<string, object>>())
                {
                    if (!string.Equals(JsonCodec.GetString(st, "kind")?.Trim(), "wall", StringComparison.OrdinalIgnoreCase))
                        continue;
                    string wn = JsonCodec.GetString(st, "name")?.Trim();
                    if (string.IsNullOrEmpty(wn))
                        continue;
                    var stCw = JsonCodec.FindObject(st, "curtain");
                    if (stCw == null)
                    {
                        basicWallTypeNames.Add(wn);
                    }
                    else
                    {
                        string defPanel = JsonCodec.GetString(stCw, "panel")?.Trim();
                        if (!string.IsNullOrEmpty(defPanel))
                            wallTypeDefaultPanelByName[wn] = defPanel;
                    }
                }
            }

            var claimedCellsByWall = CollectCurtainInsertCellsByWall(elements);

            if (elements != null)
            {
                foreach (var el in elements)
                {
                    string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                    Element liveElem = null;
                    if (tracked != null && tracked.TryGetValue(syncKey, out var tr) && tr?.Element != null && tr.Element.IsValidObject)
                        liveElem = tr.Element;

                    string catKey = liveElem?.Category != null
                        ? SharedParamSession.CategoryToKey(liveElem.Category)
                        : IrCategoryResolver.InferCategoryKey(el, famDefCats, LookupLoadedSymbolCategory);
                    if (string.IsNullOrEmpty(catKey))
                        continue;

                    Element liveType = null;
                    bool resolvedLiveType = false;

                    foreach (var (pName, pVal, isInstance) in EnumerateRequestedElementParameters(el, applyAnnotations))
                    {
                        if (!session.File.TryResolve(pName, pVal, out var spDef))
                            continue;

                        // If element is already live and already has this parameter, no binding needed.
                        if (liveElem != null)
                        {
                            Element target = liveElem;
                            if (!isInstance)
                            {
                                if (!resolvedLiveType)
                                {
                                    var tid = liveElem.GetTypeId();
                                    liveType = (tid != null && tid != ElementId.InvalidElementId) ? doc.GetElement(tid) : null;
                                    resolvedLiveType = true;
                                }
                                target = liveType;
                            }
                            // A binding with another GUID still goes to the planner, which warns about it once.
                            if (target != null
                                && ResolveElementParameter(target, pName, pVal, session) != null
                                && !SharedParamBindingPlanner.IsBoundWithOtherGuid(session.ExistingBindings, spDef.Name, spDef.Guid))
                                continue;
                        }
                        else if (!string.IsNullOrEmpty(ResolveEnglishFallbackBuiltInName(pName)))
                        {
                            continue;
                        }

                        AddReq(spDef, isInstance, catKey);
                    }

                    var mullionParams = GetCurtainMullionParameters(el);
                    bool hasMullionParams = mullionParams != null && mullionParams.Count > 0;
                    bool hasPanelParams = HasAnyCurtainPanelParameters(el);
                    if (!hasMullionParams && !hasPanelParams)
                        continue;

                    string reqWallType = JsonCodec.GetString(el, "type_name")?.Trim();
                    string defaultPanelName = (!string.IsNullOrEmpty(reqWallType) &&
                        wallTypeDefaultPanelByName.TryGetValue(reqWallType, out var dp))
                        ? dp
                        : null;

                    if (liveElem is Wall liveCurtainWall && liveCurtainWall.CurtainGrid != null)
                    {
                        if (hasMullionParams)
                        {
                            var liveMullions = GetCurtainWallMullionElements(liveCurtainWall);
                            foreach (var kv in mullionParams)
                            {
                                if (kv.Value == null || !session.File.TryResolve(kv.Key, kv.Value, out var spDef))
                                    continue;
                                if (liveMullions.Count == 0)
                                {
                                    if (string.IsNullOrEmpty(ResolveEnglishFallbackBuiltInName(kv.Key)))
                                        AddReq(spDef, isInstance: true, "OST_CurtainWallMullions");
                                    continue;
                                }
                                bool guidMismatch = SharedParamBindingPlanner.IsBoundWithOtherGuid(session.ExistingBindings, spDef.Name, spDef.Guid);
                                foreach (var m in liveMullions)
                                {
                                    if (guidMismatch || ResolveElementParameter(m, kv.Key, kv.Value, session) == null)
                                    {
                                        string mCat = SharedParamSession.CategoryToKey(m.Category) ?? "OST_CurtainWallMullions";
                                        AddReq(spDef, isInstance: true, mCat);
                                    }
                                }
                            }
                        }

                        if (hasPanelParams)
                        {
                            claimedCellsByWall.TryGetValue(syncKey, out var claimedCells);
                            var livePanels = GetCurtainWallPanelsExcludingOwn(liveCurtainWall, syncKey, claimedCells);
                            if (livePanels.Count == 0)
                            {
                                foreach (var (pName, pVal, partCatKey) in EnumerateCurtainPartSharedParamRequests(el, basicWallTypeNames, defaultPanelName))
                                {
                                    if (partCatKey == "OST_CurtainWallMullions")
                                        continue;
                                    if (!session.File.TryResolve(pName, pVal, out var spDef))
                                        continue;
                                    if (!string.IsNullOrEmpty(ResolveEnglishFallbackBuiltInName(pName)))
                                        continue;
                                    AddReq(spDef, isInstance: true, partCatKey);
                                }
                            }
                            else
                            {
                                foreach (var p in livePanels)
                                {
                                    string pTypeName = GetCurtainPanelTypeName(p);
                                    var effective = GetEffectiveCurtainPanelParameters(el, pTypeName);
                                    string pCat = SharedParamSession.CategoryToKey(p.Category) ?? "OST_CurtainWallPanels";
                                    foreach (var kv in effective)
                                    {
                                        if (kv.Value == null || !session.File.TryResolve(kv.Key, kv.Value, out var spDef))
                                            continue;
                                        if (SharedParamBindingPlanner.IsBoundWithOtherGuid(session.ExistingBindings, spDef.Name, spDef.Guid) ||
                                            ResolveElementParameter(p, kv.Key, kv.Value, session) == null)
                                        {
                                            AddReq(spDef, isInstance: true, pCat);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    else
                    {
                        foreach (var (pName, pVal, partCatKey) in EnumerateCurtainPartSharedParamRequests(el, basicWallTypeNames, defaultPanelName))
                        {
                            if (!session.File.TryResolve(pName, pVal, out var spDef))
                                continue;
                            if (!string.IsNullOrEmpty(ResolveEnglishFallbackBuiltInName(pName)))
                                continue;
                            AddReq(spDef, isInstance: true, partCatKey);
                        }
                    }
                }
            }

            var plan = SharedParamBindingPlanner.Plan(session.ExistingBindings, requests);
            session.LastPlan = plan;
            return plan;
        }

        internal static void ExecuteSharedParameterBindings(
            Document doc,
            SharedParamSession session,
            BindingPlanResult plan,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null || session?.File == null || plan == null)
                return;

            foreach (var w in plan.Warnings)
            {
                string ck = JsonCodec.GetString(w, "code", string.Empty) + "|" + JsonCodec.GetString(w, "parameter", string.Empty);
                if (session.EmittedConflictKeys.Add(ck))
                    warnings?.Add(w);
            }

            if (plan.Actions.Count == 0)
                return;

            bool needOpenSpf = plan.Actions.Any(a => !a.ReuseExistingDocDefinition && !a.AlreadyBoundInDoc);
            var extDefsByGuid = new Dictionary<Guid, ExternalDefinition>();
            var extDefsByName = new Dictionary<string, ExternalDefinition>(StringComparer.OrdinalIgnoreCase);

            var app = doc.Application;
            string prevSpf = null;
            string tempUtf16Copy = null;
            bool openedSpf = false;

            try
            {
                if (needOpenSpf)
                {
                    prevSpf = app.SharedParametersFilename;
                    string pathForRevit = PrepareSharedParamPathForRevit(session.File.SourcePath, out tempUtf16Copy);
                    app.SharedParametersFilename = pathForRevit;
                    openedSpf = true;
                    var defFile = app.OpenSharedParameterFile();
                    if (defFile == null)
                    {
                        warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["code"] = "SHARED_PARAM_OPEN_FAILED",
                            ["message"] = $"Revit could not open shared parameter file '{session.File.SourcePath}'."
                        });
                        return;
                    }

                    foreach (DefinitionGroup grp in defFile.Groups)
                    {
                        if (grp == null) continue;
                        foreach (Definition def in grp.Definitions)
                        {
                            if (def is ExternalDefinition ed)
                            {
                                if (!extDefsByGuid.ContainsKey(ed.GUID))
                                    extDefsByGuid[ed.GUID] = ed;
                                if (!string.IsNullOrEmpty(ed.Name) && !extDefsByName.ContainsKey(ed.Name))
                                    extDefsByName[ed.Name] = ed;
                            }
                        }
                    }
                }

                bool anyMutated = false;
                var bindingMap = doc.ParameterBindings;

                foreach (var act in plan.Actions)
                {
                    var catSet = app.Create.NewCategorySet();
                    var boundCategoryKeys = new List<string>();
                    foreach (var catKey in act.AllCategoriesAfter)
                    {
                        var cat = SharedParamSession.ResolveCategory(doc, catKey);
                        if (cat != null && catSet.Insert(cat))
                            boundCategoryKeys.Add(catKey);
                    }
                    if (catSet.IsEmpty)
                        continue;

                    ElementBinding binding = act.IsInstance
                        ? (ElementBinding)app.Create.NewInstanceBinding(catSet)
                        : (ElementBinding)app.Create.NewTypeBinding(catSet);

                    Definition targetDef;
                    ForgeTypeId groupTypeId = GroupTypeId.Data;

                    if (act.AlreadyBoundInDoc && session.ExistingDefinitions.TryGetValue(act.Name, out var existingDef))
                    {
                        targetDef = existingDef;
                        if (session.ExistingGroups.TryGetValue(act.Name, out var eg) && eg != null && !eg.Empty())
                            groupTypeId = eg;
                    }
                    else
                    {
                        if (!extDefsByGuid.TryGetValue(act.Guid, out var ed) && !extDefsByName.TryGetValue(act.Name, out ed))
                        {
                            warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "shared_params",
                                ["severity"] = "warning",
                                ["parameter"] = act.Name,
                                ["message"] = $"Shared parameter '{act.Name}' ({act.Guid}) was not returned by Revit OpenSharedParameterFile."
                            });
                            continue;
                        }
                        targetDef = ed;
                    }

                    bool ok;
                    try
                    {
                        ok = act.AlreadyBoundInDoc
                            ? bindingMap.ReInsert(targetDef, binding, groupTypeId)
                            : bindingMap.Insert(targetDef, binding, groupTypeId);
                        if (!ok && !act.AlreadyBoundInDoc)
                            ok = bindingMap.ReInsert(targetDef, binding, groupTypeId);
                    }
                    catch (Exception ex)
                    {
                        warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["parameter"] = act.Name,
                            ["message"] = $"Failed binding shared parameter '{act.Name}': {ex.Message}"
                        });
                        continue;
                    }

                    if (!ok)
                    {
                        warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shared_params",
                            ["severity"] = "warning",
                            ["parameter"] = act.Name,
                            ["message"] = $"Revit rejected binding shared parameter '{act.Name}' ({(act.IsInstance ? "instance" : "type")}) to [{string.Join(", ", act.CategoriesToAdd)}]."
                        });
                        continue;
                    }

                    anyMutated = true;
                    session.ExecutedBindings.Add(act);
                    if (!session.NewlyBoundByParam.TryGetValue(act.Name, out var newlyCats))
                    {
                        newlyCats = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                        session.NewlyBoundByParam[act.Name] = newlyCats;
                    }
                    foreach (var ck in act.CategoriesToAdd)
                        newlyCats.Add(ck);
                }

                if (anyMutated)
                {
                    doc.Regenerate();
                    session.ScanDocumentBindings(doc);
                }
            }
            finally
            {
                if (openedSpf)
                {
                    try { app.SharedParametersFilename = prevSpf ?? string.Empty; } catch { }
                }
                if (!string.IsNullOrEmpty(tempUtf16Copy))
                {
                    try { if (File.Exists(tempUtf16Copy)) File.Delete(tempUtf16Copy); } catch { }
                }
            }
        }

        private static string PrepareSharedParamPathForRevit(string sourcePath, out string tempUtf16Copy)
        {
            tempUtf16Copy = null;
            var bytes = File.ReadAllBytes(sourcePath);
            if (bytes.Length >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE)
                return sourcePath;

            // Revit's native SPF parser can misread UTF-8 Cyrillic on non-UTF-8 Windows locales;
            // transcode to a temporary UTF-16 LE with BOM copy and remove it in finally.
            string text = SharedParameterFile.DecodeBytes(bytes) ?? File.ReadAllText(sourcePath, Encoding.UTF8);
            tempUtf16Copy = Path.Combine(Path.GetTempPath(), "bimmux_spf_utf16_" + Guid.NewGuid().ToString("N") + ".txt");
            File.WriteAllText(tempUtf16Copy, text, new UnicodeEncoding(bigEndian: false, byteOrderMark: true));
            return tempUtf16Copy;
        }

        internal static void EnsureSharedParameterBoundForLiveElement(
            BimBuildContext b,
            Element targetElem,
            bool isInstance,
            string paramName,
            object rawValue)
        {
            if (b?.SharedParams?.File == null || targetElem?.Category == null)
                return;
            if (!b.SharedParams.File.TryResolve(paramName, rawValue, out var spDef))
                return;

            string catKey = SharedParamSession.CategoryToKey(targetElem.Category);
            if (string.IsNullOrEmpty(catKey))
                return;

            // Fast cache check: if already bound to this category or opposite binding kind, nothing to do.
            if (b.SharedParams.ExistingBindings.TryGetValue(spDef.Name, out var existing))
            {
                if (existing.IsInstance != isInstance || existing.Categories.Contains(catKey))
                    return;
            }

            var singleReq = new List<RequestedParamBinding>
            {
                new RequestedParamBinding
                {
                    ParameterName = spDef.Name,
                    Guid = spDef.Guid,
                    DataType = spDef.DataType,
                    IsInstance = isInstance,
                    CategoryKey = catKey
                }
            };
            var plan = SharedParamBindingPlanner.Plan(b.SharedParams.ExistingBindings, singleReq);
            ExecuteSharedParameterBindings(b.Doc, b.SharedParams, plan, b.Warnings);
        }

        private static bool TargetNeedsSharedParamUpdate(
            Element target,
            string catKey,
            string pName,
            object pVal,
            bool isInstance,
            SharedParamSession session,
            BindingPlanResult plan,
            double docUnitsToFeet)
        {
            if (target == null || pVal == null || session?.File == null)
                return false;
            if (!session.File.TryResolve(pName, pVal, out var spDef))
                return false;

            var param = ResolveElementParameter(target, pName, pVal, session);
            bool willBeBound = false;
            if (param == null && !string.IsNullOrEmpty(catKey))
            {
                if (plan != null &&
                    plan.EffectiveIsInstanceByName.TryGetValue(spDef.Name, out bool effInst) &&
                    effInst == isInstance &&
                    plan.EffectiveCategoriesByName.TryGetValue(spDef.Name, out var effCats) &&
                    effCats.Contains(catKey))
                {
                    willBeBound = true;
                }
            }
            else if (param != null && !param.IsReadOnly)
            {
                // Guard against endless updates when value is invalid for a numeric/yesno param.
                ParameterValueConverter.UnwrapValueAndUnit(pVal, out var effVal, out var unit);
                if (effVal == null)
                    return false;
                if (param.StorageType == StorageType.Double &&
                    !ParameterValueConverter.TryConvertDoubleToRevitInternal(effVal, unit, ClassifyDoubleParameterKind(param), docUnitsToFeet, out _, out _))
                    return false;
                if (param.StorageType == StorageType.Integer)
                {
                    if (IsYesNoParameter(param) && !ParameterValueConverter.TryConvertYesNo(effVal, out _, out _))
                        return false;
                    if (!IsYesNoParameter(param) && !ParameterValueConverter.TryConvertInteger(effVal, out _, out _))
                        return false;
                }
            }

            // In Apply, upfront pre-binding may have just bound the parameter on this element before the loop.
            bool justBoundThisRun = !string.IsNullOrEmpty(catKey) &&
                session.NewlyBoundByParam.TryGetValue(spDef.Name, out var newlyCats) &&
                newlyCats.Contains(catKey) &&
                session.ExistingBindings.TryGetValue(spDef.Name, out var curBind) &&
                curBind.IsInstance == isInstance;

            bool isStr = param != null && param.StorageType == StorageType.String;
            string curStr = isStr ? param.AsString() : null;

            return ParameterValueConverter.IsEmptyOrMissingNeedsUpdate(
                paramExists: param != null && !justBoundThisRun,
                paramIsReadOnly: param != null && param.IsReadOnly,
                paramHasValue: param != null && param.HasValue,
                isStringParam: isStr,
                currentStringValue: curStr,
                requestedRawValue: pVal,
                willBeBoundToTarget: willBeBound || justBoundThisRun);
        }

        internal static bool NeedsSharedParamMetadataUpdate(
            Document doc,
            Element elem,
            Dictionary<string, object> el,
            bool applyAnnotations,
            SharedParamSession session,
            BindingPlanResult plan,
            double docUnitsToFeet,
            Dictionary<string, HashSet<(int Column, int Row)>> claimedCellsByWall = null)
        {
            if (session?.File == null || elem == null || elem.Category == null)
                return false;

            string catKey = SharedParamSession.CategoryToKey(elem.Category);
            Element typeElem = null;
            bool resolvedType = false;

            foreach (var (pName, pVal, isInstance) in EnumerateRequestedElementParameters(el, applyAnnotations))
            {
                Element target = elem;
                if (!isInstance)
                {
                    if (!resolvedType)
                    {
                        var tid = elem.GetTypeId();
                        typeElem = (tid != null && tid != ElementId.InvalidElementId) ? doc.GetElement(tid) : null;
                        resolvedType = true;
                    }
                    target = typeElem;
                }
                if (TargetNeedsSharedParamUpdate(target, catKey, pName, pVal, isInstance, session, plan, docUnitsToFeet))
                    return true;
            }

            if (elem is Wall curtainWall && curtainWall.CurtainGrid != null)
            {
                var mullionParams = GetCurtainMullionParameters(el);
                if (mullionParams != null && mullionParams.Count > 0)
                {
                    foreach (var m in GetCurtainWallMullionElements(curtainWall))
                    {
                        string mCat = SharedParamSession.CategoryToKey(m.Category);
                        foreach (var kv in mullionParams)
                        {
                            if (TargetNeedsSharedParamUpdate(m, mCat, kv.Key, kv.Value, isInstance: true, session, plan, docUnitsToFeet))
                                return true;
                        }
                    }
                }

                if (HasAnyCurtainPanelParameters(el))
                {
                    string syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                    HashSet<(int Column, int Row)> claimedCells = null;
                    if (claimedCellsByWall != null && !string.IsNullOrEmpty(syncKey))
                        claimedCellsByWall.TryGetValue(syncKey, out claimedCells);

                    foreach (var p in GetCurtainWallPanelsExcludingOwn(curtainWall, syncKey, claimedCells))
                    {
                        string pCat = SharedParamSession.CategoryToKey(p.Category);
                        var effective = GetEffectiveCurtainPanelParameters(el, GetCurtainPanelTypeName(p));
                        foreach (var kv in effective)
                        {
                            if (TargetNeedsSharedParamUpdate(p, pCat, kv.Key, kv.Value, isInstance: true, session, plan, docUnitsToFeet))
                                return true;
                        }
                    }
                }
            }

            return false;
        }

        internal static bool ParameterAlreadyMatchesDesiredValue(
            Parameter param,
            object rawValue,
            double docUnitsToFeet)
        {
            if (param == null)
                return false;
            ParameterValueConverter.UnwrapValueAndUnit(rawValue, out var effVal, out var explicitUnit);
            if (effVal == null)
                return true;

            switch (param.StorageType)
            {
                case StorageType.String:
                    if (!ParameterValueConverter.TryFormatForStringParameter(effVal, out string desiredStr, out _))
                        return false;
                    return string.Equals(param.AsString() ?? string.Empty, desiredStr ?? string.Empty, StringComparison.Ordinal);

                case StorageType.Integer:
                    if (!param.HasValue)
                        return false;
                    if (IsYesNoParameter(param))
                        return ParameterValueConverter.TryConvertYesNo(effVal, out int desiredBool, out _) && param.AsInteger() == desiredBool;
                    return ParameterValueConverter.TryConvertInteger(effVal, out int desiredInt, out _) && param.AsInteger() == desiredInt;

                case StorageType.Double:
                    if (!param.HasValue)
                        return false;
                    if (!ParameterValueConverter.TryConvertDoubleToRevitInternal(effVal, explicitUnit, ClassifyDoubleParameterKind(param), docUnitsToFeet, out double desiredDbl, out _))
                        return false;
                    return Math.Abs(param.AsDouble() - desiredDbl) <= 1e-6;

                case StorageType.ElementId:
                    if (!param.HasValue)
                        return false;
                    if (effVal is long lId)
                        return param.AsElementId().Value == lId;
                    if (ParameterValueConverter.TryConvertInteger(effVal, out int desiredId, out _))
                        return param.AsElementId().Value == desiredId;
                    return false;

                default:
                    return false;
            }
        }

        /// <summary>
        /// Compile-time verified <c>BuiltInParameter</c> enum names for <c>ProjectInformation</c>.
        /// Using <c>nameof(BuiltInParameter.*)</c> checks every enum member against <c>RevitAPI.dll</c>
        /// at build time across Revit 2024/2025/2026 while emitting pure string literals with zero
        /// runtime <c>RevitAPI.dll</c> dependency for headless unit tests.
        /// </summary>
        internal static readonly string[] CompileTimeVerifiedProjectInfoBuiltInParameterNames =
        {
            nameof(BuiltInParameter.PROJECT_NAME),
            nameof(BuiltInParameter.PROJECT_NUMBER),
            nameof(BuiltInParameter.PROJECT_STATUS),
            nameof(BuiltInParameter.PROJECT_ISSUE_DATE),
            nameof(BuiltInParameter.CLIENT_NAME),
            nameof(BuiltInParameter.PROJECT_ADDRESS),
            nameof(BuiltInParameter.PROJECT_BUILDING_NAME),
            nameof(BuiltInParameter.PROJECT_AUTHOR),
            nameof(BuiltInParameter.PROJECT_ORGANIZATION_NAME),
            nameof(BuiltInParameter.PROJECT_ORGANIZATION_DESCRIPTION)
        };

        /// <summary>
        /// Pure-managed parameter lookup pipeline for <c>ProjectInformation</c>:
        /// 1. Explicit <c>bip:</c> or <c>guid:</c> selector always wins.
        /// 2. Language-independent <see cref="ViewCoordProjector.ResolveProjectInfoBuiltInParameterName"/>
        ///    via <paramref name="lookupByBuiltInName"/> (sets <paramref name="effectiveParamKey"/> to
        ///    <c>"bip:&lt;NAME&gt;"</c> so downstream <c>TrySetParameter</c> writes by <c>BuiltInParameter</c>).
        /// 3. Standard <see cref="ResolveParameterWithStrategies{T}"/> fallback (display name / shared param).
        /// </summary>
        internal static T ResolveProjectInfoParameterWithStrategies<T>(
            string name,
            object value,
            Func<string, T> lookupByBuiltInName,
            Func<Guid, T> lookupByGuid,
            Func<string, T> lookupByDisplayName,
            out string effectiveParamKey) where T : class
        {
            effectiveParamKey = name;

            if (!TryExtractBuiltInParameterName(name, value, out _) &&
                !TryExtractParameterGuid(name, value, out _))
            {
                string projBipName = ViewCoordProjector.ResolveProjectInfoBuiltInParameterName(name);
                if (!string.IsNullOrEmpty(projBipName))
                {
                    var byProjBip = lookupByBuiltInName?.Invoke(projBipName);
                    if (byProjBip != null)
                    {
                        effectiveParamKey = "bip:" + projBipName;
                        return byProjBip;
                    }
                }
            }

            return ResolveParameterWithStrategies(
                name,
                value,
                lookupByBuiltInName,
                lookupByGuid,
                lookupByDisplayName);
        }

        internal static Parameter ResolveProjectInfoParameter(
            Element projInfo,
            string name,
            object value,
            SharedParamSession session,
            out string effectiveParamKey)
        {
            effectiveParamKey = name;
            if (projInfo == null)
                return null;

            if (!TryExtractBuiltInParameterName(name, value, out _) &&
                !TryExtractParameterGuid(name, value, out _))
            {
                string projBipName = ViewCoordProjector.ResolveProjectInfoBuiltInParameterName(name);
                if (!string.IsNullOrEmpty(projBipName))
                {
                    var bipParam = TryGetBuiltInParameter(projInfo, projBipName);
                    if (bipParam != null)
                    {
                        effectiveParamKey = "bip:" + projBipName;
                        return bipParam;
                    }
                }
            }

            return ResolveElementParameter(projInfo, name, value, session);
        }

        internal static Dictionary<string, object> PlanProjectInfo(
            Document doc,
            CoordContext ctx,
            Dictionary<string, object> ir,
            IList<string> onlyPatterns,
            SharedParamSession session,
            BindingPlanResult bindingPlan)
        {
            var pMap = ExtractProjectInfoParameters(ir, onlyPatterns);
            if (pMap == null || doc?.ProjectInformation == null)
                return null;

            var projInfo = doc.ProjectInformation;
            double docUnitsToFeet = ctx.ToFeet(1.0);
            var changed = new List<string>();

            foreach (var kv in pMap)
            {
                if (kv.Value == null) continue;
                var param = ResolveProjectInfoParameter(projInfo, kv.Key, kv.Value, session, out _);
                if (param == null)
                {
                    if (session?.File != null &&
                        session.File.TryResolve(kv.Key, kv.Value, out var spDef) &&
                        bindingPlan != null &&
                        bindingPlan.EffectiveIsInstanceByName.TryGetValue(spDef.Name, out bool effInst) &&
                        effInst &&
                        bindingPlan.EffectiveCategoriesByName.TryGetValue(spDef.Name, out var effCats) &&
                        effCats.Contains(SharedParamBindingPlanner.ProjectInformationCategory))
                    {
                        changed.Add(kv.Key);
                    }
                    continue;
                }
                if (param.IsReadOnly)
                    continue;
                if (!ParameterAlreadyMatchesDesiredValue(param, kv.Value, docUnitsToFeet))
                    changed.Add(kv.Key);
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["action"] = changed.Count > 0 ? "update" : "noop",
                ["changed_parameters"] = changed.Cast<object>().ToList(),
                ["total"] = pMap.Count
            };
        }

        internal static Dictionary<string, object> ApplyProjectInfo(
            BimBuildContext b,
            Dictionary<string, object> ir,
            IList<string> onlyPatterns)
        {
            var pMap = ExtractProjectInfoParameters(ir, onlyPatterns);
            if (pMap == null || b?.Doc?.ProjectInformation == null)
                return null;

            var projInfo = b.Doc.ProjectInformation;
            double docUnitsToFeet = b.Ctx.ToFeet(1.0);
            int updatedCount = 0;
            int unchangedCount = 0;

            foreach (var kv in pMap)
            {
                if (kv.Value == null) continue;
                var existingParam = ResolveProjectInfoParameter(
                    projInfo, kv.Key, kv.Value, b.SharedParams, out string effectiveKey);
                if (existingParam != null && !existingParam.IsReadOnly &&
                    ParameterAlreadyMatchesDesiredValue(existingParam, kv.Value, docUnitsToFeet))
                {
                    unchangedCount++;
                    continue;
                }

                if (TrySetParameter(b, projInfo, effectiveKey, kv.Value, "project_info", isInstance: true))
                    updatedCount++;
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["action"] = updatedCount > 0 ? "updated" : "noop",
                ["updated"] = updatedCount,
                ["unchanged"] = unchangedCount,
                ["total"] = pMap.Count
            };
        }
    }
}
