using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using Autodesk.Revit.DB;

namespace Bimpipe.RevitDaemon
{
    /// <summary>
    /// BatchExporter selection, filtering (<c>where</c>), natural sorting, paper size detection,
    /// template token expansion, folder routing, and Cyrillic/GOST transliteration.
    /// </summary>
    internal static partial class BatchExporter
    {
        private sealed class CandidateItem
        {
            public Document SourceDoc { get; set; }
            public string LinkName { get; set; }
            public View View { get; set; }
            public ViewSheet Sheet => View as ViewSheet;
            public ViewSchedule Schedule => View as ViewSchedule;
            public double WidthMm { get; set; }
            public double HeightMm { get; set; }
            public string PaperLabel { get; set; }
            public string Orientation { get; set; }
            public FamilyInstance TitleBlock { get; set; }
        }

        private static readonly Regex TokenRx = new Regex(@"\{([^{}]+)\}", RegexOptions.Compiled);
        private static readonly Regex NatChunkRx = new Regex(@"(\d+|\D+)", RegexOptions.Compiled);

        private static readonly Dictionary<char, string> TranslitMap = new Dictionary<char, string>
        {
            ['А'] = "A", ['Б'] = "B", ['В'] = "V", ['Г'] = "G", ['Д'] = "D", ['Е'] = "E", ['Ё'] = "Yo",
            ['Ж'] = "Zh", ['З'] = "Z", ['И'] = "I", ['Й'] = "Y", ['К'] = "K", ['Л'] = "L", ['М'] = "M",
            ['Н'] = "N", ['О'] = "O", ['П'] = "P", ['Р'] = "R", ['С'] = "S", ['Т'] = "T", ['У'] = "U",
            ['Ф'] = "F", ['Х'] = "Kh", ['Ц'] = "Ts", ['Ч'] = "Ch", ['Ш'] = "Sh", ['Щ'] = "Shch",
            ['Ъ'] = "", ['Ы'] = "Y", ['Ь'] = "", ['Э'] = "E", ['Ю'] = "Yu", ['Я'] = "Ya",
            ['а'] = "a", ['б'] = "b", ['в'] = "v", ['г'] = "g", ['д'] = "d", ['е'] = "e", ['ё'] = "yo",
            ['ж'] = "zh", ['з'] = "z", ['и'] = "i", ['й'] = "y", ['к'] = "k", ['л'] = "l", ['м'] = "m",
            ['н'] = "n", ['о'] = "o", ['п'] = "p", ['р'] = "r", ['с'] = "s", ['т'] = "t", ['у'] = "u",
            ['ф'] = "f", ['х'] = "kh", ['ц'] = "ts", ['ч'] = "ch", ['ш'] = "sh", ['щ'] = "shch",
            ['ъ'] = "", ['ы'] = "y", ['ь'] = "", ['э'] = "e", ['ю'] = "yu", ['я'] = "ya"
        };

        private static List<CandidateItem> CollectCandidates(
            Document hostDoc,
            string kind,
            string viewSetName,
            HashSet<long> explicitIds,
            bool includeLinks,
            List<Dictionary<string, object>> warnings)
        {
            var items = new List<CandidateItem>();
            CollectFromDoc(hostDoc, null, kind, viewSetName, explicitIds, items, warnings);

            if (includeLinks)
            {
                foreach (RevitLinkInstance link in new FilteredElementCollector(hostDoc).OfClass(typeof(RevitLinkInstance)))
                {
                    var linkDoc = link.GetLinkDocument();
                    if (linkDoc == null) continue;
                    CollectFromDoc(linkDoc, linkDoc.Title ?? link.Name, kind, viewSetName, new HashSet<long>(), items, warnings);
                }
            }
            return items;
        }

        private static void CollectFromDoc(
            Document doc,
            string linkName,
            string kind,
            string viewSetName,
            HashSet<long> explicitIds,
            List<CandidateItem> target,
            List<Dictionary<string, object>> warnings)
        {
            HashSet<long> allowedSetIds = null;
            if (!string.IsNullOrWhiteSpace(viewSetName))
            {
                var vss = new FilteredElementCollector(doc)
                    .OfClass(typeof(ViewSheetSet))
                    .Cast<ViewSheetSet>()
                    .FirstOrDefault(s => string.Equals(s.Name, viewSetName, StringComparison.OrdinalIgnoreCase));

                if (vss == null)
                {
                    if (linkName == null)
                        AddWarn(warnings, "view_set", $"ViewSheetSet '{viewSetName}' was not found in '{doc.Title}'.");
                    return;
                }

                allowedSetIds = new HashSet<long>();
                foreach (View v in vss.Views)
                    allowedSetIds.Add(v.Id.Value);
            }

            foreach (View v in new FilteredElementCollector(doc).OfClass(typeof(View)))
            {
                if (v == null || v.IsTemplate) continue;
                if (allowedSetIds != null && !allowedSetIds.Contains(v.Id.Value)) continue;
                if (explicitIds.Count > 0 && !explicitIds.Contains(v.Id.Value)) continue;

                bool isSheet = v is ViewSheet;
                bool isSched = v is ViewSchedule vs && !vs.IsTitleblockRevisionSchedule && !vs.IsInternalKeynoteSchedule;

                if (kind == "sheets" && !isSheet) continue;
                if (kind == "schedules" && !isSched) continue;
                if (kind == "3d" && (isSheet || isSched || v.ViewType != ViewType.ThreeD || !v.CanBePrinted)) continue;
                if (kind == "views" && (isSheet || isSched || !v.CanBePrinted)) continue;
                if (kind == "all" && !isSheet && !isSched && !v.CanBePrinted) continue;

                target.Add(BuildCandidate(doc, v, linkName));
            }
        }

        private static CandidateItem BuildCandidate(Document doc, View v, string linkName)
        {
            var c = new CandidateItem
            {
                SourceDoc = doc,
                LinkName = linkName,
                View = v,
                PaperLabel = "Auto",
                Orientation = "Landscape"
            };

            if (v is ViewSheet sh)
            {
                var tb = new FilteredElementCollector(doc, sh.Id)
                    .OfCategory(BuiltInCategory.OST_TitleBlocks)
                    .WhereElementIsNotElementType()
                    .FirstOrDefault() as FamilyInstance;
                c.TitleBlock = tb;

                if (tb != null)
                {
                    double wFt = tb.get_Parameter(BuiltInParameter.SHEET_WIDTH)?.AsDouble() ?? 0.0;
                    double hFt = tb.get_Parameter(BuiltInParameter.SHEET_HEIGHT)?.AsDouble() ?? 0.0;
                    if (wFt > 0.05 && hFt > 0.05)
                    {
                        c.WidthMm = UnitUtils.ConvertFromInternalUnits(wFt, UnitTypeId.Millimeters);
                        c.HeightMm = UnitUtils.ConvertFromInternalUnits(hFt, UnitTypeId.Millimeters);
                        c.PaperLabel = IdentifyPaperLabel(c.WidthMm, c.HeightMm);
                        c.Orientation = c.WidthMm >= c.HeightMm ? "Landscape" : "Portrait";
                    }
                }
            }

            return c;
        }

        private static string IdentifyPaperLabel(double wMm, double hMm)
        {
            double lo = Math.Min(wMm, hMm);
            double hi = Math.Max(wMm, hMm);
            const double tol = 14.0;

            bool Near(double a, double b) => Math.Abs(a - b) <= tol;

            if (Near(lo, 210) && Near(hi, 297)) return "A4";
            if (Near(lo, 297) && Near(hi, 420)) return "A3";
            if (Near(lo, 420) && Near(hi, 594)) return "A2";
            if (Near(lo, 594) && Near(hi, 841)) return "A1";
            if (Near(lo, 841) && Near(hi, 1189)) return "A0";

            // GOST multi-sheet formats (A4x3..9, A3x3..7, A2x3..5, A1x3..4, A0x2..3)
            var gostBases = new[]
            {
                ("A4", 297.0, 210.0),
                ("A3", 420.0, 297.0),
                ("A2", 594.0, 420.0),
                ("A1", 841.0, 594.0),
                ("A0", 1189.0, 841.0)
            };
            foreach (var (name, shortSide, step) in gostBases)
            {
                if (Near(lo, shortSide))
                {
                    int mult = (int)Math.Round(hi / step);
                    if (mult >= 2 && mult <= 9 && Near(hi, mult * step))
                        return $"{name}x{mult}";
                }
            }

            return $"{Math.Round(wMm)}x{Math.Round(hMm)}mm";
        }

        private static View FindViewForModelExport(Document doc, string viewName)
        {
            if (string.IsNullOrWhiteSpace(viewName))
                return null;
            return new FilteredElementCollector(doc)
                .OfClass(typeof(View))
                .Cast<View>()
                .FirstOrDefault(v => !v.IsTemplate && string.Equals(v.Name, viewName, StringComparison.OrdinalIgnoreCase));
        }

        private static string ExpandTemplate(
            CandidateItem item,
            string template,
            string formatLabel,
            DateTime now,
            HashSet<string> missingTokens,
            bool translit,
            bool sanitize)
        {
            string expanded = TokenRx.Replace(template ?? string.Empty, m =>
            {
                string key = m.Groups[1].Value.Trim();
                string val = ResolveTokenValue(item, key, formatLabel, now, out bool found);
                if (!found)
                    missingTokens.Add(key);
                return val ?? string.Empty;
            });
            return SanitizeFileName(expanded, translit, sanitize);
        }

        private static string ExpandGlobalTokens(string template, Document doc, DateTime now)
        {
            return TokenRx.Replace(template ?? string.Empty, m =>
            {
                string key = m.Groups[1].Value.Trim();
                if (TryResolveDateOrDocToken(doc, key, string.Empty, now, out string val))
                    return val;
                if (doc?.ProjectInformation != null && TryReadElementParam(doc.ProjectInformation, key, out string pval))
                    return pval;
                return string.Empty;
            });
        }

        private static string ExpandGlobalFolder(string folderBy, Document doc, string fmtUpper, DateTime now, bool translit, bool sanitize)
        {
            if (string.IsNullOrWhiteSpace(folderBy)) return string.Empty;
            var parts = folderBy.Replace('\\', '/').Split(new[] { '/' }, StringSplitOptions.RemoveEmptyEntries);
            var clean = new List<string>();
            foreach (var part in parts)
            {
                string val = TokenRx.Replace(part, m =>
                {
                    string key = m.Groups[1].Value.Trim();
                    if (TryResolveDateOrDocToken(doc, key, fmtUpper, now, out string v)) return v;
                    if (doc?.ProjectInformation != null && TryReadElementParam(doc.ProjectInformation, key, out string pv)) return pv;
                    return string.Empty;
                });
                val = SanitizeFileName(val, translit, sanitize);
                if (!string.IsNullOrWhiteSpace(val)) clean.Add(val);
            }
            return clean.Count > 0 ? Path.Combine(clean.ToArray()) : string.Empty;
        }

        private static bool TryResolveDateOrDocToken(Document doc, string key, string formatLabel, DateTime now, out string val)
        {
            switch (key.ToLowerInvariant())
            {
                case "yyyy": val = now.ToString("yyyy", CultureInfo.InvariantCulture); return true;
                case "mm": val = now.ToString("MM", CultureInfo.InvariantCulture); return true;
                case "dd": val = now.ToString("dd", CultureInfo.InvariantCulture); return true;
                case "yyyy-mm-dd":
                case "date": val = now.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture); return true;
                case "hhmm": val = now.ToString("HHmm", CultureInfo.InvariantCulture); return true;
                case "format": val = formatLabel ?? string.Empty; return true;
                case "document":
                case "doc": val = doc?.Title ?? string.Empty; return true;
                case "project number":
                case "project_number": val = doc?.ProjectInformation?.Number ?? string.Empty; return true;
                case "project name":
                case "project_name": val = doc?.ProjectInformation?.Name ?? string.Empty; return true;
                case "building name":
                case "building_name": val = doc?.ProjectInformation?.BuildingName ?? string.Empty; return true;
                case "client name":
                case "client_name": val = doc?.ProjectInformation?.ClientName ?? string.Empty; return true;
                case "issue date":
                case "issue_date": val = doc?.ProjectInformation?.IssueDate ?? string.Empty; return true;
                case "project status":
                case "status": val = doc?.ProjectInformation?.Status ?? string.Empty; return true;
                case "author": val = doc?.ProjectInformation?.Author ?? string.Empty; return true;
                default: val = null; return false;
            }
        }

        private static string ResolveTokenValue(CandidateItem item, string key, string formatLabel, DateTime now, out bool found)
        {
            if (TryResolveDateOrDocToken(item.SourceDoc, key, formatLabel, now, out string gval))
            {
                found = true;
                return gval;
            }

            string k = key.Trim().ToLowerInvariant();
            var sh = item.Sheet;
            var v = item.View;

            switch (k)
            {
                case "sheet number":
                case "sheet_number":
                    found = sh != null;
                    return sh?.SheetNumber ?? string.Empty;
                case "sheet name":
                case "sheet_name":
                    found = sh != null;
                    return sh?.Name ?? string.Empty;
                case "current revision":
                case "revision":
                    found = sh != null;
                    return sh?.get_Parameter(BuiltInParameter.SHEET_CURRENT_REVISION)?.AsString() ?? string.Empty;
                case "current revision date":
                    found = sh != null;
                    return sh?.get_Parameter(BuiltInParameter.SHEET_CURRENT_REVISION_DATE)?.AsString() ?? string.Empty;
                case "appearsinsheetlist":
                case "appears in sheet list":
                    found = sh != null;
                    return sh != null ? (GetSheetAppearsInList(sh) ? "true" : "false") : "false";
                case "paper":
                case "paper_format":
                    found = true;
                    return item.PaperLabel;
                case "orientation":
                    found = true;
                    return item.Orientation;
                case "sheet width":
                    found = true;
                    return Math.Round(item.WidthMm).ToString(CultureInfo.InvariantCulture);
                case "sheet height":
                    found = true;
                    return Math.Round(item.HeightMm).ToString(CultureInfo.InvariantCulture);
                case "view name":
                case "view_name":
                case "name":
                    found = true;
                    return v.Name ?? string.Empty;
                case "view type":
                case "view_type":
                    found = true;
                    return v.ViewType.ToString();
                case "scale":
                    found = true;
                    return v.Scale.ToString(CultureInfo.InvariantCulture);
                case "level":
                    found = true;
                    return v.GenLevel?.Name ?? string.Empty;
                case "link":
                case "link_name":
                    found = true;
                    return item.LinkName ?? string.Empty;
            }

            if (TryReadElementParam(v, key, out string vVal))
            {
                found = true;
                return vVal;
            }
            if (item.TitleBlock != null && TryReadElementParam(item.TitleBlock, key, out string tbVal))
            {
                found = true;
                return tbVal;
            }
            if (item.SourceDoc?.ProjectInformation != null && TryReadElementParam(item.SourceDoc.ProjectInformation, key, out string pVal))
            {
                found = true;
                return pVal;
            }

            found = false;
            return string.Empty;
        }

        private static bool TryReadElementParam(Element el, string name, out string val)
        {
            val = string.Empty;
            if (el == null || string.IsNullOrWhiteSpace(name)) return false;
            var p = el.LookupParameter(name);
            if (p == null) return false;

            if (p.StorageType == StorageType.String)
                val = p.AsString() ?? string.Empty;
            else if (p.StorageType == StorageType.Integer && p.Definition?.GetDataType() == SpecTypeId.Boolean.YesNo)
                val = p.AsInteger() != 0 ? "true" : "false";
            else
                val = p.AsValueString() ?? string.Empty;
            return true;
        }

        private static bool GetSheetAppearsInList(ViewSheet sh)
        {
            var p = sh.get_Parameter(BuiltInParameter.SHEET_SCHEDULED);
            return p == null || p.AsInteger() != 0;
        }

        private static List<(string key, string op, string val)> ParseWhereRules(Dictionary<string, object> selectObj)
        {
            var rules = new List<(string, string, string)>();
            if (selectObj == null || !selectObj.TryGetValue("where", out var wObj) || wObj == null)
                return rules;

            if (wObj is Dictionary<string, object> map)
            {
                foreach (var kv in map)
                {
                    string v = Convert.ToString(kv.Value) ?? string.Empty;
                    if (kv.Value is bool bv) v = bv ? "true" : "false";
                    string op = (v.Contains("*") || v.Contains("?")) ? "~" : "=";
                    rules.Add((kv.Key.Trim(), op, v.Trim()));
                }
            }
            else if (wObj is IList<object> list)
            {
                foreach (var raw in list)
                {
                    string expr = Convert.ToString(raw);
                    if (string.IsNullOrWhiteSpace(expr)) continue;
                    int idxNe = expr.IndexOf("!=", StringComparison.Ordinal);
                    int idxTilde = expr.IndexOf('~');
                    int idxEq = expr.IndexOf('=');
                    if (idxNe > 0)
                        rules.Add((expr.Substring(0, idxNe).Trim(), "!=", expr.Substring(idxNe + 2).Trim()));
                    else if (idxTilde > 0 && (idxEq < 0 || idxTilde < idxEq))
                        rules.Add((expr.Substring(0, idxTilde).Trim(), "~", expr.Substring(idxTilde + 1).Trim()));
                    else if (idxEq > 0)
                    {
                        string rhs = expr.Substring(idxEq + 1).Trim();
                        rules.Add((expr.Substring(0, idxEq).Trim(), (rhs.Contains("*") || rhs.Contains("?")) ? "~" : "=", rhs));
                    }
                }
            }
            return rules;
        }

        private static bool MatchesAllWhere(CandidateItem item, List<(string key, string op, string val)> rules, DateTime now)
        {
            foreach (var (key, op, expected) in rules)
            {
                string actual = ResolveTokenValue(item, key, string.Empty, now, out _);
                if (op == "!=")
                {
                    if (string.Equals(actual, expected, StringComparison.OrdinalIgnoreCase)) return false;
                }
                else if (op == "~")
                {
                    if (!GuardPolicy.MatchesPattern(actual, expected)) return false;
                }
                else
                {
                    if (!string.Equals(actual, expected, StringComparison.OrdinalIgnoreCase)) return false;
                }
            }
            return true;
        }

        private static HashSet<long> ParseIdList(Dictionary<string, object> selectObj)
        {
            var set = new HashSet<long>();
            if (selectObj != null && selectObj.TryGetValue("ids", out var obj) && obj is IList<object> list)
            {
                foreach (var item in list)
                {
                    try { set.Add(Convert.ToInt64(item)); } catch { }
                }
            }
            return set;
        }

        internal static string SanitizeFileName(string raw, bool translit, bool sanitize)
        {
            if (string.IsNullOrWhiteSpace(raw)) return string.Empty;
            string s = raw.Trim();
            if (translit)
            {
                var sb = new StringBuilder(s.Length);
                foreach (char c in s)
                {
                    if (TranslitMap.TryGetValue(c, out string repl)) sb.Append(repl);
                    else sb.Append(c);
                }
                s = sb.ToString();
            }

            if (sanitize)
            {
                var invalid = Path.GetInvalidFileNameChars();
                var sb = new StringBuilder(s.Length);
                foreach (char c in s)
                {
                    if (invalid.Contains(c) || c == '/' || c == '\\') sb.Append('_');
                    else sb.Append(c);
                }
                s = Regex.Replace(sb.ToString(), @"[_\s]{2,}", "_");
                s = Regex.Replace(s, @"-{2,}", "-");
                s = s.Trim(' ', '.', '_', '-');
            }
            return s;
        }

        internal static int NaturalCompare(string a, string b)
        {
            var ca = NatChunkRx.Matches(a ?? string.Empty);
            var cb = NatChunkRx.Matches(b ?? string.Empty);
            int n = Math.Min(ca.Count, cb.Count);
            for (int i = 0; i < n; i++)
            {
                string sa = ca[i].Value;
                string sb = cb[i].Value;
                if (long.TryParse(sa, out long na) && long.TryParse(sb, out long nb))
                {
                    int cmp = na.CompareTo(nb);
                    if (cmp != 0) return cmp;
                }
                else
                {
                    int cmp = string.Compare(sa, sb, StringComparison.OrdinalIgnoreCase);
                    if (cmp != 0) return cmp;
                }
            }
            return ca.Count.CompareTo(cb.Count);
        }
    }
}
