using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using Autodesk.Revit.DB;

namespace Bimpipe.RevitDaemon
{
    /// <summary>
    /// ProSheets-class batch documentation exporter for Revit 2024/2026:
    /// PDF (native ExportPaperFormat.Default incl. GOST multi-sheet formats, separate + combined),
    /// DWG (predefined setups, MergedViews, auto .pcp cleanup), PNG/JPG/TIFF, Schedules CSV,
    /// IFC, NWC, parametric naming & folder routing, dry-run planning, SHA-256 manifest, and ZIP.
    /// Read-only safe (no model mutations; works even under bimpipe guard lock).
    /// </summary>
    internal static class BatchExporter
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

        public static Dictionary<string, object> BuildCatalog(Document doc, Dictionary<string, object> paramObj)
        {
            if (doc == null)
                throw new InvalidOperationException("No active Revit document is open.");

            int limit = JsonCodec.GetInt(paramObj, "limit", 300);

            var projInfo = new Dictionary<string, object>(StringComparer.Ordinal);
            if (doc.ProjectInformation != null)
            {
                var pi = doc.ProjectInformation;
                projInfo["project_number"] = pi.Number ?? string.Empty;
                projInfo["project_name"] = pi.Name ?? string.Empty;
                projInfo["building_name"] = pi.BuildingName ?? string.Empty;
                projInfo["client_name"] = pi.ClientName ?? string.Empty;
                projInfo["issue_date"] = pi.IssueDate ?? string.Empty;
                projInfo["status"] = pi.Status ?? string.Empty;
                projInfo["author"] = pi.Author ?? string.Empty;
            }

            var viewSets = new List<object>();
            foreach (ViewSheetSet vss in new FilteredElementCollector(doc).OfClass(typeof(ViewSheetSet)))
            {
                viewSets.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = vss.Id.Value,
                    ["name"] = vss.Name ?? string.Empty,
                    ["count"] = vss.Views != null ? vss.Views.Size : 0
                });
            }

            var dwgSetups = new List<string>();
            foreach (ExportDWGSettings s in new FilteredElementCollector(doc).OfClass(typeof(ExportDWGSettings)))
            {
                if (!string.IsNullOrEmpty(s.Name))
                    dwgSetups.Add(s.Name);
            }
            dwgSetups.Sort(StringComparer.OrdinalIgnoreCase);

            var sheets = new List<object>();
            var allSheets = new FilteredElementCollector(doc)
                .OfClass(typeof(ViewSheet))
                .Cast<ViewSheet>()
                .Where(s => !s.IsTemplate)
                .OrderBy(s => s.SheetNumber ?? string.Empty, Comparer<string>.Create(NaturalCompare))
                .ToList();

            foreach (var sh in allSheets.Take(limit))
            {
                var cand = BuildCandidate(doc, sh, null);
                sheets.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = sh.Id.Value,
                    ["number"] = sh.SheetNumber ?? string.Empty,
                    ["name"] = sh.Name ?? string.Empty,
                    ["appears_in_sheet_list"] = GetSheetAppearsInList(sh),
                    ["current_revision"] = sh.get_Parameter(BuiltInParameter.SHEET_CURRENT_REVISION)?.AsString() ?? string.Empty,
                    ["paper"] = cand.PaperLabel,
                    ["orientation"] = cand.Orientation,
                    ["width_mm"] = Math.Round(cand.WidthMm, 1),
                    ["height_mm"] = Math.Round(cand.HeightMm, 1)
                });
            }

            var views = new List<object>();
            var viewCountsByType = new Dictionary<string, int>(StringComparer.Ordinal);
            var schedules = new List<object>();

            foreach (View v in new FilteredElementCollector(doc).OfClass(typeof(View)))
            {
                if (v == null || v.IsTemplate || v is ViewSheet) continue;
                string vt = v.ViewType.ToString();
                if (!viewCountsByType.ContainsKey(vt)) viewCountsByType[vt] = 0;
                viewCountsByType[vt]++;

                if (v is ViewSchedule vs && !vs.IsTitleblockRevisionSchedule && !vs.IsInternalKeynoteSchedule)
                {
                    if (schedules.Count < limit)
                    {
                        schedules.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["id"] = vs.Id.Value,
                            ["name"] = vs.Name ?? string.Empty
                        });
                    }
                }
                else if (v.CanBePrinted && views.Count < limit)
                {
                    views.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = v.Id.Value,
                        ["name"] = v.Name ?? string.Empty,
                        ["type"] = vt,
                        ["scale"] = v.Scale
                    });
                }
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["path"] = doc.PathName ?? string.Empty,
                ["is_read_only"] = doc.IsReadOnly,
                ["project_info"] = projInfo,
                ["view_sheet_sets"] = viewSets,
                ["dwg_setups"] = dwgSetups,
                ["navisworks_exporter_available"] = OptionalFunctionalityUtils.IsNavisworksExporterAvailable(),
                ["sheets_count"] = allSheets.Count,
                ["sheets"] = sheets,
                ["schedules_count"] = schedules.Count,
                ["schedules"] = schedules,
                ["views_by_type"] = viewCountsByType,
                ["views"] = views
            };
        }

        public static Dictionary<string, object> Execute(
            Document doc,
            Dictionary<string, object> paramObj,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null)
                throw new InvalidOperationException("No active Revit document is open.");

            bool dryRun = JsonCodec.GetBool(paramObj, "dry_run", false);
            string rawOutDir = JsonCodec.GetString(paramObj, "out_dir", string.Empty);
            if (string.IsNullOrWhiteSpace(rawOutDir))
                throw new ArgumentException("'out_dir' is required for batch_export.");

            DateTime now = DateTime.Now;
            string outDir = Path.GetFullPath(ExpandGlobalTokens(rawOutDir, doc, now));

            var selectObj = JsonCodec.GetObject(paramObj, "select");
            var namingObj = JsonCodec.GetObject(paramObj, "naming");
            var formatsObj = JsonCodec.GetObject(paramObj, "formats");
            var postObj = JsonCodec.GetObject(paramObj, "post");

            string kind = (JsonCodec.GetString(selectObj, "kind", "sheets") ?? "sheets").Trim().ToLowerInvariant();
            string viewSetName = JsonCodec.GetString(selectObj, "view_set", string.Empty);
            bool includeLinks = JsonCodec.GetBool(selectObj, "include_links", false);
            string sortBy = JsonCodec.GetString(selectObj, "sort_by", kind == "sheets" ? "Sheet Number" : "View Name");
            var whereRules = ParseWhereRules(selectObj);
            var explicitIds = ParseIdList(selectObj);

            string defaultPattern = kind == "sheets" ? "{Sheet Number}_{Sheet Name}" : "{View Type}_{View Name}";
            string namePattern = JsonCodec.GetString(namingObj, "pattern", defaultPattern);
            if (string.IsNullOrWhiteSpace(namePattern)) namePattern = defaultPattern;
            string folderBy = JsonCodec.GetString(namingObj, "folder_by", "{Format}");
            bool translit = JsonCodec.GetBool(namingObj, "translit", false);
            bool sanitize = JsonCodec.GetBool(namingObj, "sanitize", true);

            // 1. Collect & filter candidates
            var candidates = CollectCandidates(doc, kind, viewSetName, explicitIds, includeLinks, warnings);
            var selected = new List<CandidateItem>();
            foreach (var c in candidates)
            {
                if (MatchesAllWhere(c, whereRules, now))
                    selected.Add(c);
            }

            // Natural sort
            selected.Sort((a, b) =>
            {
                string va = ResolveTokenValue(a, sortBy, string.Empty, now, out _);
                string vb = ResolveTokenValue(b, sortBy, string.Empty, now, out _);
                int cmp = NaturalCompare(va, vb);
                return cmp != 0 ? cmp : a.View.Id.Value.CompareTo(b.View.Id.Value);
            });

            // 2. Parse enabled formats
            var pdfCfg = JsonCodec.GetObject(formatsObj, "pdf");
            var dwgCfg = JsonCodec.GetObject(formatsObj, "dwg");
            var imgCfg = JsonCodec.GetObject(formatsObj, "img");
            if (imgCfg.Count == 0) imgCfg = JsonCodec.GetObject(formatsObj, "png");
            var csvCfg = JsonCodec.GetObject(formatsObj, "csv");
            var ifcCfg = JsonCodec.GetObject(formatsObj, "ifc");
            var nwcCfg = JsonCodec.GetObject(formatsObj, "nwc");

            bool pdfOn = JsonCodec.GetBool(pdfCfg, "enabled", false);
            bool dwgOn = JsonCodec.GetBool(dwgCfg, "enabled", false);
            bool imgOn = JsonCodec.GetBool(imgCfg, "enabled", false);
            bool csvOn = JsonCodec.GetBool(csvCfg, "enabled", false);
            bool ifcOn = JsonCodec.GetBool(ifcCfg, "enabled", false);
            bool nwcOn = JsonCodec.GetBool(nwcCfg, "enabled", false);

            var plannedFiles = new List<Dictionary<string, object>>();
            var exportedFiles = new List<Dictionary<string, object>>();
            var pathCollisions = new List<string>();
            var missingTokens = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var seenTargets = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            string BuildTargetPath(CandidateItem item, string fmtUpper, string ext, string customStem = null)
            {
                string stem = customStem != null
                    ? ExpandTemplate(item, customStem, fmtUpper, now, missingTokens, translit, sanitize)
                    : ExpandTemplate(item, namePattern, fmtUpper, now, missingTokens, translit, sanitize);
                if (string.IsNullOrWhiteSpace(stem))
                    stem = $"item_{item.View.Id.Value}";

                string subDir = string.Empty;
                if (!string.IsNullOrWhiteSpace(folderBy))
                {
                    var parts = folderBy.Replace('\\', '/').Split(new[] { '/' }, StringSplitOptions.RemoveEmptyEntries);
                    var cleanParts = new List<string>();
                    foreach (var part in parts)
                    {
                        var seg = ExpandTemplate(item, part, fmtUpper, now, missingTokens, translit, sanitize);
                        if (!string.IsNullOrWhiteSpace(seg))
                            cleanParts.Add(seg);
                    }
                    if (cleanParts.Count > 0)
                        subDir = Path.Combine(cleanParts.ToArray());
                }

                string dir = string.IsNullOrEmpty(subDir) ? outDir : Path.Combine(outDir, subDir);
                string full = Path.Combine(dir, stem + ext);
                if (!seenTargets.Add(full))
                {
                    pathCollisions.Add(full);
                    full = Path.Combine(dir, $"{stem}_{item.View.Id.Value}{ext}");
                    seenTargets.Add(full);
                }
                if (full.Length >= 250)
                    AddWarn(warnings, "path_length", $"Target path is {full.Length} chars (approaches Windows MAX_PATH=260 on Revit 2024 .NET 4.8): '{full}'");
                return full;
            }

            if (!dryRun)
                Directory.CreateDirectory(outDir);

            // 3. PDF export (separate and/or combined / combine_by)
            if (pdfOn)
            {
                bool separate = JsonCodec.GetBool(pdfCfg, "separate", true);
                bool combine = JsonCodec.GetBool(pdfCfg, "combine", false);
                string combineBy = JsonCodec.GetString(pdfCfg, "combine_by", string.Empty);
                string combineName = JsonCodec.GetString(pdfCfg, "combine_name", "{Document}_{YYYY-MM-DD}_Combined");
                var printable = selected.Where(c => c.View.CanBePrinted && !(c.View is ViewSchedule)).ToList();

                if (separate)
                {
                    foreach (var item in printable)
                    {
                        string dest = BuildTargetPath(item, "PDF", ".pdf");
                        plannedFiles.Add(MakePlanEntry("pdf", dest, item));
                        if (!dryRun)
                        {
                            try
                            {
                                var opts = BuildPdfOptions(pdfCfg, item.Sheet != null, combine: true, fileName: "out");
                                ExportSinglePdf(item.SourceDoc, item.View.Id, opts, dest);
                                exportedFiles.Add(MakeExportEntry("pdf", dest, item));
                            }
                            catch (Exception ex)
                            {
                                AddWarn(warnings, "pdf_export", $"PDF failed for '{item.View.Name}': {ex.Message}");
                            }
                        }
                    }
                }

                if (combine || !string.IsNullOrWhiteSpace(combineBy))
                {
                    var groups = new Dictionary<string, List<CandidateItem>>(StringComparer.OrdinalIgnoreCase);
                    foreach (var item in printable)
                    {
                        string gKey = string.IsNullOrWhiteSpace(combineBy)
                            ? "__ALL__"
                            : ResolveTokenValue(item, combineBy, "PDF", now, out _);
                        if (string.IsNullOrWhiteSpace(gKey)) gKey = "General";
                        string docGroupKey = $"{item.SourceDoc.Title}::{gKey}";
                        if (!groups.ContainsKey(docGroupKey))
                            groups[docGroupKey] = new List<CandidateItem>();
                        groups[docGroupKey].Add(item);
                    }

                    foreach (var kv in groups)
                    {
                        var groupItems = kv.Value;
                        if (groupItems.Count == 0) continue;
                        var first = groupItems[0];
                        string stemTemplate = string.IsNullOrWhiteSpace(combineBy)
                            ? combineName
                            : (combineName + "_" + kv.Key.Substring(kv.Key.IndexOf("::") + 2));
                        string dest = BuildTargetPath(first, "PDF", ".pdf", customStem: stemTemplate);
                        plannedFiles.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["format"] = "pdf_combined",
                            ["path"] = dest,
                            ["count"] = groupItems.Count,
                            ["document"] = first.SourceDoc.Title ?? string.Empty
                        });

                        if (!dryRun)
                        {
                            try
                            {
                                var ids = groupItems.Select(x => x.View.Id).ToList();
                                var opts = BuildPdfOptions(pdfCfg, groupItems.All(x => x.Sheet != null), combine: true, fileName: "combined");
                                ExportCombinedPdf(first.SourceDoc, ids, opts, dest);
                                exportedFiles.Add(MakeExportEntry("pdf_combined", dest, first, extraCount: groupItems.Count));
                            }
                            catch (Exception ex)
                            {
                                AddWarn(warnings, "pdf_combine", $"Combined PDF '{dest}' failed: {ex.Message}");
                            }
                        }
                    }
                }
            }

            // 4. DWG export
            if (dwgOn)
            {
                string setupName = JsonCodec.GetString(dwgCfg, "setup", string.Empty);
                bool mergedViews = JsonCodec.GetBool(dwgCfg, "merged_views", true);
                bool sharedCoords = JsonCodec.GetBool(dwgCfg, "shared_coords", false);
                bool cleanupPcp = JsonCodec.GetBool(dwgCfg, "cleanup_pcp", true);
                string acadVer = JsonCodec.GetString(dwgCfg, "file_version", "ACAD2018");
                var exportable = selected.Where(c => c.View.CanBePrinted && !(c.View is ViewSchedule)).ToList();

                if (!string.IsNullOrWhiteSpace(setupName))
                {
                    bool exists = new FilteredElementCollector(doc)
                        .OfClass(typeof(ExportDWGSettings))
                        .Cast<ExportDWGSettings>()
                        .Any(s => string.Equals(s.Name, setupName, StringComparison.OrdinalIgnoreCase));
                    if (!exists)
                        AddWarn(warnings, "dwg_setup", $"DWG Export Setup '{setupName}' not found; using default DWGExportOptions.");
                }

                foreach (var item in exportable)
                {
                    string dest = BuildTargetPath(item, "DWG", ".dwg");
                    plannedFiles.Add(MakePlanEntry("dwg", dest, item));
                    if (!dryRun)
                    {
                        try
                        {
                            var dwgOpts = BuildDwgOptions(item.SourceDoc, setupName, mergedViews, sharedCoords, acadVer);
                            ExportSingleDwg(item.SourceDoc, item.View.Id, dwgOpts, dest, cleanupPcp);
                            exportedFiles.Add(MakeExportEntry("dwg", dest, item));
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "dwg_export", $"DWG failed for '{item.View.Name}': {ex.Message}");
                        }
                    }
                }
            }

            // 5. Image export (PNG / JPG / TIFF)
            if (imgOn)
            {
                string imgFmt = (JsonCodec.GetString(imgCfg, "format", "png") ?? "png").Trim().ToLowerInvariant();
                string ext = imgFmt == "jpg" || imgFmt == "jpeg" ? ".jpg" : (imgFmt == "tiff" || imgFmt == "tif" ? ".tif" : ".png");
                int widthPx = Math.Max(320, Math.Min(8192, JsonCodec.GetInt(imgCfg, "width_px", 2000)));
                int dpi = JsonCodec.GetInt(imgCfg, "dpi", 150);
                var exportable = selected.Where(c => c.View.CanBePrinted && !(c.View is ViewSchedule)).ToList();

                foreach (var item in exportable)
                {
                    string dest = BuildTargetPath(item, imgFmt.ToUpperInvariant(), ext);
                    plannedFiles.Add(MakePlanEntry(imgFmt, dest, item));
                    if (!dryRun)
                    {
                        try
                        {
                            ExportSingleImage(item.SourceDoc, item.View.Id, imgFmt, widthPx, dpi, dest);
                            exportedFiles.Add(MakeExportEntry(imgFmt, dest, item));
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "img_export", $"Image export failed for '{item.View.Name}': {ex.Message}");
                        }
                    }
                }
            }

            // 6. Schedule CSV export
            if (csvOn)
            {
                string delim = JsonCodec.GetString(csvCfg, "delimiter", ";");
                var schedItems = selected.Where(c => c.Schedule != null).ToList();
                // If user asked for schedules via format while select.kind=sheets, also collect all non-internal schedules
                if (schedItems.Count == 0 && kind != "schedules")
                {
                    schedItems = CollectCandidates(doc, "schedules", string.Empty, new HashSet<long>(), includeLinks, warnings);
                }

                foreach (var item in schedItems)
                {
                    string dest = BuildTargetPath(item, "CSV", ".csv", customStem: "{View Name}");
                    plannedFiles.Add(MakePlanEntry("csv", dest, item));
                    if (!dryRun)
                    {
                        try
                        {
                            ExportSingleScheduleCsv(item.Schedule, delim, dest);
                            exportedFiles.Add(MakeExportEntry("csv", dest, item));
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "csv_export", $"Schedule CSV failed for '{item.View.Name}': {ex.Message}");
                        }
                    }
                }
            }

            // 7. Model-level IFC export (optional 3D view filter)
            if (ifcOn)
            {
                string ifcViewName = JsonCodec.GetString(ifcCfg, "view", string.Empty);
                string ifcVerStr = JsonCodec.GetString(ifcCfg, "version", "IFC4");
                string ifcFileStem = JsonCodec.GetString(ifcCfg, "file_name", "{Document}_{YYYY-MM-DD}");
                View ifcView = FindViewForModelExport(doc, ifcViewName);
                string sub = ExpandGlobalFolder(folderBy, doc, "IFC", now, translit, sanitize);
                string stem = SanitizeFileName(ExpandGlobalTokens(ifcFileStem, doc, now), translit, sanitize);
                string dest = Path.Combine(string.IsNullOrEmpty(sub) ? outDir : Path.Combine(outDir, sub), stem + ".ifc");

                plannedFiles.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["format"] = "ifc",
                    ["path"] = dest,
                    ["view"] = ifcView?.Name ?? "(entire model)",
                    ["version"] = ifcVerStr
                });

                if (!dryRun)
                {
                    if (doc.IsReadOnly)
                    {
                        AddWarn(warnings, "ifc_export", "Revit IFC export requires a temporary transaction which Revit disallows on IsReadOnly documents; skipped IFC.");
                    }
                    else
                    {
                        try
                        {
                            ExportIfc(doc, ifcView, ifcVerStr, dest);
                            exportedFiles.Add(MakeModelExportEntry("ifc", dest, ifcView?.Name ?? "model"));
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "ifc_export", $"IFC export failed: {ex.Message}");
                        }
                    }
                }
            }

            // 8. Model-level NWC export
            if (nwcOn)
            {
                string nwcViewName = JsonCodec.GetString(nwcCfg, "view", string.Empty);
                string coords = JsonCodec.GetString(nwcCfg, "coordinates", "shared");
                string nwcFileStem = JsonCodec.GetString(nwcCfg, "file_name", "{Document}_{YYYY-MM-DD}");
                View nwcView = FindViewForModelExport(doc, nwcViewName);
                string sub = ExpandGlobalFolder(folderBy, doc, "NWC", now, translit, sanitize);
                string stem = SanitizeFileName(ExpandGlobalTokens(nwcFileStem, doc, now), translit, sanitize);
                string dest = Path.Combine(string.IsNullOrEmpty(sub) ? outDir : Path.Combine(outDir, sub), stem + ".nwc");

                plannedFiles.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["format"] = "nwc",
                    ["path"] = dest,
                    ["view"] = nwcView?.Name ?? "(entire model)",
                    ["exporter_available"] = OptionalFunctionalityUtils.IsNavisworksExporterAvailable()
                });

                if (!dryRun)
                {
                    if (!OptionalFunctionalityUtils.IsNavisworksExporterAvailable())
                    {
                        AddWarn(warnings, "nwc_export", "Autodesk Navisworks NWC Exporter add-in is not installed for this Revit version; skipped NWC.");
                    }
                    else
                    {
                        try
                        {
                            ExportNwc(doc, nwcView, coords, dest);
                            exportedFiles.Add(MakeModelExportEntry("nwc", dest, nwcView?.Name ?? "model"));
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "nwc_export", $"NWC export failed: {ex.Message}");
                        }
                    }
                }
            }

            // 9. Post-processing: release_manifest.json + optional ZIP
            string manifestPath = null;
            string zipPath = null;

            if (!dryRun)
            {
                bool writeManifest = JsonCodec.GetBool(postObj, "manifest", true);
                string manifestName = JsonCodec.GetString(postObj, "manifest_name", "release_manifest.json");
                if (writeManifest && !string.IsNullOrWhiteSpace(manifestName))
                {
                    manifestPath = Path.Combine(outDir, manifestName);
                    var manifestObj = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["generated_at"] = DateTime.UtcNow.ToString("O"),
                        ["document"] = doc.Title ?? string.Empty,
                        ["document_path"] = doc.PathName ?? string.Empty,
                        ["out_dir"] = outDir,
                        ["exported_count"] = exportedFiles.Count,
                        ["files"] = exportedFiles,
                        ["warnings"] = warnings
                    };
                    File.WriteAllText(manifestPath, JsonCodec.Serialize(manifestObj), new UTF8Encoding(false));
                }

                bool doZip = JsonCodec.GetBool(postObj, "zip", false);
                if (doZip)
                {
                    string customZip = JsonCodec.GetString(postObj, "zip_path", string.Empty);
                    zipPath = !string.IsNullOrWhiteSpace(customZip)
                        ? Path.GetFullPath(ExpandGlobalTokens(customZip, doc, now))
                        : outDir.TrimEnd('\\', '/') + ".zip";

                    var zipParent = Path.GetDirectoryName(zipPath);
                    if (!string.IsNullOrEmpty(zipParent)) Directory.CreateDirectory(zipParent);
                    if (File.Exists(zipPath)) File.Delete(zipPath);
                    ZipFile.CreateFromDirectory(outDir, zipPath, CompressionLevel.Optimal, includeBaseDirectory: false);
                }
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["dry_run"] = dryRun,
                ["out_dir"] = outDir,
                ["selected_count"] = selected.Count,
                ["planned_count"] = plannedFiles.Count,
                ["exported_count"] = exportedFiles.Count,
                ["collisions_count"] = pathCollisions.Count,
                ["collisions"] = pathCollisions,
                ["missing_tokens"] = missingTokens.OrderBy(x => x, StringComparer.OrdinalIgnoreCase).ToList(),
                ["manifest_path"] = manifestPath,
                ["zip_path"] = zipPath,
                ["zip_size_bytes"] = (!string.IsNullOrEmpty(zipPath) && File.Exists(zipPath)) ? new FileInfo(zipPath).Length : 0L,
                ["planned"] = plannedFiles,
                ["exported"] = exportedFiles
            };
        }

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

        private static PDFExportOptions BuildPdfOptions(Dictionary<string, object> cfg, bool isSheet, bool combine, string fileName)
        {
            var opts = new PDFExportOptions
            {
                Combine = combine,
                FileName = fileName,
                PaperFormat = ExportPaperFormat.Default,
                PaperPlacement = PaperPlacementType.Center,
                HideCropBoundaries = JsonCodec.GetBool(cfg, "hide_crop", true),
                HideReferencePlane = JsonCodec.GetBool(cfg, "hide_ref_planes", true),
                HideScopeBoxes = JsonCodec.GetBool(cfg, "hide_scope_boxes", true),
                HideUnreferencedViewTags = JsonCodec.GetBool(cfg, "hide_unreferenced_tags", true),
                MaskCoincidentLines = JsonCodec.GetBool(cfg, "mask_coincident", false),
                AlwaysUseRaster = !JsonCodec.GetBool(cfg, "vector", true),
                StopOnError = false
            };

            if (isSheet)
            {
                opts.ZoomType = ZoomType.Zoom;
                opts.ZoomPercentage = 100;
            }
            else
            {
                opts.ZoomType = ZoomType.FitToPage;
            }

            string color = (JsonCodec.GetString(cfg, "color", "color") ?? "color").Trim().ToLowerInvariant();
            if (color == "grayscale" || color == "gray") opts.ColorDepth = ColorDepthType.GrayScale;
            else if (color == "bw" || color == "black_and_white" || color == "blackline") opts.ColorDepth = ColorDepthType.BlackLine;
            else opts.ColorDepth = ColorDepthType.Color;

            int dpi = JsonCodec.GetInt(cfg, "raster_dpi", 300);
            if (dpi >= 600) opts.RasterQuality = RasterQualityType.Presentation;
            else if (dpi >= 300) opts.RasterQuality = RasterQualityType.High;
            else if (dpi >= 150) opts.RasterQuality = RasterQualityType.Medium;
            else opts.RasterQuality = RasterQualityType.Low;

            return opts;
        }

        private static void ExportSinglePdf(Document doc, ElementId viewId, PDFExportOptions opts, string destPath)
        {
            ExportCombinedPdf(doc, new List<ElementId> { viewId }, opts, destPath);
        }

        private static void ExportCombinedPdf(Document doc, IList<ElementId> viewIds, PDFExportOptions opts, string destPath)
        {
            string tempDir = CreateTempDir("pdf");
            try
            {
                bool ok = doc.Export(tempDir, viewIds, opts);
                var produced = Directory.GetFiles(tempDir, "*.pdf")
                    .OrderByDescending(f => new FileInfo(f).Length)
                    .FirstOrDefault();

                if (!ok || string.IsNullOrEmpty(produced) || !File.Exists(produced))
                    throw new InvalidOperationException("Revit PDF export did not produce a PDF file.");

                CopyToDest(produced, destPath);
            }
            finally
            {
                SafeDeleteDir(tempDir);
            }
        }

        private static DWGExportOptions BuildDwgOptions(Document doc, string setupName, bool mergedViews, bool sharedCoords, string acadVer)
        {
            DWGExportOptions opts = null;
            if (!string.IsNullOrWhiteSpace(setupName))
            {
                try { opts = DWGExportOptions.GetPredefinedOptions(doc, setupName); }
                catch { opts = null; }
            }
            if (opts == null)
                opts = new DWGExportOptions();

            opts.MergedViews = mergedViews;
            opts.SharedCoords = sharedCoords;

            switch ((acadVer ?? "ACAD2018").Trim().ToUpperInvariant())
            {
                case "ACAD2013":
                case "R2013":
                    opts.FileVersion = ACADVersion.R2013;
                    break;
                case "ACAD2010":
                case "R2010":
                    opts.FileVersion = ACADVersion.R2010;
                    break;
                case "ACAD2007":
                case "R2007":
                    opts.FileVersion = ACADVersion.R2007;
                    break;
                default:
                    opts.FileVersion = ACADVersion.R2018;
                    break;
            }
            return opts;
        }

        private static void ExportSingleDwg(Document doc, ElementId viewId, DWGExportOptions opts, string destPath, bool cleanupPcp)
        {
            string tempDir = CreateTempDir("dwg");
            try
            {
                bool ok = doc.Export(tempDir, "out", new List<ElementId> { viewId }, opts);
                var dwgs = Directory.GetFiles(tempDir, "*.dwg")
                    .OrderByDescending(f => new FileInfo(f).Length)
                    .ToList();

                if (!ok || dwgs.Count == 0)
                    throw new InvalidOperationException("Revit DWG export did not produce a .dwg file.");

                CopyToDest(dwgs[0], destPath);

                // If MergedViews=false, also copy accompanying XREF .dwg files into the same folder
                if (!opts.MergedViews && dwgs.Count > 1)
                {
                    var destDir = Path.GetDirectoryName(destPath);
                    foreach (var xref in dwgs.Skip(1))
                        File.Copy(xref, Path.Combine(destDir, Path.GetFileName(xref)), overwrite: true);
                }

                if (!cleanupPcp)
                {
                    var destDir = Path.GetDirectoryName(destPath);
                    foreach (var pcp in Directory.GetFiles(tempDir, "*.pcp"))
                        File.Copy(pcp, Path.Combine(destDir, Path.GetFileName(pcp)), overwrite: true);
                }
            }
            finally
            {
                SafeDeleteDir(tempDir);
            }
        }

        private static void ExportSingleImage(Document doc, ElementId viewId, string imgFmt, int widthPx, int dpi, string destPath)
        {
            string tempDir = CreateTempDir("img");
            try
            {
                var fileType = imgFmt == "jpg" || imgFmt == "jpeg"
                    ? ImageFileType.JPEGLossless
                    : (imgFmt == "tiff" || imgFmt == "tif" ? ImageFileType.TIFF : ImageFileType.PNG);
                var res = dpi >= 600 ? ImageResolution.DPI_600
                    : (dpi >= 300 ? ImageResolution.DPI_300
                    : (dpi >= 150 ? ImageResolution.DPI_150 : ImageResolution.DPI_72));

                var opts = new ImageExportOptions
                {
                    FilePath = Path.Combine(tempDir, "out"),
                    ExportRange = ExportRange.SetOfViews,
                    ZoomType = ZoomFitType.FitToPage,
                    FitDirection = FitDirectionType.Horizontal,
                    PixelSize = widthPx,
                    ImageResolution = res,
                    HLRandWFViewsFileType = fileType,
                    ShadowViewsFileType = fileType,
                    ShouldCreateWebSite = false
                };
                opts.SetViewsAndSheets(new List<ElementId> { viewId });
                doc.ExportImage(opts);

                var produced = Directory.GetFiles(tempDir)
                    .Where(f => f.EndsWith(".png", StringComparison.OrdinalIgnoreCase)
                             || f.EndsWith(".jpg", StringComparison.OrdinalIgnoreCase)
                             || f.EndsWith(".tif", StringComparison.OrdinalIgnoreCase))
                    .OrderByDescending(f => new FileInfo(f).Length)
                    .FirstOrDefault();

                if (string.IsNullOrEmpty(produced) || !File.Exists(produced))
                    throw new InvalidOperationException("Revit ExportImage did not produce an image file.");

                CopyToDest(produced, destPath);
            }
            finally
            {
                SafeDeleteDir(tempDir);
            }
        }

        private static void ExportSingleScheduleCsv(ViewSchedule sched, string delimiter, string destPath)
        {
            string tempDir = CreateTempDir("csv");
            try
            {
                var opts = new ViewScheduleExportOptions
                {
                    FieldDelimiter = string.IsNullOrEmpty(delimiter) ? ";" : delimiter,
                    TextQualifier = ExportTextQualifier.DoubleQuote,
                    ColumnHeaders = ExportColumnHeaders.OneRow,
                    Title = true
                };
                sched.Export(tempDir, "out.csv", opts);
                string produced = Path.Combine(tempDir, "out.csv");
                if (!File.Exists(produced))
                    throw new InvalidOperationException("Revit ViewSchedule.Export did not produce out.csv.");
                CopyToDest(produced, destPath);
            }
            finally
            {
                SafeDeleteDir(tempDir);
            }
        }

        private static void ExportIfc(Document doc, View filterView, string versionStr, string destPath)
        {
            string tempDir = CreateTempDir("ifc");
            try
            {
                var opts = new IFCExportOptions
                {
                    SpaceBoundaryLevel = 1
                };
                if (filterView != null)
                    opts.FilterViewId = filterView.Id;

                switch ((versionStr ?? "IFC4").Trim().ToUpperInvariant())
                {
                    case "IFC2X3":
                    case "IFC2X3CV2":
                        opts.FileVersion = IFCVersion.IFC2x3CV2;
                        break;
                    case "IFC4DTV":
                        opts.FileVersion = IFCVersion.IFC4DTV;
                        break;
                    default:
                        opts.FileVersion = IFCVersion.IFC4RV;
                        break;
                }

                // IFC export requires an active transaction in Revit API; rollback afterwards keeps .rvt 100% unmodified
                using (var tx = new Transaction(doc, "bimpipe: export IFC (read-only rollback)"))
                {
                    tx.Start();
                    doc.Export(tempDir, "out.ifc", opts);
                    tx.RollBack();
                }

                string produced = Path.Combine(tempDir, "out.ifc");
                if (!File.Exists(produced))
                    throw new InvalidOperationException("Revit IFC export did not produce out.ifc.");
                CopyToDest(produced, destPath);
            }
            finally
            {
                SafeDeleteDir(tempDir);
            }
        }

        private static void ExportNwc(Document doc, View filterView, string coords, string destPath)
        {
            string tempDir = CreateTempDir("nwc");
            try
            {
                var opts = new NavisworksExportOptions
                {
                    ConvertElementProperties = true,
                    ExportElementIds = true,
                    Coordinates = string.Equals(coords, "internal", StringComparison.OrdinalIgnoreCase)
                        ? NavisworksCoordinates.Internal
                        : NavisworksCoordinates.Shared
                };
                if (filterView != null)
                {
                    opts.ExportScope = NavisworksExportScope.View;
                    opts.ViewId = filterView.Id;
                }
                else
                {
                    opts.ExportScope = NavisworksExportScope.Model;
                }

                doc.Export(tempDir, "out.nwc", opts);
                string produced = Path.Combine(tempDir, "out.nwc");
                if (!File.Exists(produced))
                    throw new InvalidOperationException("Revit NWC export did not produce out.nwc.");
                CopyToDest(produced, destPath);
            }
            finally
            {
                SafeDeleteDir(tempDir);
            }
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

        private static string SanitizeFileName(string raw, bool translit, bool sanitize)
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

        private static int NaturalCompare(string a, string b)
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

        private static Dictionary<string, object> MakePlanEntry(string fmt, string path, CandidateItem item)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["format"] = fmt,
                ["path"] = path,
                ["element_id"] = item.View.Id.Value,
                ["source_name"] = item.Sheet != null ? $"{item.Sheet.SheetNumber} - {item.Sheet.Name}" : (item.View.Name ?? string.Empty),
                ["paper"] = item.PaperLabel,
                ["orientation"] = item.Orientation,
                ["link"] = item.LinkName
            };
        }

        private static Dictionary<string, object> MakeExportEntry(string fmt, string path, CandidateItem item, int? extraCount = null)
        {
            var fi = new FileInfo(path);
            var rec = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["format"] = fmt,
                ["path"] = path,
                ["element_id"] = item.View.Id.Value,
                ["source_name"] = item.Sheet != null ? $"{item.Sheet.SheetNumber} - {item.Sheet.Name}" : (item.View.Name ?? string.Empty),
                ["paper"] = item.PaperLabel,
                ["bytes"] = fi.Exists ? fi.Length : 0L,
                ["sha256"] = fi.Exists ? ComputeSha256(path) : string.Empty
            };
            if (extraCount.HasValue) rec["pages_combined"] = extraCount.Value;
            return rec;
        }

        private static Dictionary<string, object> MakeModelExportEntry(string fmt, string path, string viewName)
        {
            var fi = new FileInfo(path);
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["format"] = fmt,
                ["path"] = path,
                ["source_name"] = viewName,
                ["bytes"] = fi.Exists ? fi.Length : 0L,
                ["sha256"] = fi.Exists ? ComputeSha256(path) : string.Empty
            };
        }

        private static string ComputeSha256(string path)
        {
            using (var sha = SHA256.Create())
            using (var fs = File.OpenRead(path))
            {
                var bytes = sha.ComputeHash(fs);
                var sb = new StringBuilder(64);
                foreach (var b in bytes) sb.Append(b.ToString("x2", CultureInfo.InvariantCulture));
                return sb.ToString();
            }
        }

        private static void CopyToDest(string src, string dest)
        {
            var dir = Path.GetDirectoryName(dest);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
            File.Copy(src, dest, overwrite: true);
        }

        private static string CreateTempDir(string tag)
        {
            string d = Path.Combine(Path.GetTempPath(), $"bimpipe_exp_{tag}_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(d);
            return d;
        }

        private static void SafeDeleteDir(string dir)
        {
            try { Directory.Delete(dir, recursive: true); } catch { }
        }

        private static void AddWarn(List<Dictionary<string, object>> warnings, string source, string message)
        {
            warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = source,
                ["severity"] = "warning",
                ["message"] = message
            });
        }
    }
}
