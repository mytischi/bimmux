using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// ProSheets-class batch documentation exporter for Revit 2024/2025/2026:
    /// PDF (native ExportPaperFormat.Default incl. GOST multi-sheet formats, separate + combined),
    /// DWG (predefined setups, MergedViews, auto .pcp cleanup), PNG/JPG/TIFF, Schedules CSV,
    /// IFC, NWC, DWF/DWFx, parametric naming &amp; folder routing, dry-run planning, SHA-256 manifest, and ZIP.
    /// Supports both legacy bimmux YAML export profiles and shared schema/export-preset.v0.1.json (bimmux &lt;-&gt; bimplot).
    /// Read-only safe (no model mutations; works even under bimmux guard lock).
    /// </summary>
    internal static partial class BatchExporter
    {
        /// <summary>
        /// Pure-managed normalizer bridging legacy bimmux export profiles (<c>post: { zip, manifest }</c>)
        /// and the shared <c>schema/export-preset.v0.1.json</c> contract (<c>preset_version</c>, <c>producer</c>,
        /// <c>package: { zip, manifest }</c>) exchanged between <c>bimmux export</c> and <c>bimplot</c>.
        /// Zero Revit API references so headless xUnit tests can invoke it without RevitAPI.dll.
        /// </summary>
        internal static Dictionary<string, object> NormalizeExportPreset(Dictionary<string, object> rawParams)
        {
            var normalized = new Dictionary<string, object>(StringComparer.Ordinal);
            if (rawParams != null)
            {
                foreach (var kv in rawParams)
                    normalized[kv.Key] = kv.Value;
            }

            // Preset metadata (schema/export-preset.v0.1.json)
            string presetVersion = (JsonCodec.GetString(rawParams, "preset_version", "0.1") ?? "0.1").Trim();
            if (string.IsNullOrEmpty(presetVersion)) presetVersion = "0.1";
            normalized["preset_version"] = presetVersion;

            string producer = (JsonCodec.GetString(rawParams, "producer", "bimmux") ?? "bimmux").Trim().ToLowerInvariant();
            if (string.IsNullOrEmpty(producer)) producer = "bimmux";
            normalized["producer"] = producer;

            string presetName = JsonCodec.GetString(rawParams, "name", string.Empty);
            if (!string.IsNullOrWhiteSpace(presetName))
                normalized["name"] = presetName.Trim();

            normalized["dry_run"] = JsonCodec.GetBool(rawParams, "dry_run", false);

            // Normalize select block
            var selectIn = JsonCodec.GetObject(rawParams, "select");
            var selectOut = new Dictionary<string, object>(selectIn, StringComparer.Ordinal);
            string kind = (JsonCodec.GetString(selectOut, "kind", "sheets") ?? "sheets").Trim().ToLowerInvariant();
            if (string.IsNullOrEmpty(kind)) kind = "sheets";
            selectOut["kind"] = kind;
            normalized["select"] = selectOut;

            // Normalize naming block
            var namingIn = JsonCodec.GetObject(rawParams, "naming");
            var namingOut = new Dictionary<string, object>(namingIn, StringComparer.Ordinal);
            normalized["naming"] = namingOut;

            // Normalize formats block: an explicitly listed format object without an "enabled" flag defaults to enabled=true
            var formatsIn = JsonCodec.GetObject(rawParams, "formats");
            var formatsOut = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (var kv in formatsIn)
            {
                if (kv.Value is Dictionary<string, object> fmtDict)
                {
                    var fmtCopy = new Dictionary<string, object>(fmtDict, StringComparer.Ordinal);
                    if (!fmtCopy.ContainsKey("enabled"))
                        fmtCopy["enabled"] = true;
                    formatsOut[kv.Key] = fmtCopy;
                }
                else
                {
                    formatsOut[kv.Key] = kv.Value;
                }
            }
            normalized["formats"] = formatsOut;

            // Merge legacy "post" and canonical v0.1 "package" (package takes precedence when both present)
            var mergedPackage = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["manifest"] = true,
                ["manifest_name"] = "release_manifest.json",
                ["zip"] = false
            };

            var postIn = JsonCodec.GetObject(rawParams, "post");
            foreach (var kv in postIn)
                mergedPackage[kv.Key] = kv.Value;

            var pkgIn = JsonCodec.GetObject(rawParams, "package");
            foreach (var kv in pkgIn)
                mergedPackage[kv.Key] = kv.Value;

            mergedPackage["manifest"] = JsonCodec.GetBool(mergedPackage, "manifest", true);
            mergedPackage["zip"] = JsonCodec.GetBool(mergedPackage, "zip", false);
            string manifestName = JsonCodec.GetString(mergedPackage, "manifest_name", "release_manifest.json");
            if (string.IsNullOrWhiteSpace(manifestName))
                manifestName = "release_manifest.json";
            mergedPackage["manifest_name"] = manifestName;

            normalized["package"] = new Dictionary<string, object>(mergedPackage, StringComparer.Ordinal);
            normalized["post"] = new Dictionary<string, object>(mergedPackage, StringComparer.Ordinal);

            return normalized;
        }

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
            Dictionary<string, object> rawParamObj,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null)
                throw new InvalidOperationException("No active Revit document is open.");

            var paramObj = NormalizeExportPreset(rawParamObj);

            string presetVersion = JsonCodec.GetString(paramObj, "preset_version", "0.1");
            string producer = JsonCodec.GetString(paramObj, "producer", "bimmux");
            string presetName = JsonCodec.GetString(paramObj, "name", string.Empty);

            bool dryRun = JsonCodec.GetBool(paramObj, "dry_run", false);
            string rawOutDir = JsonCodec.GetString(paramObj, "out_dir", string.Empty);
            if (string.IsNullOrWhiteSpace(rawOutDir))
                throw new ArgumentException("'out_dir' is required for batch_export.");

            DateTime now = DateTime.Now;
            string outDir = Path.GetFullPath(ExpandGlobalTokens(rawOutDir, doc, now));

            var selectObj = JsonCodec.GetObject(paramObj, "select");
            var namingObj = JsonCodec.GetObject(paramObj, "naming");
            var formatsObj = JsonCodec.GetObject(paramObj, "formats");
            var packageObj = JsonCodec.GetObject(paramObj, "package");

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
            var dwfCfg = JsonCodec.GetObject(formatsObj, "dwf");
            var imgCfg = JsonCodec.GetObject(formatsObj, "img");
            if (imgCfg.Count == 0) imgCfg = JsonCodec.GetObject(formatsObj, "png");
            var csvCfg = JsonCodec.GetObject(formatsObj, "csv");
            var ifcCfg = JsonCodec.GetObject(formatsObj, "ifc");
            var nwcCfg = JsonCodec.GetObject(formatsObj, "nwc");

            bool pdfOn = JsonCodec.GetBool(pdfCfg, "enabled", false);
            bool dwgOn = JsonCodec.GetBool(dwgCfg, "enabled", false);
            bool dwfOn = JsonCodec.GetBool(dwfCfg, "enabled", false);
            bool imgOn = JsonCodec.GetBool(imgCfg, "enabled", false);
            bool csvOn = JsonCodec.GetBool(csvCfg, "enabled", false);
            bool ifcOn = JsonCodec.GetBool(ifcCfg, "enabled", false);
            bool nwcOn = JsonCodec.GetBool(nwcCfg, "enabled", false);

            // Pre-flight validate IFC configuration and user-defined property sets before any export starts.
            ResolvedIfcExportPlan ifcPlan = null;
            if (ifcOn)
            {
                string presetDir = JsonCodec.GetString(paramObj, "_preset_dir", string.Empty);
                ifcPlan = IfcExportConfig.ResolveIfcExportPlan(
                    ifcCfg,
                    string.IsNullOrWhiteSpace(presetDir) ? null : presetDir);
                if (ifcPlan.UnknownConfigKeys.Count > 0)
                {
                    AddWarn(
                        warnings,
                        "ifc_config",
                        $"Ignored unknown IFC configuration key(s): {string.Join(", ", ifcPlan.UnknownConfigKeys)}");
                }
            }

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

            // 5. DWF / DWFx export
            if (dwfOn)
            {
                bool useDwfx = JsonCodec.GetBool(dwfCfg, "dwfx", false) ||
                    string.Equals(JsonCodec.GetString(dwfCfg, "format", string.Empty), "dwfx", StringComparison.OrdinalIgnoreCase);
                string ext = useDwfx ? ".dwfx" : ".dwf";
                string fmtTag = useDwfx ? "dwfx" : "dwf";
                var exportable = selected.Where(c => c.View.CanBePrinted && !(c.View is ViewSchedule)).ToList();

                foreach (var item in exportable)
                {
                    string dest = BuildTargetPath(item, fmtTag.ToUpperInvariant(), ext);
                    plannedFiles.Add(MakePlanEntry(fmtTag, dest, item));
                    if (!dryRun)
                    {
                        try
                        {
                            ExportSingleDwf(item.SourceDoc, item.View, dwfCfg, useDwfx, dest);
                            exportedFiles.Add(MakeExportEntry(fmtTag, dest, item));
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "dwf_export", $"DWF export failed for '{item.View.Name}': {ex.Message}");
                        }
                    }
                }
            }

            // 6. Image export (PNG / JPG / TIFF)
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

            // 7. Schedule CSV export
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

            // 8. Model-level IFC export (optional 3D view filter, Revit JSON config, user-defined property sets)
            if (ifcOn)
            {
                string ifcViewName = JsonCodec.GetString(ifcCfg, "view", string.Empty);
                string ifcFileStem = JsonCodec.GetString(ifcCfg, "file_name", "{Document}_{YYYY-MM-DD}");
                View ifcView = FindViewForModelExport(doc, ifcViewName);
                if (!string.IsNullOrWhiteSpace(ifcViewName) && ifcView == null)
                    AddWarn(warnings, "ifc_view", $"IFC filter view '{ifcViewName}' was not found; exporting entire model.");

                string sub = ExpandGlobalFolder(folderBy, doc, "IFC", now, translit, sanitize);
                string stem = SanitizeFileName(ExpandGlobalTokens(ifcFileStem, doc, now), translit, sanitize);
                string dest = Path.Combine(string.IsNullOrEmpty(sub) ? outDir : Path.Combine(outDir, sub), stem + ".ifc");

                bool activeViewOnly = ifcView == null
                    && ifcPlan.VisibleElementsOfCurrentView
                    && IsExportableIfcView(doc.ActiveView);
                if (activeViewOnly)
                {
                    AddWarn(
                        warnings,
                        "ifc_view",
                        $"The IFC configuration exports only elements visible in the active view '{doc.ActiveView.Name}' ({doc.ActiveView.ViewType}). Set formats.ifc.view to a 3D view, or formats.ifc.options.VisibleElementsOfCurrentView to false to export the entire model.");
                }

                string plannedViewLabel = ifcView?.Name
                    ?? (activeViewOnly
                        ? $"{doc.ActiveView.Name} (active view)"
                        : "(entire model)");

                var ifcPlanEntry = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["format"] = "ifc",
                    ["path"] = dest,
                    ["view"] = plannedViewLabel,
                    ["version"] = ifcPlan.VersionDisplayName
                };
                if (!string.IsNullOrEmpty(ifcPlan.ConfigurationPath))
                    ifcPlanEntry["configuration"] = ifcPlan.ConfigurationPath;
                if (!string.IsNullOrEmpty(ifcPlan.PropertySetsPath))
                {
                    ifcPlanEntry["property_sets"] = ifcPlan.PropertySetsPath;
                    ifcPlanEntry["property_sets_source"] = ifcPlan.PropertySetsSource;
                    ifcPlanEntry["property_sets_count"] = ifcPlan.PropertySetNames.Count;
                    ifcPlanEntry["property_set_names"] = new List<object>(ifcPlan.PropertySetNames.Cast<object>());
                }
                if (ifcPlan.ExplicitOptionsCount > 0)
                    ifcPlanEntry["options_count"] = ifcPlan.ExplicitOptionsCount;
                plannedFiles.Add(ifcPlanEntry);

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
                            var ifcCheck = ExportIfc(doc, ifcView, ifcPlan, dest, warnings);
                            var entry = MakeModelExportEntry("ifc", dest, ifcView?.Name ?? "model");
                            if (!string.IsNullOrEmpty(ifcPlan.ConfigurationPath))
                                entry["configuration"] = ifcPlan.ConfigurationPath;
                            if (!string.IsNullOrEmpty(ifcPlan.PropertySetsPath))
                            {
                                entry["property_sets"] = ifcPlan.PropertySetsPath;
                                entry["property_sets_verified"] = ifcCheck.Verified;
                                if (!string.IsNullOrEmpty(ifcCheck.MatchedSetName))
                                    entry["matched_property_set"] = ifcCheck.MatchedSetName;
                            }
                            exportedFiles.Add(entry);
                        }
                        catch (Exception ex)
                        {
                            AddWarn(warnings, "ifc_export", $"IFC export failed: {ex.Message}");
                        }
                    }
                }
            }

            // 9. Model-level NWC export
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

            // 10. Packaging: release_manifest.json + optional ZIP (supports both package:{} and legacy post:{})
            string manifestPath = null;
            string zipPath = null;

            if (!dryRun)
            {
                bool writeManifest = JsonCodec.GetBool(packageObj, "manifest", true);
                string manifestName = JsonCodec.GetString(packageObj, "manifest_name", "release_manifest.json");
                if (writeManifest && !string.IsNullOrWhiteSpace(manifestName))
                {
                    manifestPath = WriteReleaseManifest(
                        doc, outDir, manifestName, presetVersion, producer, presetName, exportedFiles, warnings);
                }

                bool doZip = JsonCodec.GetBool(packageObj, "zip", false);
                if (doZip)
                {
                    string customZip = JsonCodec.GetString(packageObj, "zip_path", string.Empty);
                    zipPath = CreateZipPackage(doc, outDir, customZip, now);
                }
            }

            var result = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["preset_version"] = presetVersion,
                ["producer"] = producer,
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
            if (!string.IsNullOrWhiteSpace(presetName))
                result["preset_name"] = presetName;
            return result;
        }
    }
}
