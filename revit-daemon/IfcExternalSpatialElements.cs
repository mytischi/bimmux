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

        private static readonly HashSet<string> PredefinedTypes = new HashSet<string>(StringComparer.Ordinal)
        {
            "EXTERNAL", "EXTERNAL_EARTH", "EXTERNAL_WATER", "EXTERNAL_FIRE", "USERDEFINED", "NOTDEFINED"
        };

        // Latin-1 keeps every byte of the file, whatever its real encoding is.
        private static readonly Encoding Bytes = Encoding.GetEncoding(28591);
        private static readonly Regex Statement = new Regex(@"^(#\d+)\s*=\s*(\w+)\s*\((.*)\)\s*;\s*$", RegexOptions.CultureInvariant);
        private static readonly Regex Reference = new Regex(@"#\d+", RegexOptions.CultureInvariant);

        /// <param name="predefinedTypeByTag">Revit element id (the IFC Tag) and its predefined type, which may be null.</param>
        /// <returns>Number of restored elements.</returns>
        internal static int Restore(string ifcPath, IDictionary<string, string> predefinedTypeByTag)
        {
            if (predefinedTypeByTag == null || predefinedTypeByTag.Count == 0)
                return 0;

            var replacements = new Dictionary<string, string>(StringComparer.Ordinal);
            var relations = new List<Match>();
            foreach (string line in File.ReadLines(ifcPath, Bytes))
            {
                // IfcExternalSpatialElement does not exist before IFC4.
                if (line.StartsWith("FILE_SCHEMA", StringComparison.OrdinalIgnoreCase) &&
                    line.IndexOf("IFC4", StringComparison.OrdinalIgnoreCase) < 0)
                    return 0;

                bool isProxy = line.IndexOf(Proxy + "(", StringComparison.Ordinal) >= 0;
                if (!isProxy && line.IndexOf("IFCRELDEFINESBYTYPE(", StringComparison.Ordinal) < 0 &&
                    line.IndexOf("IFCRELASSOCIATESMATERIAL(", StringComparison.Ordinal) < 0)
                    continue;
                var m = Statement.Match(line);
                if (!m.Success)
                    continue;
                if (!isProxy)
                {
                    relations.Add(m);
                    continue;
                }

                var args = SplitArguments(m.Groups[3].Value);
                if (m.Groups[2].Value != Proxy || args.Count != 9 ||
                    !predefinedTypeByTag.TryGetValue(args[7].Trim().Trim('\''), out string predefined))
                    continue;
                // The first seven attributes are the same; Tag and PredefinedType become LongName and PredefinedType.
                predefined = (predefined ?? string.Empty).Trim().ToUpperInvariant();
                if (!PredefinedTypes.Contains(predefined))
                    predefined = "NOTDEFINED";
                replacements[m.Groups[1].Value] =
                    $"{m.Groups[1].Value}={ClassName.ToUpperInvariant()}({string.Join(",", args.Take(7))},$,.{predefined}.);";
            }

            if (replacements.Count == 0)
                return 0;
            int restored = replacements.Count;

            // A spatial element has neither a proxy type nor a material: take it out of these relations.
            var orphanTypes = new HashSet<string>(StringComparer.Ordinal);
            foreach (var rel in relations)
            {
                var args = SplitArguments(rel.Groups[3].Value);
                if (args.Count != 6)
                    continue;
                var related = Reference.Matches(args[4]).Cast<Match>().Select(r => r.Value).ToList();
                var kept = related.Where(r => !replacements.ContainsKey(r)).ToList();
                if (kept.Count == related.Count)
                    continue;
                string id = rel.Groups[1].Value;
                if (kept.Count == 0)
                {
                    replacements[id] = null;
                    if (rel.Groups[2].Value == "IFCRELDEFINESBYTYPE")
                        orphanTypes.Add(args[5].Trim());
                    continue;
                }
                args[4] = "(" + string.Join(",", kept) + ")";
                replacements[id] = $"{id}={rel.Groups[2].Value}({string.Join(",", args)});";
            }

            if (orphanTypes.Count > 0)
            {
                foreach (string line in File.ReadLines(ifcPath, Bytes))
                {
                    string own = StatementId(line);
                    if (own != null && replacements.TryGetValue(own, out string text) && text == null)
                        continue;
                    foreach (Match r in Reference.Matches(line))
                    {
                        if (r.Value != own)
                            orphanTypes.Remove(r.Value);
                    }
                    if (orphanTypes.Count == 0)
                        break;
                }
                foreach (string type in orphanTypes)
                    replacements[type] = null;
            }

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
            return restored;
        }

        /// <summary>
        /// While Revit treats a site boundary as a proxy, it also takes the property sets of the proxy class.
        /// Gives the proxy class every property that the mapping defines for IfcExternalSpatialElement.
        /// Returns the same text when there is nothing to add.
        /// </summary>
        internal static string MapPropertySetsToProxies(string mapping)
        {
            const string proxyClass = "IfcBuildingElementProxy";
            var lines = (mapping ?? string.Empty).Split('\n').ToList();
            // Set header: "PropertySet:", name, I or T, comma-separated classes.
            string[] Header(string line)
            {
                var cells = line.TrimEnd('\r').Split('\t');
                return cells.Length >= 4 && cells[0].Trim().Equals("PropertySet:", StringComparison.OrdinalIgnoreCase) ? cells : null;
            }
            bool Has(string[] header, string ifcClass) => header[3].Split(',')
                .Any(c => c.Trim().Equals(ifcClass, StringComparison.OrdinalIgnoreCase));
            bool SameSet(string[] a, string[] b) => a[1].Trim() == b[1].Trim() && a[2].Trim() == b[2].Trim();
            List<string> Properties(int header) => lines.Skip(header + 1).TakeWhile(l => Header(l) == null)
                .Where(l => l.StartsWith("\t", StringComparison.Ordinal) && l.Trim().Length > 0).ToList();
            string PropertyName(string line) => line.Trim().Split('\t')[0].Trim();

            bool changed = false;
            for (int i = 0; i < lines.Count; i++)
            {
                var own = Header(lines[i]);
                if (own == null || !Has(own, ClassName) || Has(own, proxyClass))
                    continue;
                int proxy = lines.FindIndex(l => Header(l) is string[] h && Has(h, proxyClass) && SameSet(h, own));
                if (proxy < 0)
                {
                    string cr = lines[i].EndsWith("\r", StringComparison.Ordinal) ? "\r" : string.Empty;
                    own[3] = own[3].TrimEnd() + "," + proxyClass;
                    lines[i] = string.Join("\t", own) + cr;
                    changed = true;
                    continue;
                }
                var known = new HashSet<string>(Properties(proxy).Select(PropertyName), StringComparer.Ordinal);
                var missing = Properties(i).Where(l => !known.Contains(PropertyName(l))).ToList();
                if (missing.Count == 0)
                    continue;
                lines.InsertRange(proxy + 1, missing);
                if (proxy < i)
                    i += missing.Count;
                changed = true;
            }
            return changed ? string.Join("\n", lines) : mapping;
        }

        /// <summary>Writes the extended mapping next to the export and returns its path, or null when the original is enough.</summary>
        internal static string WriteMappingForProxies(string mappingPath, string directory)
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
            string mapped = MapPropertySetsToProxies(text);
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
