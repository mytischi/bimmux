using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Revit writes elements of class IfcExternalSpatialElement (site boundaries) as IfcBuildingElementProxy
    /// when it exports the IFC4 Reference View. This restores the class in the exported file.
    /// </summary>
    internal static class IfcExternalSpatialElements
    {
        internal const string ClassName = "IfcExternalSpatialElement";
        private const string Proxy = "IFCBUILDINGELEMENTPROXY";
        private const string PropertySet = "IFCPROPERTYSET";
        private const string SetRelation = "IFCRELDEFINESBYPROPERTIES";
        private const string TypeRelation = "IFCRELDEFINESBYTYPE";
        private const string MaterialRelation = "IFCRELASSOCIATESMATERIAL";
        internal const string TemporaryPrefix = "bimmux_boundary_";

        /// <summary>IfcExternalSpatialElement and its supertypes: a set mapped to any of them belongs to the boundary.</summary>
        private static readonly HashSet<string> BoundaryClasses = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            ClassName, "IfcExternalSpatialStructureElement", "IfcSpatialElement", "IfcProduct", "IfcObject"
        };

        private static readonly HashSet<string> PredefinedTypes = new HashSet<string>(StringComparer.Ordinal)
        {
            "EXTERNAL", "EXTERNAL_EARTH", "EXTERNAL_WATER", "EXTERNAL_FIRE", "USERDEFINED", "NOTDEFINED"
        };

        // Latin-1 keeps every byte of the file, whatever its real encoding is.
        private static readonly Encoding Bytes = Encoding.GetEncoding(28591);
        private static readonly Regex Statement = new Regex(@"^(#\d+)\s*=\s*(\w+)\s*\((.*)\)\s*;\s*$", RegexOptions.CultureInvariant);
        private static readonly Regex Reference = new Regex(@"#\d+", RegexOptions.CultureInvariant);

        /// <summary>
        /// Restores the class of the listed elements and gives them the sets written under a temporary name
        /// (see <see cref="MapBoundarySets"/>). All other elements keep exactly what Revit wrote for them.
        /// </summary>
        /// <param name="predefinedTypeByTag">Revit element id (the IFC Tag) and its predefined type, which may be null.</param>
        /// <param name="userSetNames">Sets of the user mapping. A restored element loses those it got as a proxy.</param>
        /// <returns>Number of restored elements.</returns>
        internal static int Restore(
            string ifcPath,
            IDictionary<string, string> predefinedTypeByTag,
            ICollection<string> userSetNames = null)
        {
            if (predefinedTypeByTag == null || predefinedTypeByTag.Count == 0)
                return 0;

            var restored = new HashSet<string>(StringComparer.Ordinal);
            var replacements = new Dictionary<string, string>(StringComparer.Ordinal); // null deletes the statement
            var temporarySets = new Dictionary<string, List<string>>(StringComparer.Ordinal);
            bool hasClass = true;
            foreach (string line in File.ReadLines(ifcPath, Bytes))
            {
                // IfcExternalSpatialElement does not exist before IFC4.
                if (line.StartsWith("FILE_SCHEMA", StringComparison.OrdinalIgnoreCase) &&
                    line.IndexOf("IFC4", StringComparison.OrdinalIgnoreCase) < 0)
                    hasClass = false;

                if (line.IndexOf("('", StringComparison.Ordinal) < 0)
                    continue;
                if (line.IndexOf(TemporaryPrefix, StringComparison.Ordinal) >= 0 && Parse(line, PropertySet, 5) is Match set)
                {
                    temporarySets[set.Groups[1].Value] = SplitArguments(set.Groups[3].Value);
                    continue;
                }
                if (!hasClass || line.IndexOf(Proxy + "(", StringComparison.Ordinal) < 0 || !(Parse(line, Proxy, 9) is Match m))
                    continue;
                var args = SplitArguments(m.Groups[3].Value);
                if (!predefinedTypeByTag.TryGetValue(args[7].Trim().Trim('\''), out string predefined))
                    continue;
                // The first seven attributes are the same; Tag and PredefinedType become LongName and PredefinedType.
                predefined = (predefined ?? string.Empty).Trim().ToUpperInvariant();
                if (!PredefinedTypes.Contains(predefined))
                    predefined = "NOTDEFINED";
                string id = m.Groups[1].Value;
                restored.Add(id);
                replacements[id] =
                    $"{id}={ClassName.ToUpperInvariant()}({string.Join(",", args.Take(7))},$,.{predefined}.);";
            }
            if (restored.Count == 0 && temporarySets.Count == 0)
                return 0;

            // Statements that may be left without users, with the statements they refer to.
            var orphans = new Dictionary<string, List<string>>(StringComparer.Ordinal);
            // Takes the elements for which `leaves` is true out of the relation; an empty relation is deleted.
            void Detach(Match relation, List<string> args, Func<string, bool> leaves, List<string> usedByTarget)
            {
                var related = References(args[4]);
                var kept = related.Where(r => !leaves(r)).ToList();
                if (kept.Count == related.Count)
                    return;
                string id = relation.Groups[1].Value;
                if (kept.Count > 0)
                {
                    args[4] = "(" + string.Join(",", kept) + ")";
                    replacements[id] = $"{id}={relation.Groups[2].Value}({string.Join(",", args)});";
                    return;
                }
                replacements[id] = null;
                if (usedByTarget != null)
                    orphans[args[5].Trim()] = usedByTarget;
            }

            var usedSets = new HashSet<string>(StringComparer.Ordinal);
            var setRelations = new List<Match>();
            foreach (string line in File.ReadLines(ifcPath, Bytes))
            {
                bool isSetRelation = line.IndexOf(SetRelation + "(", StringComparison.Ordinal) >= 0;
                bool isTypeRelation = line.IndexOf(TypeRelation + "(", StringComparison.Ordinal) >= 0;
                if (!isSetRelation && !isTypeRelation && line.IndexOf(MaterialRelation + "(", StringComparison.Ordinal) < 0)
                    continue;
                if (!(Parse(line, null, 6) is Match m))
                    continue;
                var args = SplitArguments(m.Groups[3].Value);
                if (!isSetRelation)
                {
                    // A spatial element has neither a proxy type nor a material.
                    Detach(m, args, restored.Contains, isTypeRelation ? new List<string>() : null);
                }
                else if (temporarySets.TryGetValue(args[5].Trim(), out var set))
                {
                    if (References(args[4]).Any(restored.Contains))
                        usedSets.Add(args[5].Trim());
                    Detach(m, args, r => !restored.Contains(r), References(set[4]));
                }
                else if (userSetNames != null && References(args[4]).Any(restored.Contains))
                {
                    setRelations.Add(m);
                }
            }

            foreach (var set in temporarySets)
            {
                set.Value[2] = set.Value[2].Replace(TemporaryPrefix, string.Empty);
                if (usedSets.Contains(set.Key))
                    replacements[set.Key] = $"{set.Key}={PropertySet}({string.Join(",", set.Value)});";
                else
                    orphans[set.Key] = References(set.Value[4]);
            }

            if (setRelations.Count > 0)
            {
                var proxySets = setRelations.ToLookup(m => SplitArguments(m.Groups[3].Value)[5].Trim());
                foreach (string line in File.ReadLines(ifcPath, Bytes))
                {
                    string id = StatementId(line);
                    if (id == null || !proxySets.Contains(id) || !(Parse(line, PropertySet, 5) is Match set))
                        continue;
                    var args = SplitArguments(set.Groups[3].Value);
                    string name = IfcExportConfig.DecodeStepString(args[2].Trim().Trim('\''));
                    if (!userSetNames.Contains(Encoding.UTF8.GetString(Bytes.GetBytes(name))) && !userSetNames.Contains(name))
                        continue;
                    foreach (var relation in proxySets[id])
                        Detach(relation, SplitArguments(relation.Groups[3].Value), restored.Contains, References(args[4]));
                }
            }
            DeleteUnused(ifcPath, orphans, replacements);

            string temp = ifcPath + ".tmp";
            using (var writer = new StreamWriter(temp, false, Bytes))
            {
                writer.NewLine = UsesCrLf(ifcPath) ? "\r\n" : "\n";
                foreach (string line in File.ReadLines(ifcPath, Bytes))
                {
                    string id = StatementId(line);
                    if (id == null || !replacements.TryGetValue(id, out string text))
                        writer.WriteLine(line);
                    else if (text != null)
                        writer.WriteLine(text);
                }
            }
            File.Delete(ifcPath);
            File.Move(temp, ifcPath);
            return restored.Count;
        }

        /// <summary>Deletes the statements nobody refers to any more, then the properties that only they used.</summary>
        private static void DeleteUnused(
            string ifcPath,
            Dictionary<string, List<string>> orphans,
            Dictionary<string, string> replacements)
        {
            while (orphans.Count > 0)
            {
                foreach (string line in File.ReadLines(ifcPath, Bytes))
                {
                    string own = StatementId(line), text = line;
                    if (own != null && replacements.TryGetValue(own, out string changed))
                        text = changed;
                    if (text == null)
                        continue;
                    foreach (Match r in Reference.Matches(text))
                    {
                        if (r.Value != own)
                            orphans.Remove(r.Value);
                    }
                    if (orphans.Count == 0)
                        return;
                }
                var next = new Dictionary<string, List<string>>(StringComparer.Ordinal);
                foreach (var orphan in orphans)
                {
                    replacements[orphan.Key] = null;
                    foreach (string property in orphan.Value)
                        next[property] = new List<string>();
                }
                orphans = next;
            }
        }

        /// <summary>The statement when it has this class (any class for null) and number of attributes, otherwise null.</summary>
        private static Match Parse(string line, string ifcClass, int attributes)
        {
            var m = Statement.Match(line);
            return m.Success && (ifcClass == null || m.Groups[2].Value == ifcClass) &&
                SplitArguments(m.Groups[3].Value).Count == attributes ? m : null;
        }

        private static List<string> References(string text) =>
            Reference.Matches(text).Cast<Match>().Select(r => r.Value).ToList();

        /// <summary>
        /// Revit gives a site boundary only the property sets of the proxy class. Adds the sets that the user mapping
        /// defines for the boundary to the proxy class under a temporary name; <see cref="Restore"/> then leaves them
        /// on the boundary only and gives them their real name. The user's own sets do not change.
        /// Returns the same text when there is nothing to add.
        /// </summary>
        internal static string MapBoundarySets(string mapping)
        {
            var sets = new List<(string Name, List<string> Properties)>();
            List<string> current = null;
            foreach (string raw in (mapping ?? string.Empty).Split('\n'))
            {
                string line = raw.TrimEnd('\r');
                if (line.TrimStart('\uFEFF', ' ').StartsWith("PropertySet:", StringComparison.OrdinalIgnoreCase))
                {
                    // Set header: "PropertySet:", name, I(nstance) or T(ype), comma-separated classes.
                    // Sets of a type are not needed: a spatial element has no type.
                    var cells = line.Split('\t');
                    current = null;
                    if (cells.Length < 4 || cells[2].Trim().Equals("T", StringComparison.OrdinalIgnoreCase) ||
                        !cells[3].Split(',').Any(c => BoundaryClasses.Contains(c.Trim())))
                        continue;
                    string name = cells[1].Trim();
                    current = sets.FirstOrDefault(s => s.Name == name).Properties;
                    if (current == null)
                        sets.Add((name, current = new List<string>()));
                }
                else if (current != null && line.StartsWith("\t", StringComparison.Ordinal) && line.Trim().Length > 0)
                {
                    string property = line.Trim().Split('\t')[0].Trim();
                    if (current.All(l => l.Trim().Split('\t')[0].Trim() != property))
                        current.Add(line);
                }
            }

            var added = new StringBuilder();
            foreach (var set in sets.Where(s => s.Properties.Count > 0))
            {
                added.Append("\r\nPropertySet:\t").Append(TemporaryPrefix).Append(set.Name).Append("\tI\tIfcBuildingElementProxy\r\n");
                foreach (string property in set.Properties)
                    added.Append(property).Append("\r\n");
            }
            return added.Length == 0 ? mapping : mapping + added;
        }

        /// <summary>
        /// Writes the extended mapping next to the export and returns its path, or null when the original is enough.
        /// </summary>
        internal static string WriteBoundaryMapping(string mappingPath, string directory)
        {
            if (string.IsNullOrWhiteSpace(mappingPath) || !File.Exists(mappingPath))
                return null;
            string text;
            Encoding encoding;
            using (var reader = new StreamReader(mappingPath, new UTF8Encoding(false), detectEncodingFromByteOrderMarks: true))
            {
                text = reader.ReadToEnd();
                encoding = reader.CurrentEncoding;
            }
            string mapped = MapBoundarySets(text);
            if (string.Equals(mapped, text, StringComparison.Ordinal))
                return null;
            string path = Path.Combine(directory, "property_sets.txt");
            File.WriteAllText(path, mapped, encoding);
            return path;
        }

        private static string StatementId(string line)
        {
            if (line.Length == 0 || line[0] != '#')
                return null;
            int end = 1;
            while (end < line.Length && line[end] >= '0' && line[end] <= '9')
                end++;
            return line.Substring(0, end);
        }

        private static bool UsesCrLf(string path)
        {
            using (var reader = new StreamReader(path, Bytes))
            {
                int previous = -1, c;
                while ((c = reader.Read()) >= 0)
                {
                    if (c == '\n')
                        return previous == '\r';
                    previous = c;
                }
            }
            return false;
        }

        /// <summary>Splits STEP attributes at top-level commas; strings and nested lists stay whole.</summary>
        internal static List<string> SplitArguments(string text)
        {
            var result = new List<string>();
            int depth = 0, start = 0;
            bool quoted = false;
            for (int i = 0; i < text.Length; i++)
            {
                char c = text[i];
                if (c == '\'')
                    quoted = !quoted;
                else if (quoted)
                    continue;
                else if (c == '(')
                    depth++;
                else if (c == ')')
                    depth--;
                else if (c == ',' && depth == 0)
                {
                    result.Add(text.Substring(start, i - start));
                    start = i + 1;
                }
            }
            result.Add(text.Substring(start));
            return result;
        }
    }
}
