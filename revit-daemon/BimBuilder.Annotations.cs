using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal sealed class DrawingAnnotationContext
    {
        public Dictionary<string, TextNoteType> TextTypesByName { get; } = new Dictionary<string, TextNoteType>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, LinePatternElement> LinePatternsByName { get; } = new Dictionary<string, LinePatternElement>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, GraphicsStyle> LineStylesByName { get; } = new Dictionary<string, GraphicsStyle>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, FillPatternElement> DraftingFillPatternsByName { get; } = new Dictionary<string, FillPatternElement>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, FillPatternElement> ModelFillPatternsByName { get; } = new Dictionary<string, FillPatternElement>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, FilledRegionType> FilledRegionTypesByName { get; } = new Dictionary<string, FilledRegionType>(StringComparer.OrdinalIgnoreCase);
        public GraphicsStyle InvisibleLineStyle { get; private set; }

        public static DrawingAnnotationContext Build(Document doc)
        {
            var ctx = new DrawingAnnotationContext();
            if (doc == null)
                return ctx;

            foreach (TextNoteType tnt in new FilteredElementCollector(doc).OfClass(typeof(TextNoteType)))
            {
                if (!string.IsNullOrEmpty(tnt.Name) && !ctx.TextTypesByName.ContainsKey(tnt.Name))
                    ctx.TextTypesByName[tnt.Name] = tnt;
            }

            foreach (LinePatternElement lpe in new FilteredElementCollector(doc).OfClass(typeof(LinePatternElement)))
            {
                if (!string.IsNullOrEmpty(lpe.Name) && !ctx.LinePatternsByName.ContainsKey(lpe.Name))
                    ctx.LinePatternsByName[lpe.Name] = lpe;
            }

            var linesCat = doc.Settings?.Categories?.get_Item(BuiltInCategory.OST_Lines);
            if (linesCat != null && linesCat.SubCategories != null)
            {
                foreach (Category sub in linesCat.SubCategories)
                {
                    var gs = sub.GetGraphicsStyle(GraphicsStyleType.Projection);
                    if (gs == null || string.IsNullOrEmpty(sub.Name))
                        continue;
                    if (!ctx.LineStylesByName.ContainsKey(sub.Name))
                        ctx.LineStylesByName[sub.Name] = gs;
                    if (ctx.InvisibleLineStyle == null &&
                        (sub.Id.Value == (long)BuiltInCategory.OST_InvisibleLines ||
                         string.Equals(sub.Name, "<Invisible lines>", StringComparison.OrdinalIgnoreCase)))
                    {
                        ctx.InvisibleLineStyle = gs;
                    }
                }
            }

            foreach (FillPatternElement fpe in new FilteredElementCollector(doc).OfClass(typeof(FillPatternElement)))
            {
                var fp = fpe.GetFillPattern();
                if (fp == null || string.IsNullOrEmpty(fpe.Name))
                    continue;
                if (fp.Target == FillPatternTarget.Model)
                {
                    if (!ctx.ModelFillPatternsByName.ContainsKey(fpe.Name))
                        ctx.ModelFillPatternsByName[fpe.Name] = fpe;
                }
                else
                {
                    if (!ctx.DraftingFillPatternsByName.ContainsKey(fpe.Name))
                        ctx.DraftingFillPatternsByName[fpe.Name] = fpe;
                }
            }

            foreach (FilledRegionType frt in new FilteredElementCollector(doc).OfClass(typeof(FilledRegionType)))
            {
                if (!string.IsNullOrEmpty(frt.Name) && !ctx.FilledRegionTypesByName.ContainsKey(frt.Name))
                    ctx.FilledRegionTypesByName[frt.Name] = frt;
            }

            return ctx;
        }

        public FillPatternElement FindFillPattern(string name)
        {
            if (string.IsNullOrWhiteSpace(name))
                return null;
            string key = name.Trim();
            if (DraftingFillPatternsByName.TryGetValue(key, out var d))
                return d;
            if (ModelFillPatternsByName.TryGetValue(key, out var m))
                return m;
            return null;
        }
    }

    internal sealed class DrawingItemApplyResult
    {
        public string Action { get; set; } // created, updated_in_place, recreated
        public List<Element> Elements { get; } = new List<Element>();
        public List<string> TrackedKeys { get; } = new List<string>();
    }

    internal static partial class BimBuilder
    {
        internal static readonly HashSet<string> SupportedPhase1ItemKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "text_note",
            "detail_line",
            "filled_region",
            "revision_cloud"
        };

        internal static readonly HashSet<string> SupportedDrawingItemKinds = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            "text_note",
            "detail_line",
            "filled_region",
            "revision_cloud",
            "tag",
            "spot",
            "dimension",
            "viewport",
            "annotation_symbol"
        };

        internal static bool IsSupportedPhase1ItemKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && SupportedPhase1ItemKinds.Contains(kind.Trim());
        }

        internal static bool IsSupportedDrawingItemKind(string kind)
        {
            return !string.IsNullOrWhiteSpace(kind) && SupportedDrawingItemKinds.Contains(kind.Trim());
        }

        // ------------------------------------------------------------------
        // Annotation Types Pass (annotation_types[])
        // ------------------------------------------------------------------

        internal static int ApplyAnnotationTypes(
            BimBuildContext b,
            IList<Dictionary<string, object>> annotationTypes,
            DrawingAnnotationContext annCtx,
            ref int failedCount,
            List<object> results)
        {
            if (annotationTypes == null || annotationTypes.Count == 0)
                return 0;

            int OrderOf(Dictionary<string, object> def)
            {
                switch ((JsonCodec.GetString(def, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant())
                {
                    case "line_pattern": return 10;
                    case "line_style": return 20;
                    case "fill_pattern": return 30;
                    case "filled_region": return 40;
                    case "text": return 50;
                    default: return 90;
                }
            }

            var ordered = annotationTypes
                .Select((def, idx) => (Def: def, Order: OrderOf(def), Index: idx))
                .OrderBy(x => x.Order)
                .ThenBy(x => x.Index)
                .Select(x => x.Def)
                .ToList();

            int processed = 0;
            foreach (var def in ordered)
            {
                string kind = (JsonCodec.GetString(def, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                string name = JsonCodec.GetString(def, "name", string.Empty)?.Trim() ?? string.Empty;
                if (string.IsNullOrEmpty(name))
                    continue;

                try
                {
                    b.TxContext?.BeginElement();
                    switch (kind)
                    {
                        case "line_pattern":
                            UpsertLinePatternType(b, def, name, annCtx);
                            processed++;
                            break;
                        case "line_style":
                            UpsertLineStyleType(b, def, name, annCtx);
                            processed++;
                            break;
                        case "fill_pattern":
                            UpsertFillPatternType(b, def, name, annCtx);
                            processed++;
                            break;
                        case "filled_region":
                            UpsertFilledRegionType(b, def, name, annCtx);
                            processed++;
                            break;
                        case "text":
                            UpsertTextNoteType(b, def, name, annCtx);
                            processed++;
                            break;
                    }
                    b.TxContext?.EndElement(keep: true);
                }
                catch (Exception ex)
                {
                    failedCount++;
                    b.TxContext?.EndElement(keep: false);
                    var be = BimmuxException.Classify(ex, $"annotation_type/{kind}/{name}");
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "annotation_types",
                        ["severity"] = "error",
                        ["code"] = be.ErrorCode,
                        ["kind"] = kind,
                        ["type_name"] = name,
                        ["message"] = be.Message,
                        ["retryable"] = be.Retryable
                    });
                    results?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["sync_key"] = $"annotation_type/{kind}/{name}",
                        ["kind"] = kind,
                        ["action"] = "failed",
                        ["error_code"] = be.ErrorCode,
                        ["error"] = be.Message,
                        ["retryable"] = be.Retryable
                    });
                }
            }

            return processed;
        }

        private static void AddDrawingTypeWarning(
            BimBuildContext b,
            string code,
            string kind,
            string name,
            string message)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "annotation_types",
                ["severity"] = "warning",
                ["code"] = code,
                ["kind"] = kind,
                ["type_name"] = name,
                ["message"] = message
            });
        }

        private static bool TryReadRgb(Dictionary<string, object> dict, string key, out byte r, out byte g, out byte bl)
        {
            r = g = bl = 0;
            if (dict == null || !dict.TryGetValue(key, out var raw) || !(raw is IList<object> list) || list.Count != 3)
                return false;
            r = (byte)Math.Max(0, Math.Min(255, Convert.ToInt32(list[0], CultureInfo.InvariantCulture)));
            g = (byte)Math.Max(0, Math.Min(255, Convert.ToInt32(list[1], CultureInfo.InvariantCulture)));
            bl = (byte)Math.Max(0, Math.Min(255, Convert.ToInt32(list[2], CultureInfo.InvariantCulture)));
            return true;
        }

        private static void UpsertTextNoteType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            DrawingAnnotationContext annCtx)
        {
            if (annCtx.TextTypesByName.TryGetValue(name, out var existing))
            {
                if (ElementTracker.TryReadDrawingMeta(existing) == null)
                {
                    AddDrawingTypeWarning(b, "DRAWING_TYPE_REUSED", "text", name,
                        $"Reusing existing Revit TextNoteType '{name}' untouched.");
                    return;
                }
                ApplyTextNoteTypeParameters(b, existing, def, name);
                return;
            }

            var seed = annCtx.TextTypesByName.Values.FirstOrDefault();
            if (seed == null)
                throw new BimmuxException("MISSING_TYPE", "Document has no seed TextNoteType to duplicate.", field: "annotation_types");

            var created = seed.Duplicate(name) as TextNoteType;
            if (created == null)
                throw new BimmuxException("REVIT_API_ERROR", $"Failed duplicating TextNoteType '{name}'.");

            ApplyTextNoteTypeParameters(b, created, def, name);
            ElementTracker.WriteDrawingMeta(created, adopted: false, frameJson: "type:text");
            annCtx.TextTypesByName[name] = created;
        }

        private static void ApplyTextNoteTypeParameters(
            BimBuildContext b,
            TextNoteType tnt,
            Dictionary<string, object> def,
            string name)
        {
            string font = JsonCodec.GetString(def, "font");
            if (!string.IsNullOrWhiteSpace(font))
            {
                var p = tnt.get_Parameter(BuiltInParameter.TEXT_FONT);
                if (p != null && !p.IsReadOnly) p.Set(font.Trim());
            }

            if (def.TryGetValue("size_mm", out var szObj) && szObj != null)
            {
                double sizeMm = Convert.ToDouble(szObj, CultureInfo.InvariantCulture);
                if (sizeMm > 0)
                {
                    var p = tnt.get_Parameter(BuiltInParameter.TEXT_SIZE);
                    if (p != null && !p.IsReadOnly) p.Set(sizeMm * ViewCoordProjector.FeetPerMm);
                }
            }

            if (def.ContainsKey("bold"))
            {
                var p = tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_BOLD);
                if (p != null && !p.IsReadOnly) p.Set(JsonCodec.GetBool(def, "bold", false) ? 1 : 0);
            }

            if (def.ContainsKey("italic"))
            {
                var p = tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_ITALIC);
                if (p != null && !p.IsReadOnly) p.Set(JsonCodec.GetBool(def, "italic", false) ? 1 : 0);
            }

            if (def.ContainsKey("underline"))
            {
                var p = tnt.get_Parameter(BuiltInParameter.TEXT_STYLE_UNDERLINE);
                if (p != null && !p.IsReadOnly) p.Set(JsonCodec.GetBool(def, "underline", false) ? 1 : 0);
            }

            if (def.TryGetValue("width_factor", out var wfObj) && wfObj != null)
            {
                double wf = Convert.ToDouble(wfObj, CultureInfo.InvariantCulture);
                if (wf > 0)
                {
                    var p = tnt.get_Parameter(BuiltInParameter.TEXT_WIDTH_SCALE);
                    if (p != null && !p.IsReadOnly) p.Set(wf);
                }
            }

            if (def.TryGetValue("letter_spacing_mm", out var lsObj) && lsObj != null)
            {
                double ls = Convert.ToDouble(lsObj, CultureInfo.InvariantCulture);
                if (Math.Abs(ls) > 1e-6)
                {
                    AddDrawingTypeWarning(b, "DRAWING_TYPE_SIMPLIFIED", "text", name,
                        $"TextNoteType '{name}' ignores letter_spacing_mm={ls} (unsupported in Revit).");
                }
            }

            if (TryReadRgb(def, "color_rgb", out byte r, out byte g, out byte bl))
            {
                var p = tnt.get_Parameter(BuiltInParameter.LINE_COLOR);
                if (p != null && !p.IsReadOnly)
                    p.Set(r | (g << 8) | (bl << 16));
            }

            if (def.ContainsKey("border"))
            {
                var p = tnt.get_Parameter(BuiltInParameter.TEXT_BOX_VISIBILITY);
                if (p != null && !p.IsReadOnly) p.Set(JsonCodec.GetBool(def, "border", false) ? 1 : 0);
            }

            if (def.TryGetValue("border_offset_mm", out var boObj) && boObj != null)
            {
                double boMm = Convert.ToDouble(boObj, CultureInfo.InvariantCulture);
                if (boMm >= 0)
                {
                    var p = tnt.get_Parameter(BuiltInParameter.LEADER_OFFSET_SHEET);
                    if (p != null && !p.IsReadOnly) p.Set(boMm * ViewCoordProjector.FeetPerMm);
                }
            }
        }

        private static void UpsertLinePatternType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            DrawingAnnotationContext annCtx)
        {
            if (string.Equals(name, "Solid", StringComparison.OrdinalIgnoreCase))
                return;

            if (annCtx.LinePatternsByName.TryGetValue(name, out var existing))
            {
                if (ElementTracker.TryReadDrawingMeta(existing) == null)
                {
                    AddDrawingTypeWarning(b, "DRAWING_TYPE_REUSED", "line_pattern", name,
                        $"Reusing existing Revit LinePatternElement '{name}' untouched.");
                    return;
                }
            }

            var rawSegs = def.TryGetValue("segments", out var segObj) ? segObj as IList<object> : null;
            var segs = BuildRevitLinePatternSegments(rawSegs, out bool simplified);
            if (simplified)
            {
                AddDrawingTypeWarning(b, "DRAWING_TYPE_SIMPLIFIED", "line_pattern", name,
                    $"Line pattern '{name}' contains segment forms unsupported in Revit; simplified to dash/space/dot.");
            }
            if (segs.Count < 2)
                return;

            var lp = new LinePattern(name);
            lp.SetSegments(segs);

            if (existing != null)
            {
                existing.SetLinePattern(lp);
                return;
            }

            var created = LinePatternElement.Create(b.Doc, lp);
            ElementTracker.WriteDrawingMeta(created, adopted: false, frameJson: "type:line_pattern");
            annCtx.LinePatternsByName[name] = created;
        }

        internal static List<LinePatternSegment> BuildRevitLinePatternSegments(
            IList<object> rawSegments,
            out bool simplified)
        {
            simplified = false;
            var rawParsed = new List<(bool IsSpace, bool IsDot, double LengthFt)>();
            double minSegFt = 0.000521; // Revit minimum line pattern segment (~0.159 mm, 1/192 ft)

            if (rawSegments != null)
            {
                foreach (var item in rawSegments)
                {
                    if (item is string s && string.Equals(s.Trim(), "dot", StringComparison.OrdinalIgnoreCase))
                    {
                        rawParsed.Add((false, true, 0.0));
                        continue;
                    }
                    if (!(item is Dictionary<string, object> seg))
                        continue;

                    if (seg.TryGetValue("dash", out var dashObj) && dashObj != null)
                    {
                        double ft = Math.Max(minSegFt, Convert.ToDouble(dashObj, CultureInfo.InvariantCulture) * ViewCoordProjector.FeetPerMm);
                        rawParsed.Add((false, false, ft));
                    }
                    else if (seg.TryGetValue("space", out var spaceObj) && spaceObj != null)
                    {
                        double ft = Math.Max(minSegFt, Convert.ToDouble(spaceObj, CultureInfo.InvariantCulture) * ViewCoordProjector.FeetPerMm);
                        rawParsed.Add((true, false, ft));
                    }
                    else if (seg.TryGetValue("dot_length", out _))
                    {
                        simplified = true;
                        rawParsed.Add((false, true, 0.0));
                    }
                    else
                    {
                        // offset, wave, zigzag, text -> approximate as dash of their length
                        simplified = true;
                        double lenMm = 2.0;
                        foreach (var kv in seg)
                        {
                            if (kv.Value is Dictionary<string, object> inner &&
                                inner.TryGetValue("length", out var lenObj) && lenObj != null)
                            {
                                lenMm = Convert.ToDouble(lenObj, CultureInfo.InvariantCulture);
                                break;
                            }
                        }
                        double ft = Math.Max(minSegFt, lenMm * ViewCoordProjector.FeetPerMm);
                        rawParsed.Add((false, false, ft));
                    }
                }
            }

            // Normalize so segments strictly alternate [Dash|Dot, Space, Dash|Dot, Space, ...]
            var normalized = new List<LinePatternSegment>();
            double defaultSpaceFt = 1.0 * ViewCoordProjector.FeetPerMm;
            double defaultDashFt = 2.0 * ViewCoordProjector.FeetPerMm;

            foreach (var entry in rawParsed)
            {
                if (normalized.Count == 0 && entry.IsSpace)
                {
                    normalized.Add(new LinePatternSegment(LinePatternSegmentType.Dash, defaultDashFt));
                }

                if (entry.IsSpace)
                {
                    if (normalized.Count > 0 && normalized[normalized.Count - 1].Type == LinePatternSegmentType.Space)
                    {
                        double merged = normalized[normalized.Count - 1].Length + entry.LengthFt;
                        normalized[normalized.Count - 1] = new LinePatternSegment(LinePatternSegmentType.Space, merged);
                    }
                    else
                    {
                        normalized.Add(new LinePatternSegment(LinePatternSegmentType.Space, entry.LengthFt));
                    }
                }
                else
                {
                    if (normalized.Count > 0 && normalized[normalized.Count - 1].Type != LinePatternSegmentType.Space)
                    {
                        normalized.Add(new LinePatternSegment(LinePatternSegmentType.Space, defaultSpaceFt));
                    }
                    normalized.Add(entry.IsDot
                        ? new LinePatternSegment(LinePatternSegmentType.Dot, 0.0)
                        : new LinePatternSegment(LinePatternSegmentType.Dash, entry.LengthFt));
                }
            }

            if (normalized.Count > 0 && normalized[normalized.Count - 1].Type != LinePatternSegmentType.Space)
                normalized.Add(new LinePatternSegment(LinePatternSegmentType.Space, defaultSpaceFt));

            return normalized;
        }

        private static void UpsertLineStyleType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            DrawingAnnotationContext annCtx)
        {
            var linesCat = b.Doc.Settings?.Categories?.get_Item(BuiltInCategory.OST_Lines);
            if (linesCat == null)
                throw new BimmuxException("REVIT_API_ERROR", "Document has no OST_Lines category.");

            Category subCat = null;
            if (linesCat.SubCategories != null && linesCat.SubCategories.Contains(name))
                subCat = linesCat.SubCategories.get_Item(name);

            if (subCat != null)
            {
                var existingGs = subCat.GetGraphicsStyle(GraphicsStyleType.Projection);
                if (existingGs != null && ElementTracker.TryReadDrawingMeta(existingGs) == null)
                {
                    AddDrawingTypeWarning(b, "DRAWING_TYPE_REUSED", "line_style", name,
                        $"Reusing existing Revit line style '{name}' untouched.");
                    annCtx.LineStylesByName[name] = existingGs;
                    return;
                }
            }
            else
            {
                subCat = b.Doc.Settings.Categories.NewSubcategory(linesCat, name);
            }

            int rawPen = JsonCodec.GetInt(def, "pen", 1);
            int clampedPen = ViewCoordProjector.ClampRevitLineWeight(rawPen, out bool clamped);
            if (clamped)
            {
                AddDrawingTypeWarning(b, "DRAWING_TYPE_SIMPLIFIED", "line_style", name,
                    $"Line style '{name}' pen {rawPen} clamped to Revit range 1..16 ({clampedPen}).");
            }
            subCat.SetLineWeight(clampedPen, GraphicsStyleType.Projection);

            if (TryReadRgb(def, "color_rgb", out byte r, out byte g, out byte bl))
                subCat.LineColor = new Color(r, g, bl);

            string patternName = JsonCodec.GetString(def, "pattern")?.Trim();
            if (string.IsNullOrEmpty(patternName) || string.Equals(patternName, "Solid", StringComparison.OrdinalIgnoreCase))
            {
                subCat.SetLinePatternId(LinePatternElement.GetSolidPatternId(), GraphicsStyleType.Projection);
            }
            else if (annCtx.LinePatternsByName.TryGetValue(patternName, out var lpe))
            {
                subCat.SetLinePatternId(lpe.Id, GraphicsStyleType.Projection);
            }

            var gs = subCat.GetGraphicsStyle(GraphicsStyleType.Projection);
            if (gs != null)
            {
                ElementTracker.WriteDrawingMeta(gs, adopted: false, frameJson: "type:line_style");
                annCtx.LineStylesByName[name] = gs;
            }
        }

        private static void UpsertFillPatternType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            DrawingAnnotationContext annCtx)
        {
            string targetStr = (JsonCodec.GetString(def, "target", "drafting") ?? "drafting").Trim().ToLowerInvariant();
            var target = targetStr == "model" ? FillPatternTarget.Model : FillPatternTarget.Drafting;
            var cache = target == FillPatternTarget.Model ? annCtx.ModelFillPatternsByName : annCtx.DraftingFillPatternsByName;

            if (cache.TryGetValue(name, out var existing))
            {
                if (ElementTracker.TryReadDrawingMeta(existing) == null)
                {
                    AddDrawingTypeWarning(b, "DRAWING_TYPE_REUSED", "fill_pattern", name,
                        $"Reusing existing Revit FillPatternElement '{name}' untouched.");
                    return;
                }
            }

            var rawLines = def.TryGetValue("lines", out var linesObj) ? linesObj as IList<object> : null;
            if (rawLines == null || rawLines.Count == 0)
            {
                // Empty lines means solid fill — map to document's built-in solid FillPatternElement
                var solidId = b.GetSolidFillPatternId();
                if (solidId != null && solidId != ElementId.InvalidElementId &&
                    b.Doc.GetElement(solidId) is FillPatternElement solidFpe)
                {
                    cache[name] = solidFpe;
                }
                return;
            }

            var fp = new FillPattern(name, target, FillPatternHostOrientation.ToView);
            var grids = new List<FillGrid>(rawLines.Count);
            foreach (var item in rawLines)
            {
                if (!(item is Dictionary<string, object> lineDict))
                    continue;
                double angleDeg = lineDict.TryGetValue("angle_deg", out var aObj) && aObj != null
                    ? Convert.ToDouble(aObj, CultureInfo.InvariantCulture)
                    : 0.0;
                double ox = 0.0, oy = 0.0;
                if (lineDict.TryGetValue("origin", out var oRaw))
                    TryReadPoint2(oRaw, out ox, out oy);
                double shiftMm = lineDict.TryGetValue("shift", out var shObj) && shObj != null
                    ? Convert.ToDouble(shObj, CultureInfo.InvariantCulture)
                    : 0.0;
                double spacingMm = lineDict.TryGetValue("spacing", out var spObj) && spObj != null
                    ? Convert.ToDouble(spObj, CultureInfo.InvariantCulture)
                    : 1.5;

                var grid = new FillGrid
                {
                    Angle = angleDeg * (Math.PI / 180.0),
                    Origin = new UV(ox * ViewCoordProjector.FeetPerMm, oy * ViewCoordProjector.FeetPerMm),
                    Shift = shiftMm * ViewCoordProjector.FeetPerMm,
                    Offset = Math.Max(0.0005, spacingMm * ViewCoordProjector.FeetPerMm)
                };

                if (lineDict.TryGetValue("dashes", out var dObj) && dObj is IList<object> dList && dList.Count > 0)
                {
                    var dashesMm = new List<double>(dList.Count);
                    foreach (var d in dList)
                    {
                        if (d != null)
                            dashesMm.Add(Convert.ToDouble(d, CultureInfo.InvariantCulture));
                    }
                    var segsFt = ViewCoordProjector.ConvertFillGridDashesToRevitSegmentsFeet(dashesMm);
                    if (segsFt.Count >= 2)
                        grid.SetSegments(segsFt);
                }

                grids.Add(grid);
            }

            if (grids.Count == 0)
                return;

            fp.SetFillGrids(grids);

            if (existing != null)
            {
                existing.SetFillPattern(fp);
                return;
            }

            var created = FillPatternElement.Create(b.Doc, fp);
            ElementTracker.WriteDrawingMeta(created, adopted: false, frameJson: "type:fill_pattern");
            cache[name] = created;
        }

        private static void UpsertFilledRegionType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            DrawingAnnotationContext annCtx)
        {
            if (annCtx.FilledRegionTypesByName.TryGetValue(name, out var existing))
            {
                if (ElementTracker.TryReadDrawingMeta(existing) == null)
                {
                    AddDrawingTypeWarning(b, "DRAWING_TYPE_REUSED", "filled_region", name,
                        $"Reusing existing Revit FilledRegionType '{name}' untouched.");
                    return;
                }
                ApplyFilledRegionTypeProperties(b, existing, def, name, annCtx);
                return;
            }

            var seed = annCtx.FilledRegionTypesByName.Values.FirstOrDefault();
            if (seed == null)
                throw new BimmuxException("MISSING_TYPE", "Document has no seed FilledRegionType to duplicate.", field: "annotation_types");

            var created = seed.Duplicate(name) as FilledRegionType;
            if (created == null)
                throw new BimmuxException("REVIT_API_ERROR", $"Failed duplicating FilledRegionType '{name}'.");

            ApplyFilledRegionTypeProperties(b, created, def, name, annCtx);
            ElementTracker.WriteDrawingMeta(created, adopted: false, frameJson: "type:filled_region");
            annCtx.FilledRegionTypesByName[name] = created;
        }

        internal static bool ShouldSkipModelPatternForFilledRegionBackground(bool hasDraftingPattern, bool hasModelPattern)
        {
            return !hasDraftingPattern && hasModelPattern;
        }

        private static void ApplyFilledRegionTypeProperties(
            BimBuildContext b,
            FilledRegionType frt,
            Dictionary<string, object> def,
            string name,
            DrawingAnnotationContext annCtx)
        {
            if (def.ContainsKey("masking"))
                frt.IsMasking = JsonCodec.GetBool(def, "masking", false);

            if (def.TryGetValue("foreground", out var fgObj))
            {
                if (fgObj == null)
                {
                    frt.ForegroundPatternId = ElementId.InvalidElementId;
                }
                else
                {
                    var fgPat = annCtx.FindFillPattern(Convert.ToString(fgObj));
                    if (fgPat != null)
                        frt.ForegroundPatternId = fgPat.Id;
                }
            }

            if (TryReadRgb(def, "foreground_color_rgb", out byte fr, out byte fg, out byte fb))
                frt.ForegroundPatternColor = new Color(fr, fg, fb);

            if (def.TryGetValue("background", out var bgObj))
            {
                if (bgObj == null)
                {
                    frt.BackgroundPatternId = ElementId.InvalidElementId;
                }
                else
                {
                    string bgName = (Convert.ToString(bgObj) ?? string.Empty).Trim();
                    bool hasDrafting = !string.IsNullOrEmpty(bgName) &&
                        annCtx.DraftingFillPatternsByName.TryGetValue(bgName, out var bgDraftingPat) &&
                        bgDraftingPat != null && bgDraftingPat.IsValidObject;
                    if (hasDrafting)
                    {
                        frt.BackgroundPatternId = annCtx.DraftingFillPatternsByName[bgName].Id;
                    }
                    else
                    {
                        bool hasModel = !string.IsNullOrEmpty(bgName) && annCtx.ModelFillPatternsByName.ContainsKey(bgName);
                        if (ShouldSkipModelPatternForFilledRegionBackground(hasDrafting, hasModel))
                        {
                            AddDrawingTypeWarning(b, "DRAWING_TYPE_SIMPLIFIED", "filled_region", name,
                                $"FilledRegionType '{name}' background pattern '{bgName}' is a Model fill pattern; Revit requires a Drafting pattern for BackgroundPatternId, so background was skipped.");
                        }
                    }
                }
            }

            if (TryReadRgb(def, "background_color_rgb", out byte br, out byte bg, out byte bb))
                frt.BackgroundPatternColor = new Color(br, bg, bb);
        }

        // ------------------------------------------------------------------
        // Phase 1 Drawing Items (text_note, detail_line, filled_region, revision_cloud)
        // ------------------------------------------------------------------

        internal static DrawingItemApplyResult UpsertDrawingItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            Dictionary<string, DrawingViewFrame> viewFramesByKey,
            DrawingAnnotationContext annCtx,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash,
            bool forceRecreate = false)
        {
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string kind = (JsonCodec.GetString(itemObj, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            if (!IsSupportedDrawingItemKind(kind))
            {
                throw new BimmuxException(
                    "DRAWING_UNSUPPORTED",
                    $"Drawing item kind '{kind}' is not supported (supported: text_note, detail_line, filled_region, revision_cloud, tag, spot, dimension, viewport, annotation_symbol).",
                    hint: "Use one of the IR v0.4 drawing item kinds.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "kind");
            }

            if (kind == "viewport")
                return UpsertViewportItem(b, itemObj, viewFramesByKey, tracked, drawingsSourceId, contentHash, forceRecreate);

            string viewKey = JsonCodec.GetString(itemObj, "view_key", string.Empty)?.Trim() ?? string.Empty;
            if (!viewFramesByKey.TryGetValue(viewKey, out var frame) || frame?.View == null || !frame.View.IsValidObject)
            {
                throw new BimmuxException(
                    "DRAWING_VIEW_MISSING",
                    $"Drawing item '{syncKey}' references unresolved view_key '{viewKey}'.",
                    hint: "Ensure the owning view is defined in drawings.views[] and succeeded before items run.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "view_key");
            }

            switch (kind)
            {
                case "text_note":
                    return UpsertTextNoteItem(b, itemObj, frame, annCtx, tracked, drawingsSourceId, contentHash);
                case "detail_line":
                    return UpsertDetailLineItem(b, itemObj, frame, annCtx, tracked, drawingsSourceId, contentHash);
                case "filled_region":
                    return UpsertFilledRegionItem(b, itemObj, frame, annCtx, tracked, drawingsSourceId, contentHash);
                case "revision_cloud":
                    return UpsertRevisionCloudItem(b, itemObj, frame, annCtx, tracked, drawingsSourceId, contentHash);
                case "annotation_symbol":
                    return UpsertAnnotationSymbolItem(b, itemObj, frame, tracked, drawingsSourceId, contentHash);
                case "tag":
                    return UpsertTagItem(b, itemObj, frame, tracked, drawingsSourceId, contentHash, forceRecreate);
                case "spot":
                    return UpsertSpotItem(b, itemObj, frame, tracked, drawingsSourceId, contentHash, forceRecreate);
                case "dimension":
                    return UpsertDimensionItem(b, itemObj, frame, tracked, drawingsSourceId, contentHash, forceRecreate);
                default:
                    throw new BimmuxException("DRAWING_UNSUPPORTED", $"Unsupported drawing item kind '{kind}'.", syncKey: syncKey);
            }
        }

        private static TextNoteType ResolveTextNoteTypeForNote(
            BimBuildContext b,
            DrawingAnnotationContext annCtx,
            string typeName,
            double? sizeMm,
            string syncKey)
        {
            string baseName = (typeName ?? string.Empty).Trim();
            TextNoteType baseType = null;
            if (!string.IsNullOrEmpty(baseName) &&
                annCtx.TextTypesByName.TryGetValue(baseName, out var candidateBase) &&
                candidateBase != null && candidateBase.IsValidObject)
            {
                baseType = candidateBase;
            }

            if (baseType == null)
            {
                var fallbackBase = annCtx.TextTypesByName.Values.FirstOrDefault(t => t != null && t.IsValidObject);
                if (b.FallbackTypes && fallbackBase != null)
                {
                    baseType = fallbackBase;
                    if (!string.IsNullOrEmpty(baseName))
                        AddFallbackWarning(b, syncKey, "TextNoteType", baseName, baseType.Name);
                }
                else
                {
                    throw MissingTypeEx("TextNoteType", baseName, syncKey, annCtx.TextTypesByName.Keys);
                }
            }

            if (!sizeMm.HasValue || sizeMm.Value <= 0.0)
                return baseType;

            string variantName = ViewCoordProjector.FormatTextSizeVariantName(baseType.Name, sizeMm.Value);
            if (annCtx.TextTypesByName.TryGetValue(variantName, out var existingVariant) &&
                existingVariant != null && existingVariant.IsValidObject)
                return existingVariant;

            var created = baseType.Duplicate(variantName) as TextNoteType;
            if (created == null)
                throw new BimmuxException("REVIT_API_ERROR", $"Failed duplicating TextNoteType variant '{variantName}'.", syncKey: syncKey);

            var szParam = created.get_Parameter(BuiltInParameter.TEXT_SIZE);
            if (szParam != null && !szParam.IsReadOnly)
                szParam.Set(sizeMm.Value * ViewCoordProjector.FeetPerMm);

            ElementTracker.WriteDrawingMeta(created, adopted: false, frameJson: "type:text");
            annCtx.TextTypesByName[variantName] = created;
            return created;
        }

        private static DrawingItemApplyResult UpsertTextNoteItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            DrawingAnnotationContext annCtx,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);

            if (!itemObj.TryGetValue("at", out var atRaw) || !TryReadPoint2(atRaw, out double ax, out double ay))
                throw new BimmuxException("INVALID_DRAWING", $"text_note '{syncKey}' requires valid 'at' [x, y].", syncKey: syncKey, field: "at");

            string rawText = JsonCodec.GetString(itemObj, "text", string.Empty) ?? string.Empty;
            string revitText = ViewCoordProjector.NormalizeTextToRevit(rawText);
            if (string.IsNullOrWhiteSpace(revitText))
                throw new BimmuxException("INVALID_DRAWING", $"text_note '{syncKey}' text must not be blank.", syncKey: syncKey, field: "text");

            string typeName = JsonCodec.GetString(itemObj, "type_name", string.Empty);
            double? sizeMm = null;
            if (itemObj.TryGetValue("size_mm", out var szObj) && szObj != null)
                sizeMm = Convert.ToDouble(szObj, CultureInfo.InvariantCulture);

            double angleDeg = itemObj.TryGetValue("angle_deg", out var angObj) && angObj != null
                ? Convert.ToDouble(angObj, CultureInfo.InvariantCulture)
                : 0.0;

            var textType = ResolveTextNoteTypeForNote(b, annCtx, typeName, sizeMm, syncKey);
            XYZ pos = frame.ProjectPoint(ax, ay, b.Ctx);
            double rotRad = frame.ProjectAngleToRevitRad(angleDeg, b.Ctx);

            tracked.TryGetValue(syncKey, out var existingRec);
            TextNote existingNote = existingRec?.Element as TextNote;
            string action = "created";

            if (existingNote != null && existingNote.IsValidObject)
            {
                doc.Delete(existingNote.Id);
                action = "recreated";
            }

            var opts = new TextNoteOptions(textType.Id)
            {
                HorizontalAlignment = HorizontalTextAlignment.Left,
                VerticalAlignment = VerticalTextAlignment.Top,
                Rotation = rotRad
            };

            TextNote note;
            var extObj = JsonCodec.FindObject(itemObj, "extensions");
            if (extObj != null && extObj.TryGetValue("width_mm", out var widthMmObj) && widthMmObj != null)
            {
                double reqWidthFt = Convert.ToDouble(widthMmObj, CultureInfo.InvariantCulture) * ViewCoordProjector.FeetPerMm;
                double minW = TextNote.GetMinimumAllowedWidth(doc, textType.Id);
                double maxW = TextNote.GetMaximumAllowedWidth(doc, textType.Id);
                double clampedW = Math.Max(minW, Math.Min(maxW, reqWidthFt));
                note = TextNote.Create(doc, frame.View.Id, pos, clampedW, revitText, opts);
            }
            else
            {
                note = TextNote.Create(doc, frame.View.Id, pos, revitText, opts);
            }

            // Apply optional FormattedText runs if supplied in extensions.runs
            if (extObj != null && extObj.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runsList && runsList.Count > 0)
            {
                ApplyFormattedTextRuns(note, revitText, runsList);
            }

            // Apply leader after Regenerate() so Revit computes valid Anchor/Elbow geometry
            var leaderObj = JsonCodec.FindObject(itemObj, "leader");
            if (leaderObj != null && leaderObj.TryGetValue("to", out var toRaw) && TryReadPoint2(toRaw, out double lx, out double ly))
            {
                string style = (JsonCodec.GetString(leaderObj, "style", "straight") ?? "straight").Trim().ToLowerInvariant();
                bool toLeft = lx < ax;
                TextNoteLeaderTypes leaderType = style == "curved"
                    ? (toLeft ? TextNoteLeaderTypes.TNLT_ARC_L : TextNoteLeaderTypes.TNLT_ARC_R)
                    : (toLeft ? TextNoteLeaderTypes.TNLT_STRAIGHT_L : TextNoteLeaderTypes.TNLT_STRAIGHT_R);

                Leader leader = note.AddLeader(leaderType);
                doc.Regenerate();

                XYZ endPt = frame.ProjectPoint(lx, ly, b.Ctx);
                leader.End = endPt;

                if (style == "two_segment")
                {
                    double shoulderU = ax + (lx - ax) * 0.35;
                    leader.Elbow = frame.ProjectPoint(shoulderU, ay, b.Ctx);
                }
                else if (style == "straight")
                {
                    var anchor = leader.Anchor;
                    leader.Elbow = new XYZ(
                        0.5 * (anchor.X + endPt.X),
                        0.5 * (anchor.Y + endPt.Y),
                        0.5 * (anchor.Z + endPt.Z));
                }
            }

            ElementTracker.Write(note, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(note, adopted: false, frameJson: string.Empty);

            var res = new DrawingItemApplyResult { Action = action };
            res.Elements.Add(note);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        private static void ApplyFormattedTextRuns(TextNote note, string revitText, IList<object> runs)
        {
            var ft = note.GetFormattedText();
            int len = revitText.Length;
            bool modified = false;
            foreach (var rawRun in runs)
            {
                if (!(rawRun is Dictionary<string, object> r))
                    continue;
                int start = Math.Max(0, JsonCodec.GetInt(r, "start", 0));
                int length = JsonCodec.GetInt(r, "length", 0);
                if (length <= 0 || start >= len)
                    continue;
                if (start + length > len)
                    length = len - start;
                var range = new TextRange(start, length);
                if (r.ContainsKey("bold"))
                {
                    ft.SetBoldStatus(range, JsonCodec.GetBool(r, "bold", false));
                    modified = true;
                }
                if (r.ContainsKey("italic"))
                {
                    ft.SetItalicStatus(range, JsonCodec.GetBool(r, "italic", false));
                    modified = true;
                }
                if (r.ContainsKey("underline"))
                {
                    ft.SetUnderlineStatus(range, JsonCodec.GetBool(r, "underline", false));
                    modified = true;
                }
            }
            if (modified)
                note.SetFormattedText(ft);
        }

        private static GraphicsStyle ResolveLineStyle(
            BimBuildContext b,
            DrawingAnnotationContext annCtx,
            string styleName,
            string syncKey,
            bool allowInvisibleIfNull)
        {
            if (string.IsNullOrWhiteSpace(styleName))
            {
                if (allowInvisibleIfNull)
                    return annCtx.InvisibleLineStyle;
                return annCtx.LineStylesByName.Values.FirstOrDefault();
            }

            string key = styleName.Trim();
            if (annCtx.LineStylesByName.TryGetValue(key, out var exact))
                return exact;

            if (b.FallbackTypes && annCtx.LineStylesByName.Count > 0)
            {
                var fb = annCtx.LineStylesByName.Values.First();
                AddFallbackWarning(b, syncKey, "LineStyle", key, fb.Name);
                return fb;
            }

            throw MissingTypeEx("LineStyle", key, syncKey, annCtx.LineStylesByName.Keys);
        }

        private static DrawingItemApplyResult UpsertDetailLineItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            DrawingAnnotationContext annCtx,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string styleName = JsonCodec.GetString(itemObj, "style", string.Empty);
            var lineStyle = ResolveLineStyle(b, annCtx, styleName, syncKey, allowInvisibleIfNull: false);

            var rawCurves = itemObj.TryGetValue("curves", out var cObj) ? cObj as IList<object> : null;
            if (rawCurves == null || rawCurves.Count == 0)
                throw new BimmuxException("INVALID_DRAWING", $"detail_line '{syncKey}' requires at least one curve.", syncKey: syncKey, field: "curves");

            var revitCurves = new List<Curve>(rawCurves.Count);
            int skippedShort = 0;
            for (int i = 0; i < rawCurves.Count; i++)
            {
                if (!(rawCurves[i] is Dictionary<string, object> cDict))
                    continue;
                var built = BuildProjected2DCurves(cDict, frame, b.Ctx, b.ShortCurveTol, splitClosedForLoop: false, out bool wasShort);
                if (wasShort)
                {
                    skippedShort++;
                    continue;
                }
                revitCurves.AddRange(built);
            }

            if (skippedShort > 0)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_SHORT_CURVE_SKIPPED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Skipped {skippedShort} detail_line segment(s) shorter than Revit ShortCurveTolerance."
                });
            }

            if (revitCurves.Count == 0)
            {
                throw new BimmuxException(
                    "SHORT_CURVE",
                    $"detail_line '{syncKey}' had no curves longer than Revit ShortCurveTolerance.",
                    syncKey: syncKey,
                    field: "curves");
            }

            // Collect existing tracked segments for this base sync_key (bare or <sync_key>#<i>)
            var existingByKey = new Dictionary<string, TrackRecord>(StringComparer.Ordinal);
            foreach (var kv in tracked)
            {
                if (string.Equals(ViewCoordProjector.GetBaseSyncKey(kv.Key), syncKey, StringComparison.Ordinal))
                    existingByKey[kv.Key] = kv.Value;
            }

            bool hadAnyExisting = existingByKey.Values.Any(r => r?.Element != null && r.Element.IsValidObject);
            string action = hadAnyExisting ? "updated_in_place" : "created";
            var res = new DrawingItemApplyResult { Action = action };
            var newKeys = new HashSet<string>(StringComparer.Ordinal);

            for (int i = 0; i < revitCurves.Count; i++)
            {
                string segKey = revitCurves.Count == 1 ? syncKey : ViewCoordProjector.BuildSubKey(syncKey, i);
                newKeys.Add(segKey);

                if (existingByKey.TryGetValue(segKey, out var priorRec) &&
                    priorRec?.Element != null && priorRec.Element.IsValidObject)
                {
                    doc.Delete(priorRec.Element.Id);
                }

                var dc = doc.Create.NewDetailCurve(frame.View, revitCurves[i]);
                if (lineStyle != null)
                    dc.LineStyle = lineStyle;

                ElementTracker.Write(dc, segKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
                ElementTracker.WriteDrawingMeta(dc, adopted: false, frameJson: string.Empty);

                res.Elements.Add(dc);
                res.TrackedKeys.Add(segKey);
                b.ElementsBySyncKey[segKey] = dc;
            }

            if (res.Elements.Count > 0)
                b.ElementsBySyncKey[syncKey] = res.Elements[0];

            if (hadAnyExisting)
            {
                b.RecreatedSyncKeys.Add(syncKey);
                foreach (var tk in res.TrackedKeys)
                    b.RecreatedSyncKeys.Add(tk);
            }

            // Clean up old tail segments (<sync_key>#<k> where k >= count, or stale bare/indexed counterpart)
            foreach (var kv in existingByKey)
            {
                if (newKeys.Contains(kv.Key))
                    continue;
                if (kv.Value?.Element != null && kv.Value.Element.IsValidObject)
                    doc.Delete(kv.Value.Element.Id);
            }

            return res;
        }

        private static DrawingItemApplyResult UpsertFilledRegionItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            DrawingAnnotationContext annCtx,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            string typeName = JsonCodec.GetString(itemObj, "type_name", string.Empty)?.Trim() ?? string.Empty;

            if (!annCtx.FilledRegionTypesByName.TryGetValue(typeName, out var frType))
            {
                if (b.FallbackTypes && annCtx.FilledRegionTypesByName.Count > 0)
                {
                    frType = annCtx.FilledRegionTypesByName.Values.First();
                    if (!string.IsNullOrEmpty(typeName))
                        AddFallbackWarning(b, syncKey, "FilledRegionType", typeName, frType.Name);
                }
                else
                {
                    throw MissingTypeEx("FilledRegionType", typeName, syncKey, annCtx.FilledRegionTypesByName.Keys);
                }
            }

            var rawLoops = itemObj.TryGetValue("loops", out var lObj) ? lObj as IList<object> : null;
            if (rawLoops == null || rawLoops.Count == 0)
                throw new BimmuxException("INVALID_DRAWING", $"filled_region '{syncKey}' requires at least one closed loop.", syncKey: syncKey, field: "loops");

            var curveLoops = new List<CurveLoop>(rawLoops.Count);
            foreach (var rawLoop in rawLoops)
            {
                if (!(rawLoop is IList<object> curveList) || curveList.Count == 0)
                    continue;
                curveLoops.Add(BuildProjectedCurveLoop(curveList, frame, b.Ctx, b.ShortCurveTol, syncKey, b.Warnings));
            }

            if (curveLoops.Count == 0)
                throw new BimmuxException("INVALID_DRAWING", $"filled_region '{syncKey}' produced 0 valid CurveLoops.", syncKey: syncKey, field: "loops");

            tracked.TryGetValue(syncKey, out var existingRec);
            string action = "created";
            if (existingRec?.Element != null && existingRec.Element.IsValidObject)
            {
                doc.Delete(existingRec.Element.Id);
                action = "recreated";
            }

            var fr = FilledRegion.Create(doc, frType.Id, frame.View.Id, curveLoops);

            string boundaryStyleName = itemObj.TryGetValue("boundary_style", out var bsObj) && bsObj != null
                ? Convert.ToString(bsObj)?.Trim()
                : null;
            var boundaryGs = ResolveLineStyle(b, annCtx, boundaryStyleName, syncKey, allowInvisibleIfNull: true);
            if (boundaryGs != null)
                fr.SetLineStyleId(boundaryGs.Id);

            ElementTracker.Write(fr, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(fr, adopted: false, frameJson: string.Empty);

            var res = new DrawingItemApplyResult { Action = action };
            res.Elements.Add(fr);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        private static ElementId ResolveOrCreateRevisionId(Document doc, string requestedRevision)
        {
            string targetDesc = string.IsNullOrWhiteSpace(requestedRevision) ? null : requestedRevision.Trim();
            var unissued = new FilteredElementCollector(doc)
                .OfClass(typeof(Revision))
                .Cast<Revision>()
                .Where(r => r != null && r.IsValidObject && !r.Issued)
                .OrderBy(r => r.SequenceNumber)
                .ToList();

            if (!string.IsNullOrEmpty(targetDesc))
            {
                var exact = unissued.FirstOrDefault(r =>
                    string.Equals(r.Description?.Trim(), targetDesc, StringComparison.OrdinalIgnoreCase));
                if (exact != null)
                    return exact.Id;

                var created = Revision.Create(doc);
                created.Description = targetDesc;
                return created.Id;
            }

            var bimmuxRev = unissued.FirstOrDefault(r =>
                string.Equals(r.Description?.Trim(), "bimmux", StringComparison.OrdinalIgnoreCase));
            if (bimmuxRev != null)
                return bimmuxRev.Id;

            if (unissued.Count > 0)
                return unissued[unissued.Count - 1].Id;

            var fresh = Revision.Create(doc);
            fresh.Description = "bimmux";
            return fresh.Id;
        }

        private static DrawingItemApplyResult UpsertRevisionCloudItem(
            BimBuildContext b,
            Dictionary<string, object> itemObj,
            DrawingViewFrame frame,
            DrawingAnnotationContext annCtx,
            Dictionary<string, TrackRecord> tracked,
            string drawingsSourceId,
            string contentHash)
        {
            var doc = b.Doc;
            string syncKey = JsonCodec.GetString(itemObj, "sync_key", string.Empty);
            var rawCurves = itemObj.TryGetValue("curves", out var cObj) ? cObj as IList<object> : null;
            if (rawCurves == null || rawCurves.Count == 0)
                throw new BimmuxException("INVALID_DRAWING", $"revision_cloud '{syncKey}' requires at least one curve.", syncKey: syncKey, field: "curves");

            var curves = new List<Curve>(rawCurves.Count);
            int skippedShort = 0;
            foreach (var item in rawCurves)
            {
                if (!(item is Dictionary<string, object> cDict))
                    continue;
                var built = BuildProjected2DCurves(cDict, frame, b.Ctx, b.ShortCurveTol, splitClosedForLoop: true, out bool wasShort);
                if (wasShort)
                {
                    skippedShort++;
                    continue;
                }
                curves.AddRange(built);
            }

            if (skippedShort > 0)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_SHORT_CURVE_SKIPPED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Skipped {skippedShort} revision_cloud segment(s) shorter than Revit ShortCurveTolerance."
                });
            }

            if (curves.Count == 0)
                throw new BimmuxException("SHORT_CURVE", $"revision_cloud '{syncKey}' has 0 valid curves.", syncKey: syncKey, field: "curves");

            string revDesc = itemObj.TryGetValue("revision", out var revObj) && revObj != null
                ? Convert.ToString(revObj)
                : null;
            ElementId revId = ResolveOrCreateRevisionId(doc, revDesc);

            tracked.TryGetValue(syncKey, out var existingRec);
            string action = "created";
            if (existingRec?.Element != null && existingRec.Element.IsValidObject)
            {
                doc.Delete(existingRec.Element.Id);
                action = "recreated";
            }

            var cloud = RevisionCloud.Create(doc, frame.View, revId, curves);

            // Apply per-element graphic override matching requested OST_Lines style (P7)
            string appliedStyleName = null;
            string reqStyleName = JsonCodec.GetString(itemObj, "style")?.Trim();
            if (!string.IsNullOrEmpty(reqStyleName))
            {
                if (annCtx.LineStylesByName.TryGetValue(reqStyleName, out var styleGs) &&
                    styleGs != null && styleGs.GraphicsStyleCategory != null)
                {
                    var cat = styleGs.GraphicsStyleCategory;
                    var ogs = new OverrideGraphicSettings();
                    if (cat.LineColor != null && cat.LineColor.IsValid)
                        ogs.SetProjectionLineColor(cat.LineColor);
                    int? weight = cat.GetLineWeight(GraphicsStyleType.Projection);
                    if (weight.HasValue && weight.Value >= 1 && weight.Value <= 16)
                        ogs.SetProjectionLineWeight(weight.Value);
                    var patId = cat.GetLinePatternId(GraphicsStyleType.Projection);
                    if (patId != null && patId != ElementId.InvalidElementId)
                        ogs.SetProjectionLinePatternId(patId);
                    try
                    {
                        frame.View.SetElementOverrides(cloud.Id, ogs);
                        appliedStyleName = cat.Name;
                    }
                    catch (Exception ex)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "drawings",
                            ["severity"] = "warning",
                            ["code"] = "DRAWING_LINE_STYLE_OVERRIDE_FAILED",
                            ["sync_key"] = syncKey,
                            ["style"] = reqStyleName,
                            ["message"] = $"Could not apply line style override '{reqStyleName}' to revision_cloud '{syncKey}': {ex.Message}"
                        });
                    }
                }
                else
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "drawings",
                        ["severity"] = "warning",
                        ["code"] = "DRAWING_LINE_STYLE_MISSING",
                        ["sync_key"] = syncKey,
                        ["style"] = reqStyleName,
                        ["message"] = $"Line style '{reqStyleName}' for revision_cloud '{syncKey}' was not found in OST_Lines; keeping default revision cloud graphics."
                    });
                }
            }

            // Warn when IR arc_length differs significantly from document-controlled RevisionCloudSpacing (P7)
            if (itemObj.TryGetValue("arc_length", out var alObj) && alObj != null)
            {
                try
                {
                    double reqArcIr = Convert.ToDouble(alObj, CultureInfo.InvariantCulture);
                    double reqArcMm = reqArcIr * frame.UnitsToFeet(b.Ctx) * ViewCoordProjector.MmPerFoot;
                    var revSettings = RevisionSettings.GetRevisionSettings(doc);
                    if (revSettings != null && revSettings.RevisionCloudSpacing > 1e-6)
                    {
                        int effScale = frame.Kind == "sheet" ? 1 : Math.Max(1, frame.View.Scale);
                        double actualArcMm = ViewCoordProjector.PaperFeetToModelMm(revSettings.RevisionCloudSpacing, effScale);
                        if (ViewCoordProjector.DoesRevisionCloudArcLengthDrift(reqArcMm, actualArcMm))
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "drawings",
                                ["severity"] = "warning",
                                ["code"] = "DRAWING_REVCLOUD_ARC_LENGTH_DOC_CONTROLLED",
                                ["sync_key"] = syncKey,
                                ["requested_mm"] = Math.Round(reqArcMm, 2),
                                ["actual_mm"] = Math.Round(actualArcMm, 2),
                                ["message"] = $"Revision cloud '{syncKey}' requested arc_length={reqArcMm:F1} mm, but Revit controls cloud arc spacing at document level (effective {actualArcMm:F1} mm at 1:{effScale})."
                            });
                        }
                    }
                }
                catch { }
            }

            string rcMetaJson = !string.IsNullOrEmpty(appliedStyleName)
                ? JsonCodec.Serialize(new Dictionary<string, object>(StringComparer.Ordinal) { ["style"] = appliedStyleName })
                : string.Empty;

            ElementTracker.Write(cloud, syncKey, drawingsSourceId, contentHash, ElementTracker.OriginOwnerBimmuxCreated);
            ElementTracker.WriteDrawingMeta(cloud, adopted: false, frameJson: rcMetaJson);

            var res = new DrawingItemApplyResult { Action = action };
            res.Elements.Add(cloud);
            res.TrackedKeys.Add(syncKey);
            return res;
        }

        // ------------------------------------------------------------------
        // 2D Curve <-> Revit Curve on View Plane
        // ------------------------------------------------------------------

        internal static List<Curve> BuildProjected2DCurves(
            Dictionary<string, object> curveObj,
            DrawingViewFrame frame,
            CoordContext ctx,
            double shortCurveTol,
            bool splitClosedForLoop,
            out bool skippedShort)
        {
            skippedShort = false;
            var result = new List<Curve>();
            if (curveObj == null)
                return result;

            string type = (JsonCodec.GetString(curveObj, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            double scaleToFt = frame.UnitsToFeet(ctx);

            switch (type)
            {
                case "line":
                {
                    if (!curveObj.TryGetValue("start", out var sRaw) || !TryReadPoint2(sRaw, out double sx, out double sy) ||
                        !curveObj.TryGetValue("end", out var eRaw) || !TryReadPoint2(eRaw, out double ex, out double ey))
                        throw new ArgumentException("2D line curve requires start and end [x, y].");

                    XYZ p0 = frame.ProjectPoint(sx, sy, ctx);
                    XYZ p1 = frame.ProjectPoint(ex, ey, ctx);
                    if (p0.DistanceTo(p1) <= shortCurveTol)
                    {
                        skippedShort = true;
                        return result;
                    }
                    result.Add(Line.CreateBound(p0, p1));
                    return result;
                }
                case "arc":
                {
                    if (!curveObj.TryGetValue("start", out var sRaw) || !TryReadPoint2(sRaw, out double sx, out double sy) ||
                        !curveObj.TryGetValue("mid", out var mRaw) || !TryReadPoint2(mRaw, out double mx, out double my) ||
                        !curveObj.TryGetValue("end", out var eRaw) || !TryReadPoint2(eRaw, out double ex, out double ey))
                        throw new ArgumentException("2D arc curve requires start, mid, and end [x, y].");

                    XYZ p0 = frame.ProjectPoint(sx, sy, ctx);
                    XYZ pMid = frame.ProjectPoint(mx, my, ctx);
                    XYZ p1 = frame.ProjectPoint(ex, ey, ctx);
                    if (p0.DistanceTo(p1) <= shortCurveTol || p0.DistanceTo(pMid) <= shortCurveTol || pMid.DistanceTo(p1) <= shortCurveTol)
                    {
                        skippedShort = true;
                        return result;
                    }
                    result.Add(Arc.Create(p0, p1, pMid));
                    return result;
                }
                case "circle":
                {
                    if (!curveObj.TryGetValue("centre", out var cRaw) || !TryReadPoint2(cRaw, out double cx, out double cy) ||
                        !curveObj.TryGetValue("radius", out var rRaw) || rRaw == null)
                        throw new ArgumentException("2D circle curve requires centre [x, y] and radius.");

                    double radFt = Convert.ToDouble(rRaw, CultureInfo.InvariantCulture) * scaleToFt;
                    if (radFt <= shortCurveTol)
                    {
                        skippedShort = true;
                        return result;
                    }

                    XYZ center = frame.ProjectPoint(cx, cy, ctx);
                    XYZ xAxis = frame.GetPlaneRight(ctx);
                    XYZ yAxis = frame.GetPlaneUp(ctx);
                    if (splitClosedForLoop)
                    {
                        result.Add(Arc.Create(center, radFt, 0.0, Math.PI, xAxis, yAxis));
                        result.Add(Arc.Create(center, radFt, Math.PI, 2.0 * Math.PI, xAxis, yAxis));
                    }
                    else
                    {
                        result.Add(Arc.Create(center, radFt, 0.0, 2.0 * Math.PI, xAxis, yAxis));
                    }
                    return result;
                }
                case "ellipse":
                {
                    if (!curveObj.TryGetValue("centre", out var cRaw) || !TryReadPoint2(cRaw, out double cx, out double cy) ||
                        !curveObj.TryGetValue("radii", out var radRaw) || !TryReadPoint2(radRaw, out double rxIr, out double ryIr))
                        throw new ArgumentException("2D ellipse curve requires centre [x, y] and radii [a, b].");

                    double rxFt = rxIr * scaleToFt;
                    double ryFt = ryIr * scaleToFt;
                    if (rxFt <= shortCurveTol || ryFt <= shortCurveTol)
                    {
                        skippedShort = true;
                        return result;
                    }

                    double rotDeg = curveObj.TryGetValue("rotation_deg", out var rotObj) && rotObj != null
                        ? Convert.ToDouble(rotObj, CultureInfo.InvariantCulture)
                        : 0.0;
                    double rotRad = rotDeg * (Math.PI / 180.0);

                    XYZ baseX = frame.GetPlaneRight(ctx);
                    XYZ baseY = frame.GetPlaneUp(ctx);
                    double cRot = Math.Cos(rotRad);
                    double sRot = Math.Sin(rotRad);
                    XYZ xAxis = (baseX * cRot + baseY * sRot).Normalize();
                    XYZ yAxis = (-baseX * sRot + baseY * cRot).Normalize();
                    XYZ center = frame.ProjectPoint(cx, cy, ctx);

                    double startDeg = 0.0, endDeg = 0.0;
                    bool hasSpan = curveObj.TryGetValue("span_deg", out var spanRaw) && spanRaw != null &&
                                   TryReadPoint2(spanRaw, out startDeg, out endDeg);
                    if (hasSpan)
                    {
                        double p0 = startDeg * (Math.PI / 180.0);
                        double p1 = endDeg * (Math.PI / 180.0);
                        if (Math.Abs(p1 - p0) <= 1e-6)
                        {
                            skippedShort = true;
                            return result;
                        }
                        if (p1 < p0) p1 += 2.0 * Math.PI;
                        result.Add(Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, p0, p1));
                    }
                    else if (splitClosedForLoop)
                    {
                        result.Add(Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, 0.0, Math.PI));
                        result.Add(Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, Math.PI, 2.0 * Math.PI));
                    }
                    else
                    {
                        result.Add(Ellipse.CreateCurve(center, rxFt, ryFt, xAxis, yAxis, 0.0, 2.0 * Math.PI));
                    }
                    return result;
                }
                case "spline":
                {
                    var rawPts = curveObj.TryGetValue("control_points", out var cpObj) ? cpObj as IList<object> : null;
                    if (rawPts == null || rawPts.Count < 2)
                        throw new ArgumentException("2D spline curve requires at least 2 control_points.");

                    var pts = new List<XYZ>(rawPts.Count);
                    foreach (var pRaw in rawPts)
                    {
                        if (TryReadPoint2(pRaw, out double px, out double py))
                            pts.Add(frame.ProjectPoint(px, py, ctx));
                    }
                    if (pts.Count < 2)
                    {
                        skippedShort = true;
                        return result;
                    }
                    if (pts.Count == 2)
                    {
                        if (pts[0].DistanceTo(pts[1]) <= shortCurveTol)
                        {
                            skippedShort = true;
                            return result;
                        }
                        result.Add(Line.CreateBound(pts[0], pts[1]));
                        return result;
                    }

                    var weights = Enumerable.Repeat(1.0, pts.Count).ToList();
                    if (curveObj.TryGetValue("knots", out var kObj) && kObj is IList<object> kList && kList.Count >= pts.Count + 2)
                    {
                        var knots = new List<double>(kList.Count);
                        foreach (var k in kList)
                            knots.Add(Convert.ToDouble(k, CultureInfo.InvariantCulture));
                        int deg = knots.Count - pts.Count - 1;
                        if (deg >= 1 && deg <= Math.Min(3, pts.Count - 1))
                        {
                            result.Add(NurbSpline.CreateCurve(deg, knots, pts, weights));
                            return result;
                        }
                    }

                    result.Add(HermiteSpline.Create(pts, false));
                    return result;
                }
                default:
                    throw new ArgumentException($"Unsupported 2D curve type '{type}'.");
            }
        }

        private static CurveLoop BuildProjectedCurveLoop(
            IList<object> rawCurves,
            DrawingViewFrame frame,
            CoordContext ctx,
            double shortCurveTol,
            string syncKey,
            List<Dictionary<string, object>> warnings)
        {
            var curves = new List<Curve>(rawCurves.Count);
            int skippedShort = 0;
            foreach (var item in rawCurves)
            {
                if (!(item is Dictionary<string, object> cDict))
                    continue;
                var built = BuildProjected2DCurves(cDict, frame, ctx, shortCurveTol, splitClosedForLoop: true, out bool wasShort);
                if (wasShort)
                {
                    skippedShort++;
                    continue;
                }
                curves.AddRange(built);
            }

            if (skippedShort > 0)
            {
                warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "drawings",
                    ["severity"] = "warning",
                    ["code"] = "DRAWING_SHORT_CURVE_SKIPPED",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Skipped {skippedShort} filled_region loop segment(s) shorter than Revit ShortCurveTolerance."
                });
            }

            if (curves.Count == 0)
                throw new BimmuxException("UNCLOSED_LOOP", $"filled_region '{syncKey}' loop has 0 valid curves.", syncKey: syncKey, field: "loops");

            double snapTol = 5.0 * ViewCoordProjector.FeetPerMm;
            for (int i = 0; i < curves.Count; i++)
            {
                int next = (i + 1) % curves.Count;
                var endA = curves[i].GetEndPoint(1);
                var startB = curves[next].GetEndPoint(0);
                double gap = endA.DistanceTo(startB);
                if (gap > snapTol)
                {
                    double gapMm = Math.Round(gap * ViewCoordProjector.MmPerFoot, 2);
                    throw new BimmuxException(
                        "UNCLOSED_LOOP",
                        $"filled_region '{syncKey}' loop gap of {gapMm} mm exceeds 5 mm closure tolerance.",
                        syncKey: syncKey,
                        field: "loops");
                }
                if (gap > 1e-9 && curves[next] is Line nextLine)
                {
                    var endB = nextLine.GetEndPoint(1);
                    if (endA.DistanceTo(endB) > shortCurveTol)
                        curves[next] = Line.CreateBound(endA, endB);
                }
            }

            var loop = new CurveLoop();
            foreach (var c in curves)
                loop.Append(c);
            return loop;
        }

        internal static Dictionary<string, object> UnprojectCurveTo2D(Curve c, DrawingViewFrame frame, CoordContext ctx)
        {
            if (c == null)
                return null;

            double scaleToFt = frame.UnitsToFeet(ctx);
            List<object> Pt2(XYZ p)
            {
                var (u, v) = frame.UnprojectPoint(p, ctx);
                return new List<object> { Math.Round(u, 4), Math.Round(v, 4) };
            }

            if (c is Line line && line.IsBound)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = Pt2(line.GetEndPoint(0)),
                    ["end"] = Pt2(line.GetEndPoint(1))
                };
            }

            if (c is Arc arc)
            {
                bool isFullCircle = !arc.IsBound || arc.GetEndPoint(0).DistanceTo(arc.GetEndPoint(1)) <= 1e-4;
                if (isFullCircle)
                {
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["type"] = "circle",
                        ["centre"] = Pt2(arc.Center),
                        ["radius"] = Math.Round(arc.Radius / scaleToFt, 4)
                    };
                }
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = Pt2(arc.GetEndPoint(0)),
                    ["mid"] = Pt2(arc.Evaluate(0.5, true)),
                    ["end"] = Pt2(arc.GetEndPoint(1))
                };
            }

            if (c is Ellipse ell)
            {
                XYZ planeRight = frame.GetPlaneRight(ctx);
                XYZ planeUp = frame.GetPlaneUp(ctx);
                double rotDeg = Math.Atan2(ell.XDirection.DotProduct(planeUp), ell.XDirection.DotProduct(planeRight)) * (180.0 / Math.PI);
                var dict = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "ellipse",
                    ["centre"] = Pt2(ell.Center),
                    ["radii"] = new List<object>
                    {
                        Math.Round(ell.RadiusX / scaleToFt, 4),
                        Math.Round(ell.RadiusY / scaleToFt, 4)
                    },
                    ["rotation_deg"] = Math.Round(rotDeg, 4)
                };
                if (ell.IsBound && Math.Abs(ell.GetEndParameter(1) - ell.GetEndParameter(0) - 2.0 * Math.PI) > 1e-4)
                {
                    dict["span_deg"] = new List<object>
                    {
                        Math.Round(ell.GetEndParameter(0) * 180.0 / Math.PI, 4),
                        Math.Round(ell.GetEndParameter(1) * 180.0 / Math.PI, 4)
                    };
                }
                else
                {
                    dict["span_deg"] = null;
                }
                return dict;
            }

            if (c is NurbSpline nurbs)
            {
                var pts = new List<object>();
                foreach (var p in nurbs.CtrlPoints)
                    pts.Add(Pt2(p));
                var knots = new List<object>();
                foreach (double k in nurbs.Knots)
                    knots.Add(Math.Round(k, 6));
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "spline",
                    ["control_points"] = pts,
                    ["knots"] = knots
                };
            }

            if (c is HermiteSpline hermite)
            {
                var pts = new List<object>();
                foreach (var p in hermite.ControlPoints)
                    pts.Add(Pt2(p));
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "spline",
                    ["control_points"] = pts,
                    ["knots"] = null
                };
            }

            if (c.IsBound)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = Pt2(c.GetEndPoint(0)),
                    ["end"] = Pt2(c.GetEndPoint(1))
                };
            }

            return null;
        }
    }
}
