using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Curtain walls as an editable Revit assembly: grid from cell sizes, mullions and panels driven by the wall type,
    /// per-cell exceptions, and curtain wall doors/windows that keep their element id across repeated applies.
    ///
    /// IR contract (all positions follow the wall curve from its start, rows go from the base up):
    ///   wall.curtain = { columns:[...], rows:[...], panels:[{column,row,type}], remove_mullions:[{column,row,side}] }
    ///   family_instance.cell = { column, row }  (0-based, with host_sync_key = the curtain wall)
    ///   system_types: kind "mullion", kind "curtain_panel", and kind "wall" with a "curtain" object.
    /// </summary>
    /// <summary>
    /// Aggregates unmatched <c>curtain.panel_parameters_by_type</c> keys to one warning per type name.
    /// </summary>
    internal sealed class CurtainPanelTypeWarningAggregator
    {
        private sealed class Bucket
        {
            public string PanelTypeName;
            public readonly HashSet<string> WallSyncKeys = new HashSet<string>(StringComparer.Ordinal);
            public readonly List<string> SampleSyncKeys = new List<string>(5);
        }

        private readonly Dictionary<string, Bucket> _buckets = new Dictionary<string, Bucket>(StringComparer.OrdinalIgnoreCase);

        public void Record(string panelTypeName, string wallSyncKey)
        {
            if (string.IsNullOrWhiteSpace(panelTypeName))
                return;
            string key = panelTypeName.Trim();
            if (!_buckets.TryGetValue(key, out var b))
            {
                b = new Bucket { PanelTypeName = key };
                _buckets[key] = b;
            }
            string sk = string.IsNullOrWhiteSpace(wallSyncKey) ? "(unnamed)" : wallSyncKey.Trim();
            if (b.WallSyncKeys.Add(sk) && b.SampleSyncKeys.Count < 5)
                b.SampleSyncKeys.Add(sk);
        }

        public int Count => _buckets.Count;

        public void FlushTo(List<Dictionary<string, object>> warnings)
        {
            if (warnings == null || _buckets.Count == 0)
                return;

            foreach (var key in _buckets.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
            {
                var b = _buckets[key];
                int n = b.WallSyncKeys.Count;
                string wallWord = n == 1 ? "wall" : "walls";
                string samplePart = b.SampleSyncKeys.Count == 0
                    ? string.Empty
                    : (n > b.SampleSyncKeys.Count
                        ? $" (e.g. {string.Join(", ", b.SampleSyncKeys)}, ...)"
                        : $" ({string.Join(", ", b.SampleSyncKeys)})");

                var w = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "curtain_wall",
                    ["severity"] = "warning",
                    ["code"] = "CURTAIN_PANEL_TYPE_NOT_FOUND",
                    ["panel_type"] = b.PanelTypeName,
                    ["count"] = n,
                    ["sync_keys"] = b.SampleSyncKeys.Cast<object>().ToList(),
                    ["message"] = $"Panel type '{b.PanelTypeName}' in 'curtain.panel_parameters_by_type' matched no panel on {n} {wallWord}{samplePart}."
                };
                if (b.SampleSyncKeys.Count > 0)
                    w["sync_key"] = b.SampleSyncKeys[0];
                warnings.Add(w);
            }

            _buckets.Clear();
        }
    }

    internal static partial class BimBuilder
    {
        internal const double CurtainGridTolMm = 1.0;

        // ------------------------------------------------------------------
        // Pure-managed helpers (unit-tested without Revit)
        // ------------------------------------------------------------------

        /// <summary>
        /// Converts cell sizes to inner grid line positions. Throws when the sizes do not fill <paramref name="totalMm"/>:
        /// silently stretching the last cell would give the door another width than the IR says.
        /// </summary>
        internal static List<double> CurtainLinePositionsMm(IList<double> cellsMm, double totalMm, string axisName, string syncKey)
        {
            var lines = new List<double>();
            if (cellsMm == null || cellsMm.Count == 0)
                return lines;

            double at = 0.0;
            for (int i = 0; i < cellsMm.Count; i++)
            {
                if (!(cellsMm[i] > CurtainGridTolMm))
                    throw CurtainEx("CURTAIN_GRID_INVALID", $"Curtain wall '{syncKey}': {axisName}[{i}] is {cellsMm[i]:F1} mm; a cell size must be positive.", syncKey);
                at += cellsMm[i];
                if (i < cellsMm.Count - 1)
                    lines.Add(at);
            }
            if (Math.Abs(at - totalMm) > CurtainGridTolMm)
            {
                throw CurtainEx(
                    "CURTAIN_GRID_MISMATCH",
                    $"Curtain wall '{syncKey}': {axisName} add up to {at:F1} mm, but the wall measures {totalMm:F1} mm.",
                    syncKey);
            }
            return lines;
        }

        /// <summary>
        /// Pairs existing grid lines with wanted positions so that as many lines as possible are moved rather than replaced
        /// (a moved line keeps the ids of the panels and doors beside it).
        /// Equal counts pair in order; otherwise nearest pairs are taken first.
        /// Returns wanted index per existing line (-1 = delete the line).
        /// </summary>
        internal static int[] MatchCurtainLines(IList<double> existing, IList<double> wanted)
        {
            var result = Enumerable.Repeat(-1, existing.Count).ToArray();
            if (existing.Count == wanted.Count)
            {
                var eo = Enumerable.Range(0, existing.Count).OrderBy(i => existing[i]).ToArray();
                var wo = Enumerable.Range(0, wanted.Count).OrderBy(i => wanted[i]).ToArray();
                for (int k = 0; k < eo.Length; k++)
                    result[eo[k]] = wo[k];
                return result;
            }

            var used = new HashSet<int>();
            var pairs = from e in Enumerable.Range(0, existing.Count)
                        from w in Enumerable.Range(0, wanted.Count)
                        orderby Math.Abs(existing[e] - wanted[w]), e, w
                        select new { e, w };
            foreach (var p in pairs)
            {
                if (result[p.e] >= 0 || used.Contains(p.w))
                    continue;
                // Keep the order of the lines: a crossing pair would turn cells inside out.
                bool crosses = false;
                for (int i = 0; i < existing.Count && !crosses; i++)
                {
                    if (result[i] < 0) continue;
                    crosses = (existing[i] - existing[p.e]) * (wanted[result[i]] - wanted[p.w]) < 0;
                }
                if (crosses)
                    continue;
                result[p.e] = p.w;
                used.Add(p.w);
            }
            return result;
        }

        /// <summary>Index of the cell that holds <paramref name="at"/>, or -1 outside the wall.</summary>
        internal static int CurtainCellAt(IList<double> innerLines, double total, double at, double tol)
        {
            if (at < -tol || at > total + tol)
                return -1;
            int idx = 0;
            foreach (var line in innerLines.OrderBy(x => x))
            {
                if (at < line - tol)
                    return idx;
                idx++;
            }
            return idx;
        }

        internal static bool TryReadCell(Dictionary<string, object> obj, out int column, out int row)
        {
            column = row = -1;
            if (obj == null || !obj.TryGetValue("column", out var c) || !obj.TryGetValue("row", out var r) || c == null || r == null)
                return false;
            try
            {
                column = Convert.ToInt32(c);
                row = Convert.ToInt32(r);
            }
            catch
            {
                return false;
            }
            return column >= 0 && row >= 0;
        }

        private static List<double> ReadNumberList(Dictionary<string, object> obj, string name)
        {
            var list = new List<double>();
            if (obj != null && obj.TryGetValue(name, out var raw) && raw is IList<object> items)
                list.AddRange(items.Select(Convert.ToDouble));
            return list;
        }

        private static BimmuxException CurtainEx(string code, string message, string syncKey, string hint = null)
        {
            return new BimmuxException(
                code,
                message,
                hint: hint ?? "Column sizes must add up to the wall length and row sizes to its height; cells are numbered from 0 at the start of the wall curve and at its base.",
                retryable: false,
                syncKey: syncKey,
                field: "curtain",
                context: new Dictionary<string, object>(StringComparer.Ordinal));
        }

        private static void AddCurtainWarning(BimBuildContext b, string code, string syncKey, string message)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "curtain_wall",
                ["severity"] = "warning",
                ["code"] = code,
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        // ------------------------------------------------------------------
        // Pass 0: mullion, panel and curtain wall types
        // ------------------------------------------------------------------

        /// <summary>Mullion and panel types come before the curtain wall types that name them.</summary>
        internal static int SystemTypeOrder(Dictionary<string, object> sysDef)
        {
            string kind = (JsonCodec.GetString(sysDef, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            return kind == "mullion" || kind == "curtain_panel" ? 0 : 1;
        }

        private static MullionType FindMullionType(BimBuildContext b, string name) =>
            string.IsNullOrWhiteSpace(name)
                ? null
                : new FilteredElementCollector(b.Doc).OfClass(typeof(MullionType)).Cast<MullionType>()
                    .FirstOrDefault(t => string.Equals(t.Name, name.Trim(), StringComparison.OrdinalIgnoreCase));

        /// <summary>System panel types, loaded curtain panel families, and curtain wall door/window families.</summary>
        private static ElementType FindPanelType(BimBuildContext b, string name)
        {
            if (string.IsNullOrWhiteSpace(name))
                return null;
            string wanted = name.Trim();
            var symbols = new FilteredElementCollector(b.Doc).OfClass(typeof(FamilySymbol))
                .OfCategory(BuiltInCategory.OST_CurtainWallPanels).Cast<FamilySymbol>().ToList();
            var direct = symbols.FirstOrDefault(t => string.Equals(t.Name, wanted, StringComparison.OrdinalIgnoreCase))
                ?? symbols.FirstOrDefault(t => string.Equals(t.FamilyName + ": " + t.Name, wanted, StringComparison.OrdinalIgnoreCase));
            if (direct != null)
                return direct;

            if (CurtainFidelityHelper.IsEmptyPanelTypeName(wanted))
            {
                return symbols.FirstOrDefault(t =>
                    CurtainFidelityHelper.IsEmptyPanelTypeName(t.Name) ||
                    CurtainFidelityHelper.IsEmptyPanelTypeName(t.FamilyName) ||
                    CurtainFidelityHelper.IsEmptyPanelTypeName(t.FamilyName + ": " + t.Name));
            }
            return null;
        }

        internal static bool IsBimmuxOwnedElementType(ElementType type)
        {
            if (type == null || !type.IsValidObject)
                return false;
            string originOwner = null;
            try { originOwner = ElementTracker.TryReadOriginOwner(type); } catch { }
            string typeComments = null;
            try { typeComments = type.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.AsString(); } catch { }
            return CurtainTypeDiffHelper.IsBimmuxOwnedType(originOwner, typeComments);
        }

        internal static void MarkBimmuxOwnedElementType(ElementType type)
        {
            if (type == null || !type.IsValidObject)
                return;
            try
            {
                ElementTracker.WriteOriginOwner(type, ElementTracker.OriginOwnerBimmuxCreated);
                return;
            }
            catch { }

            try
            {
                var p = type.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS);
                if (p != null && !p.IsReadOnly)
                    p.Set(CurtainTypeDiffHelper.AppendOwnedTypeCommentToken(p.AsString()));
            }
            catch { }
        }

        private static string ReadElementTypeNameFromParam(Document doc, ElementType type, BuiltInParameter bip)
        {
            if (doc == null || type == null)
                return null;
            try
            {
                var id = type.get_Parameter(bip)?.AsElementId();
                if (id == null || id == ElementId.InvalidElementId)
                    return null;
                return (doc.GetElement(id) as ElementType)?.Name;
            }
            catch
            {
                return null;
            }
        }

        private static string ReadTypeMaterialName(Document doc, ElementType type)
        {
            if (doc == null || type == null)
                return null;
            try
            {
                var id = type.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.AsElementId();
                if (id == null || id == ElementId.InvalidElementId)
                    return null;
                return (doc.GetElement(id) as Material)?.Name;
            }
            catch
            {
                return null;
            }
        }

        internal static double? ReadCurtainPanelTypeThicknessMm(ElementType panelType)
        {
            if (panelType == null || !panelType.IsValidObject)
                return null;
            try
            {
                var p = panelType.get_Parameter(BuiltInParameter.CURTAIN_WALL_SYSPANEL_THICKNESS);
                if (p != null && p.HasValue && p.StorageType == StorageType.Double)
                    return p.AsDouble() * 304.8;
            }
            catch { }
            if (panelType is WallType wt && wt.Width > 1e-6)
                return wt.Width * 304.8;
            try
            {
                var p = panelType.GetParameters("Thickness")
                    .FirstOrDefault(x => x != null && x.HasValue && x.StorageType == StorageType.Double);
                if (p != null && p.AsDouble() > 1e-6)
                    return p.AsDouble() * 304.8;
            }
            catch { }
            return null;
        }

        private static MullionProfileSpec ExtractProfileFromRevitFamily(
            Document doc,
            ElementId profileSymId,
            Dictionary<long, MullionProfileSpec> cache,
            BatchTransactionContext txContext = null)
        {
            if (doc == null || profileSymId == null || profileSymId == ElementId.InvalidElementId)
                return null;
            long symId = profileSymId.Value;
            if (cache != null && cache.TryGetValue(symId, out var cached))
                return cached;

            MullionProfileSpec ExtractCore()
            {
                if (!(doc.GetElement(profileSymId) is FamilySymbol profileSym) ||
                    profileSym.Family == null || !profileSym.IsValidObject)
                {
                    return null;
                }

                MullionProfileSpec result = null;
                Document famDoc = null;
                try
                {
                    if (!profileSym.Family.IsEditable)
                        return null;
                    famDoc = doc.EditFamily(profileSym.Family);
                    if (famDoc == null)
                        return null;

                    List<MullionProfileCurve2d> CollectCurvesFromFamilyDoc(Document fd)
                    {
                        var collected = new List<MullionProfileCurve2d>();
                        var curveElems = new FilteredElementCollector(fd)
                            .OfClass(typeof(CurveElement))
                            .Cast<CurveElement>()
                            .ToList();

                        foreach (var ce in curveElems)
                        {
                            if (!(ce is DetailCurve) && !(ce is ModelCurve))
                                continue;
                            if (ce.CurveElementType == CurveElementType.ReferenceLine)
                                continue;
                            var geom = ce.GeometryCurve;
                            if (geom == null)
                                continue;

                            if (geom is Arc fullCircle && (!fullCircle.IsBound || (fullCircle.IsCyclic && Math.Abs(fullCircle.Length - 2.0 * Math.PI * fullCircle.Radius) < 1e-4)))
                            {
                                collected.AddRange(CurtainMullionProfileHelper.SplitFullCircleToTwoArcs(
                                    fullCircle.Center.X * 304.8,
                                    fullCircle.Center.Y * 304.8,
                                    fullCircle.Radius * 304.8));
                                continue;
                            }

                            if (!geom.IsBound)
                                continue;

                            if (geom is Line line)
                            {
                                var p0 = line.GetEndPoint(0);
                                var p1 = line.GetEndPoint(1);
                                collected.Add(new MullionProfileCurve2d
                                {
                                    Type = "line",
                                    Start = new[] { Math.Round(p0.X * 304.8, 3), Math.Round(p0.Y * 304.8, 3) },
                                    End = new[] { Math.Round(p1.X * 304.8, 3), Math.Round(p1.Y * 304.8, 3) }
                                });
                            }
                            else if (geom is Arc arc)
                            {
                                var p0 = arc.GetEndPoint(0);
                                var pm = arc.Evaluate(0.5, true);
                                var p1 = arc.GetEndPoint(1);
                                collected.Add(new MullionProfileCurve2d
                                {
                                    Type = "arc",
                                    Start = new[] { Math.Round(p0.X * 304.8, 3), Math.Round(p0.Y * 304.8, 3) },
                                    Mid = new[] { Math.Round(pm.X * 304.8, 3), Math.Round(pm.Y * 304.8, 3) },
                                    End = new[] { Math.Round(p1.X * 304.8, 3), Math.Round(p1.Y * 304.8, 3) }
                                });
                            }
                        }
                        return collected;
                    }

                    // Activate the exact FamilyType matching profileSym.Name for multi-type parametric profile families.
                    List<MullionProfileCurve2d> rawCurves = null;
                    var fm = famDoc.FamilyManager;
                    FamilyType matchingType = null;
                    if (fm != null && !string.IsNullOrWhiteSpace(profileSym.Name) &&
                        !string.Equals(fm.CurrentType?.Name, profileSym.Name, StringComparison.OrdinalIgnoreCase))
                    {
                        foreach (FamilyType ft in fm.Types)
                        {
                            if (string.Equals(ft.Name, profileSym.Name, StringComparison.OrdinalIgnoreCase))
                            {
                                matchingType = ft;
                                break;
                            }
                        }
                    }

                    if (matchingType != null)
                    {
                        using (var ftx = new Transaction(famDoc, "bimmux: evaluate profile type"))
                        {
                            ftx.Start();
                            fm.CurrentType = matchingType;
                            famDoc.Regenerate();
                            rawCurves = CollectCurvesFromFamilyDoc(famDoc);
                            ftx.RollBack();
                        }
                    }
                    else
                    {
                        rawCurves = CollectCurvesFromFamilyDoc(famDoc);
                    }

                    var chained = CurtainMullionProfileHelper.ChainAndOrientCurveLoop(rawCurves);
                    if (chained != null && chained.Count >= 2)
                    {
                        var poly = CurtainMullionProfileHelper.TessellateCurvesToPolygon(chained);
                        if (poly.Count >= 3)
                        {
                            double minU = poly.Min(p => p[0]);
                            double maxU = poly.Max(p => p[0]);
                            double minV = poly.Min(p => p[1]);
                            double maxV = poly.Max(p => p[1]);
                            result = new MullionProfileSpec
                            {
                                Curves = chained,
                                Polygon = poly,
                                MinU = minU,
                                MaxU = maxU,
                                MinV = minV,
                                MaxV = maxV,
                                IsValid = true
                            };
                        }
                    }
                }
                catch
                {
                    result = null;
                }
                finally
                {
                    if (famDoc != null && famDoc.IsValidObject)
                    {
                        try { famDoc.Close(false); } catch { }
                    }
                }
                return result;
            }

            MullionProfileSpec extracted = null;
            // Document.EditFamily throws InvalidOperationException whenever doc.IsModifiable == true;
            // pause the active host Apply transaction when running inside Apply, while Pull runs directly.
            if (doc.IsModifiable && txContext != null)
            {
                txContext.RunOutsideTransaction(() =>
                {
                    extracted = ExtractCore();
                    return true;
                });
            }
            else
            {
                extracted = ExtractCore();
            }

            if (cache != null)
                cache[symId] = extracted;
            return extracted;
        }

        private static MullionTypeSnapshot ReadMullionTypeSnapshot(
            Document doc,
            MullionType type,
            bool includeProfileGeometry = false,
            Dictionary<long, MullionProfileSpec> profileCache = null,
            BatchTransactionContext txContext = null)
        {
            var snap = new MullionTypeSnapshot
            {
                TypeName = type.Name,
                MaterialName = ReadTypeMaterialName(doc, type)
            };

            ElementId customProfileId = null;
            try
            {
                var profParam = type.get_Parameter(BuiltInParameter.MULLION_PROFILE);
                var profId = profParam?.AsElementId();
                if (profId != null && profId != ElementId.InvalidElementId && doc.GetElement(profId) is FamilySymbol profSym)
                {
                    customProfileId = profSym.Id;
                    snap.ProfileFamilyName = string.IsNullOrWhiteSpace(profSym.FamilyName)
                        ? profSym.Name
                        : profSym.FamilyName + ": " + profSym.Name;
                }
            }
            catch { }

            var offset = type.get_Parameter(BuiltInParameter.MULLION_OFFSET);
            if (offset != null && offset.HasValue)
            {
                double offMm = offset.AsDouble() * 304.8;
                snap.OffsetMm = offMm;
                snap.OffsetYMm = offMm;
            }
            var angle = type.get_Parameter(BuiltInParameter.MULLION_ANGLE);
            if (angle != null && angle.HasValue)
            {
                double angDeg = angle.AsDouble() * 180.0 / Math.PI;
                if (Math.Abs(angDeg) > 0.05)
                    snap.AngleDeg = angDeg;
            }

            if (customProfileId != null)
            {
                // Custom-profile mullions ignore stale RECT_MULLION_* seed values; real extents come from profile geometry.
                if (includeProfileGeometry)
                {
                    var extracted = ExtractProfileFromRevitFamily(doc, customProfileId, profileCache, txContext);
                    if (extracted != null && extracted.IsValid)
                    {
                        snap.ProfileCurves = extracted.Curves;
                        snap.ProfilePolygon = extracted.Polygon;
                        snap.WidthMm = extracted.WidthMm;
                        snap.DepthMm = extracted.DepthMm;
                    }
                }
            }
            else
            {
                var w1 = type.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1);
                var w2 = type.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2);
                if (w1 != null && w1.HasValue && w2 != null && w2.HasValue)
                {
                    double w1Mm = w1.AsDouble() * 304.8;
                    double w2Mm = w2.AsDouble() * 304.8;
                    snap.WidthMm = w1Mm + w2Mm;
                    double offsetXMm = (w1Mm - w2Mm) * 0.5;
                    if (Math.Abs(offsetXMm) > 0.05)
                        snap.OffsetXMm = offsetXMm;
                }
                var depth = type.get_Parameter(BuiltInParameter.RECT_MULLION_THICK);
                if (depth != null && depth.HasValue)
                    snap.DepthMm = depth.AsDouble() * 304.8;
            }

            return snap;
        }

        private static FamilySymbol FindLoadedProfileSymbolByFamilyName(Document doc, string familyName)
        {
            if (doc == null || string.IsNullOrWhiteSpace(familyName))
                return null;
            return new FilteredElementCollector(doc)
                .OfClass(typeof(FamilySymbol))
                .OfCategory(BuiltInCategory.OST_ProfileFamilies)
                .Cast<FamilySymbol>()
                .FirstOrDefault(s => string.Equals(s.FamilyName, familyName, StringComparison.OrdinalIgnoreCase));
        }

        private static FamilySymbol BuildAndLoadCustomMullionProfileSymbol(
            BimBuildContext b,
            string mullionTypeName,
            MullionProfileSpec profile,
            bool forceRebuild,
            out string warningCode,
            out string warningMessage)
        {
            warningCode = null;
            warningMessage = null;
            string famName = CurtainMullionProfileHelper.BuildProfileFamilyName(mullionTypeName);

            if (!forceRebuild)
            {
                var existingSym = FindLoadedProfileSymbolByFamilyName(b.Doc, famName);
                if (existingSym != null)
                    return existingSym;
            }

            string revitVer = b.Doc?.Application?.VersionNumber ?? "2024";
            string appPath = null;
            try { appPath = b.Doc?.Application?.FamilyTemplatePath; } catch { }
            string envOverride = Environment.GetEnvironmentVariable("BIMMUX_FAMILY_TEMPLATES_DIR");
            string commonData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);

            var candidates = CurtainMullionProfileHelper.FindMullionProfileTemplateCandidates(
                revitVer, appPath, envOverride, commonData);
            string rftPath = candidates.FirstOrDefault(File.Exists);
            if (string.IsNullOrEmpty(rftPath))
            {
                warningCode = "CURTAIN_MULLION_PROFILE_TEMPLATE_MISSING";
                warningMessage = $"No metric profile template (Metric Profile-Mullion.rft / Metric Profile.rft) found for custom mullion '{mullionTypeName}'; falling back to rectangular mullion.";
                return null;
            }

            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_mullion_prof_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            string rfaPath = Path.Combine(tempDir, famName + ".rfa");
            try
            {
                bool BuildOutside()
                {
                    Document famDoc = null;
                    string tempRftCopy = null;
                    bool saved = false;
                    try
                    {
                        famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out tempRftCopy);
                        using (var tx = new Transaction(famDoc, "bimmux: build mullion profile " + famName))
                        {
                            var prep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                            var opts = tx.GetFailureHandlingOptions();
                            opts.SetFailuresPreprocessor(prep);
                            opts.SetClearAfterRollback(true);
                            tx.SetFailureHandlingOptions(opts);
                            tx.Start();

                            var usageParam = famDoc.OwnerFamily?.get_Parameter(BuiltInParameter.FAM_PROFILE_USAGE);
                            if (usageParam != null && !usageParam.IsReadOnly)
                                usageParam.Set((int)ProfileFamilyUsage.Mullion);

                            var plan = new FilteredElementCollector(famDoc)
                                .OfClass(typeof(View))
                                .Cast<View>()
                                .FirstOrDefault(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan);
                            if (plan == null)
                                throw new InvalidOperationException("Profile template has no FloorPlan view.");

                            foreach (var seg in profile.Curves)
                            {
                                var p0 = new XYZ(seg.Start[0] / 304.8, seg.Start[1] / 304.8, 0.0);
                                var p1 = new XYZ(seg.End[0] / 304.8, seg.End[1] / 304.8, 0.0);
                                Curve curve;
                                if (string.Equals(seg.Type, "arc", StringComparison.OrdinalIgnoreCase) && seg.Mid != null && seg.Mid.Length >= 2)
                                {
                                    var pm = new XYZ(seg.Mid[0] / 304.8, seg.Mid[1] / 304.8, 0.0);
                                    curve = Arc.Create(p0, p1, pm);
                                }
                                else
                                {
                                    curve = Line.CreateBound(p0, p1);
                                }
                                famDoc.FamilyCreate.NewDetailCurve(plan, curve);
                            }

                            famDoc.Regenerate();
                            if (tx.Commit() != TransactionStatus.Committed)
                                throw new InvalidOperationException($"Revit rejected profile curves for '{famName}'.");
                        }

                        famDoc.SaveAs(rfaPath, new SaveAsOptions { OverwriteExistingFile = true });
                        saved = true;
                        return true;
                    }
                    finally
                    {
                        CloseFamilyDocumentSafe(famDoc, saved, tempRftCopy);
                    }
                }

                if (b.TxContext != null)
                    b.TxContext.RunOutsideTransaction(BuildOutside);
                else
                    BuildOutside();

                b.Doc.LoadFamily(rfaPath, new BimmuxFamilyLoadOptions(overwriteParameterValues: forceRebuild), out Family loadedFam);
                Family fam = loadedFam ?? FindLoadedFamilyByName(b.Doc, famName);
                if (fam != null)
                {
                    foreach (var sid in fam.GetFamilySymbolIds())
                    {
                        if (b.Doc.GetElement(sid) is FamilySymbol sym)
                            return sym;
                    }
                }
                return FindLoadedProfileSymbolByFamilyName(b.Doc, famName);
            }
            catch (Exception ex)
            {
                warningCode = "CURTAIN_MULLION_PROFILE_BUILD_FAILED";
                warningMessage = $"Failed generating custom profile family for mullion '{mullionTypeName}' ({ex.Message}); falling back to rectangular mullion.";
                return null;
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }
        }

        private static void ApplyMullionTypeSpec(BimBuildContext b, MullionType type, Dictionary<string, object> def, string name, bool isNew)
        {
            double? widthMm = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "width_mm");
            double? depthMm = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "depth_mm");
            double? offsetXMm = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "offset_x_mm");
            double? offsetYMm = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "offset_y_mm", "offset_mm");
            double? angleDeg = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "angle_deg");

            double ox = offsetXMm ?? 0.0;
            bool hasCustomProfile = CurtainMullionProfileHelper.HasIncomingCustomProfile(def);
            bool needsShiftedRectProfile = !hasCustomProfile &&
                Math.Abs(ox) > 0.05 &&
                !CurtainMullionProfileHelper.TryComputeRectangularHalfWidthsMm(widthMm ?? 50.0, ox, out _, out _);

            bool assignedCustomProfile = false;
            double? fallbackProfileWidthMm = null;
            double? fallbackProfileDepthMm = null;

            if (hasCustomProfile || needsShiftedRectProfile)
            {
                MullionProfileSpec profileSpec = hasCustomProfile
                    ? CurtainMullionProfileHelper.ParseAndValidateMullionProfile(def, shiftXMm: ox)
                    : CurtainMullionProfileHelper.BuildShiftedRectangleProfile(widthMm ?? 50.0, depthMm ?? 100.0, ox);

                if (!profileSpec.IsValid)
                {
                    AddCurtainWarning(b, "CURTAIN_MULLION_PROFILE_INVALID", name,
                        $"Custom profile for mullion '{name}' is invalid ({profileSpec.ValidationError}); falling back to rectangular mullion.");
                }
                else
                {
                    fallbackProfileWidthMm = profileSpec.WidthMm;
                    fallbackProfileDepthMm = profileSpec.DepthMm;
                    ElementId typeId = type.Id;
                    // Always rebuild/overwrite so deleted-and-recreated mullion types never bind an orphaned stale profile family.
                    var profileSym = BuildAndLoadCustomMullionProfileSymbol(b, name, profileSpec, forceRebuild: true, out string warnCode, out string warnMsg);
                    if (!type.IsValidObject)
                        type = b.Doc.GetElement(typeId) as MullionType ?? type;
                    if (profileSym != null && type != null && type.IsValidObject)
                    {
                        var profParam = type.get_Parameter(BuiltInParameter.MULLION_PROFILE);
                        if (profParam != null && !profParam.IsReadOnly)
                        {
                            if (profParam.AsElementId() != profileSym.Id)
                                profParam.Set(profileSym.Id);
                            if (!isNew)
                                b.Doc.Regenerate();
                            assignedCustomProfile = true;
                        }
                        else
                        {
                            AddCurtainWarning(b, "CURTAIN_MULLION_PROFILE_BUILD_FAILED", name,
                                $"Mullion type '{name}' does not expose a writable MULLION_PROFILE parameter; falling back to rectangular sizing.");
                        }
                    }
                    else if (!string.IsNullOrEmpty(warnCode))
                    {
                        AddCurtainWarning(b, warnCode, name, warnMsg);
                    }
                }
            }

            if (!assignedCustomProfile)
            {
                double? effWidth = widthMm ?? fallbackProfileWidthMm;
                if (effWidth.HasValue || offsetXMm.HasValue || isNew)
                {
                    double w = effWidth ?? 50.0;
                    double w1, w2;
                    if (!CurtainMullionProfileHelper.TryComputeRectangularHalfWidthsMm(w, ox, out w1, out w2))
                    {
                        w1 = w * 0.5;
                        w2 = w * 0.5;
                    }
                    var p1 = type.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1);
                    var p2 = type.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2);
                    if (p1 != null && !p1.IsReadOnly) p1.Set(w1 / 304.8);
                    if (p2 != null && !p2.IsReadOnly) p2.Set(w2 / 304.8);
                }

                double? effDepth = depthMm ?? fallbackProfileDepthMm;
                if (effDepth.HasValue || isNew)
                {
                    var p = type.get_Parameter(BuiltInParameter.RECT_MULLION_THICK);
                    if (p != null && !p.IsReadOnly) p.Set((effDepth ?? 100.0) / 304.8);
                }
            }

            if (offsetYMm.HasValue || isNew)
            {
                var p = type.get_Parameter(BuiltInParameter.MULLION_OFFSET);
                if (p != null && !p.IsReadOnly) p.Set((offsetYMm ?? 0.0) / 304.8);
            }

            if (angleDeg.HasValue || isNew)
            {
                var p = type.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                if (p != null && !p.IsReadOnly) p.Set((angleDeg ?? 0.0) * Math.PI / 180.0);
            }

            SetTypeMaterial(b, type, JsonCodec.GetString(def, "material"), name);
        }

        private static SystemTypeEnsureOutcome EnsureMullionType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            out List<string> updatedChanges)
        {
            updatedChanges = null;
            var existing = FindMullionType(b, name);
            if (existing != null)
            {
                ElementId existingId = existing.Id;
                bool isOwned = IsBimmuxOwnedElementType(existing);
                var actual = ReadMullionTypeSnapshot(b.Doc, existing, includeProfileGeometry: true, txContext: b.TxContext);
                var eval = CurtainTypeDiffHelper.EvaluateMullionType(name, actual, def, isOwned);
                if (eval.Action == ExistingTypeAction.WarnUnownedDiffers && eval.Warning != null)
                {
                    b.Warnings.Add(eval.Warning);
                    return SystemTypeEnsureOutcome.Unchanged;
                }
                if (eval.Action == ExistingTypeAction.UpdateOwnedInPlace)
                {
                    var target = existing.IsValidObject ? existing : b.Doc.GetElement(existingId) as MullionType;
                    if (target != null && target.IsValidObject)
                    {
                        ApplyMullionTypeSpec(b, target, def, name, isNew: false);
                        updatedChanges = eval.Differences;
                        return SystemTypeEnsureOutcome.Updated;
                    }
                }
                return SystemTypeEnsureOutcome.Unchanged;
            }

            var seed = new FilteredElementCollector(b.Doc).OfClass(typeof(MullionType)).Cast<MullionType>()
                .FirstOrDefault(t => t.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1) is Parameter p && !p.IsReadOnly);
            if (seed == null)
            {
                AddCurtainWarning(b, "CURTAIN_TYPE_NOT_CREATED", name, $"No rectangular mullion type in the project to duplicate '{name}' from.");
                return SystemTypeEnsureOutcome.Unchanged;
            }

            var type = (MullionType)seed.Duplicate(name);
            ElementId newTypeId = type.Id;
            ApplyMullionTypeSpec(b, type, def, name, isNew: true);
            var resolvedNew = type.IsValidObject ? type : b.Doc.GetElement(newTypeId) as MullionType;
            MarkBimmuxOwnedElementType(resolvedNew);
            return SystemTypeEnsureOutcome.Created;
        }

        private static CurtainPanelTypeSnapshot ReadCurtainPanelTypeSnapshot(Document doc, ElementType type)
        {
            var snap = new CurtainPanelTypeSnapshot
            {
                TypeName = type.Name,
                ThicknessMm = ReadCurtainPanelTypeThicknessMm(type),
                MaterialName = ReadTypeMaterialName(doc, type)
            };
            var offset = type.get_Parameter(BuiltInParameter.CURTAIN_WALL_SYSPANEL_OFFSET);
            if (offset != null && offset.HasValue && offset.StorageType == StorageType.Double)
                snap.OffsetMm = offset.AsDouble() * 304.8;
            return snap;
        }

        private static void ApplyCurtainPanelTypeSpec(BimBuildContext b, ElementType type, Dictionary<string, object> def, string name, bool isNew)
        {
            double? thickMm = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "thickness_mm");
            if (thickMm.HasValue || isNew)
            {
                var p = type.get_Parameter(BuiltInParameter.CURTAIN_WALL_SYSPANEL_THICKNESS);
                if (p != null && !p.IsReadOnly)
                    p.Set((thickMm ?? 25.0) / 304.8);
            }

            double? offsetMm = CurtainTypeDiffHelper.TryReadOptionalDouble(def, "offset_mm");
            if (offsetMm.HasValue || isNew)
            {
                var p = type.get_Parameter(BuiltInParameter.CURTAIN_WALL_SYSPANEL_OFFSET);
                if (p != null && !p.IsReadOnly)
                    p.Set((offsetMm ?? 0.0) / 304.8);
            }

            SetTypeMaterial(b, type, JsonCodec.GetString(def, "material"), name);
        }

        private static SystemTypeEnsureOutcome EnsureCurtainPanelType(
            BimBuildContext b,
            Dictionary<string, object> def,
            string name,
            out List<string> updatedChanges)
        {
            updatedChanges = null;
            var existing = FindPanelType(b, name);
            if (existing != null)
            {
                bool isOwned = IsBimmuxOwnedElementType(existing);
                var actual = ReadCurtainPanelTypeSnapshot(b.Doc, existing);
                var eval = CurtainTypeDiffHelper.EvaluateCurtainPanelType(name, actual, def, isOwned);
                if (eval.Action == ExistingTypeAction.WarnUnownedDiffers && eval.Warning != null)
                {
                    b.Warnings.Add(eval.Warning);
                    return SystemTypeEnsureOutcome.Unchanged;
                }
                if (eval.Action == ExistingTypeAction.UpdateOwnedInPlace)
                {
                    ApplyCurtainPanelTypeSpec(b, existing, def, name, isNew: false);
                    updatedChanges = eval.Differences;
                    return SystemTypeEnsureOutcome.Updated;
                }
                return SystemTypeEnsureOutcome.Unchanged;
            }

            var seed = FindSystemPanelType(b.Doc);
            if (seed == null && b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Curtain) is WallType curtainType)
            {
                // A new project has no system panel types until its first curtain wall is drawn; they stay after it is gone.
                var level = new FilteredElementCollector(b.Doc).OfClass(typeof(Level)).FirstElementId();
                var probe = Wall.Create(b.Doc, Line.CreateBound(XYZ.Zero, new XYZ(10, 0, 0)), curtainType.Id, level, 10, 0, false, false);
                b.Doc.Regenerate();
                b.Doc.Delete(probe.Id);
                seed = FindSystemPanelType(b.Doc);
            }
            if (seed == null)
            {
                AddCurtainWarning(b, "CURTAIN_TYPE_NOT_CREATED", name, $"No system panel type in the project to duplicate '{name}' from.");
                return SystemTypeEnsureOutcome.Unchanged;
            }

            var type = (ElementType)seed.Duplicate(name);
            ApplyCurtainPanelTypeSpec(b, type, def, name, isNew: true);
            MarkBimmuxOwnedElementType(type);
            return SystemTypeEnsureOutcome.Created;
        }

        /// <summary>A solid or glazed system panel type; the empty one and the one that stands for walls take no size.</summary>
        private static PanelType FindSystemPanelType(Document doc)
        {
            return new FilteredElementCollector(doc).OfClass(typeof(PanelType)).Cast<PanelType>()
                .Where(t => t.get_Parameter(BuiltInParameter.CURTAIN_WALL_SYSPANEL_THICKNESS) is Parameter p && !p.IsReadOnly)
                .OrderBy(t => t.Id.Value)
                .FirstOrDefault(t => t.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.AsElementId() is ElementId m && m != ElementId.InvalidElementId);
        }

        private static void SetTypeMaterial(BimBuildContext b, ElementType type, string material, string owner)
        {
            var id = ResolveMaterialId(b, material, owner);
            var p = type.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
            if (id != ElementId.InvalidElementId && p != null && !p.IsReadOnly)
                p.Set(id);
        }

        private static CurtainWallTypeSnapshot ReadCurtainWallTypeSnapshot(Document doc, WallType type)
        {
            var snap = new CurtainWallTypeSnapshot
            {
                TypeName = type.Name,
                VerticalInteriorMullion = ReadElementTypeNameFromParam(doc, type, BuiltInParameter.AUTO_MULLION_INTERIOR_VERT),
                VerticalBorder1Mullion = ReadElementTypeNameFromParam(doc, type, BuiltInParameter.AUTO_MULLION_BORDER1_VERT),
                VerticalBorder2Mullion = ReadElementTypeNameFromParam(doc, type, BuiltInParameter.AUTO_MULLION_BORDER2_VERT),
                HorizontalInteriorMullion = ReadElementTypeNameFromParam(doc, type, BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ),
                HorizontalBorder1Mullion = ReadElementTypeNameFromParam(doc, type, BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ),
                HorizontalBorder2Mullion = ReadElementTypeNameFromParam(doc, type, BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ)
            };

            try
            {
                var panelId = type.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId();
                if (panelId != null && panelId != ElementId.InvalidElementId && doc.GetElement(panelId) is ElementType pt)
                {
                    snap.DefaultPanelName = pt.Name;
                    if (!string.IsNullOrWhiteSpace(pt.FamilyName))
                        snap.DefaultPanelFullName = pt.FamilyName + ": " + pt.Name;
                    snap.DefaultPanelThicknessMm = ReadCurtainPanelTypeThicknessMm(pt);
                }
            }
            catch { }

            try
            {
                var vLayout = type.get_Parameter(BuiltInParameter.SPACING_LAYOUT_VERT);
                if (vLayout != null && vLayout.HasValue)
                    snap.VerticalGridLayout = vLayout.AsInteger();
                var hLayout = type.get_Parameter(BuiltInParameter.SPACING_LAYOUT_HORIZ);
                if (hLayout != null && hLayout.HasValue)
                    snap.HorizontalGridLayout = hLayout.AsInteger();
                var vSpace = type.get_Parameter(BuiltInParameter.SPACING_LENGTH_VERT);
                if (vSpace != null && vSpace.HasValue)
                    snap.VerticalGridSpacingMm = vSpace.AsDouble() * 304.8;
                var hSpace = type.get_Parameter(BuiltInParameter.SPACING_LENGTH_HORIZ);
                if (hSpace != null && hSpace.HasValue)
                    snap.HorizontalGridSpacingMm = hSpace.AsDouble() * 304.8;
                var joinCond = type.get_Parameter(BuiltInParameter.AUTO_JOIN_CONDITION_WALL);
                if (joinCond != null && joinCond.HasValue)
                {
                    int jc = joinCond.AsInteger();
                    if (jc == 3) snap.ContinuousJoinCondition = "vertical";
                    else if (jc == 4) snap.ContinuousJoinCondition = "horizontal";
                }
            }
            catch { }

            return snap;
        }

        private static void ApplyCurtainWallTypeSpec(
            BimBuildContext b,
            WallType type,
            Dictionary<string, object> curtain,
            string name,
            bool isNew)
        {
            if (CurtainTypeDiffHelper.TryReadOptionalGridLayout(curtain, "vertical_layout", "v_layout", out int vLayout))
            {
                var p = type.get_Parameter(BuiltInParameter.SPACING_LAYOUT_VERT);
                if (p != null && !p.IsReadOnly) p.Set(vLayout);
            }
            else if (isNew)
            {
                // The IR gives every grid line, so the type must not add its own.
                var p = type.get_Parameter(BuiltInParameter.SPACING_LAYOUT_VERT);
                if (p != null && !p.IsReadOnly) p.Set(0);
            }

            if (CurtainTypeDiffHelper.TryReadOptionalGridLayout(curtain, "horizontal_layout", "h_layout", out int hLayout))
            {
                var p = type.get_Parameter(BuiltInParameter.SPACING_LAYOUT_HORIZ);
                if (p != null && !p.IsReadOnly) p.Set(hLayout);
            }
            else if (isNew)
            {
                var p = type.get_Parameter(BuiltInParameter.SPACING_LAYOUT_HORIZ);
                if (p != null && !p.IsReadOnly) p.Set(0);
            }

            double? vSpacing = CurtainTypeDiffHelper.TryReadOptionalDouble(curtain, "vertical_spacing_mm", "v_spacing_mm");
            if (vSpacing.HasValue)
            {
                var p = type.get_Parameter(BuiltInParameter.SPACING_LENGTH_VERT);
                if (p != null && !p.IsReadOnly) p.Set(vSpacing.Value / 304.8);
            }

            double? hSpacing = CurtainTypeDiffHelper.TryReadOptionalDouble(curtain, "horizontal_spacing_mm", "h_spacing_mm");
            if (hSpacing.HasValue)
            {
                var p = type.get_Parameter(BuiltInParameter.SPACING_LENGTH_HORIZ);
                if (p != null && !p.IsReadOnly) p.Set(hSpacing.Value / 304.8);
            }

            string continuous = JsonCodec.GetString(curtain, "continuous");
            if (!string.IsNullOrWhiteSpace(continuous) || isNew)
            {
                var p = type.get_Parameter(BuiltInParameter.AUTO_JOIN_CONDITION_WALL);
                if (p != null && !p.IsReadOnly)
                    p.Set(string.Equals(continuous, "horizontal", StringComparison.OrdinalIgnoreCase) ? 4 : 3);
            }

            var mullions = JsonCodec.FindObject(curtain, "mullions");
            if (mullions != null || isNew)
            {
                foreach (var slot in new[]
                {
                    (Side: "vertical", Param: BuiltInParameter.AUTO_MULLION_INTERIOR_VERT),
                    (Side: "horizontal", Param: BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ),
                    (Side: "left", Param: BuiltInParameter.AUTO_MULLION_BORDER1_VERT),
                    (Side: "right", Param: BuiltInParameter.AUTO_MULLION_BORDER2_VERT),
                    (Side: "bottom", Param: BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ),
                    (Side: "top", Param: BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ)
                })
                {
                    string wanted = JsonCodec.GetString(mullions, slot.Side);
                    ElementId id = ElementId.InvalidElementId;
                    if (!string.IsNullOrWhiteSpace(wanted))
                    {
                        var mt = FindMullionType(b, wanted);
                        if (mt == null)
                            AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_MISSING", name, $"Mullion type '{wanted}' ({slot.Side}) of wall type '{name}' is not in the project; that side has no mullion.");
                        else
                            id = mt.Id;
                    }
                    var p = type.get_Parameter(slot.Param);
                    if (p != null && !p.IsReadOnly)
                        p.Set(id);
                }
            }

            string panel = JsonCodec.GetString(curtain, "panel");
            if (!string.IsNullOrWhiteSpace(panel))
            {
                var pt = FindPanelType(b, panel);
                if (pt == null)
                    AddCurtainWarning(b, "CURTAIN_PANEL_TYPE_MISSING", name, $"Panel type '{panel}' of wall type '{name}' is not in the project; the default panel stays.");
                else
                {
                    var p = type.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL);
                    if (p != null && !p.IsReadOnly)
                        p.Set(pt.Id);
                }
            }
        }

        /// <summary>
        /// Creates a curtain wall type with mullions and panels set on the type, as a modeller would do it:
        /// Revit then keeps them on every grid line, including lines added later by hand.
        /// Existing types created by bimmux are updated in place when the IR changes; pre-existing project
        /// types are never mutated and emit CURTAIN_TYPE_DIFFERS if their composition differs from IR.
        /// </summary>
        private static SystemTypeEnsureOutcome EnsureCurtainWallType(
            BimBuildContext b,
            Dictionary<string, object> curtain,
            string name,
            Dictionary<string, double> irPanelThicknessByName,
            out List<string> updatedChanges)
        {
            updatedChanges = null;
            var present = b.WallTypes.FirstOrDefault(t => string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase));
            if (present != null)
            {
                if (present.Kind != WallKind.Curtain)
                    throw CurtainEx("CURTAIN_TYPE_CONFLICT", $"Wall type '{name}' already exists in the project and is not a curtain wall type.", name);

                bool isOwned = IsBimmuxOwnedElementType(present);
                var actual = ReadCurtainWallTypeSnapshot(b.Doc, present);
                double? expectedPanelThicknessMm = null;
                string panelName = JsonCodec.GetString(curtain, "panel")?.Trim();
                if (!string.IsNullOrEmpty(panelName) &&
                    irPanelThicknessByName != null &&
                    irPanelThicknessByName.TryGetValue(panelName, out double panelTh))
                {
                    expectedPanelThicknessMm = panelTh;
                }

                var eval = CurtainTypeDiffHelper.EvaluateCurtainWallType(name, actual, curtain, expectedPanelThicknessMm, isOwned);
                if (eval.Action == ExistingTypeAction.WarnUnownedDiffers && eval.Warning != null)
                {
                    b.Warnings.Add(eval.Warning);
                    return SystemTypeEnsureOutcome.Unchanged;
                }
                if (eval.Action == ExistingTypeAction.UpdateOwnedInPlace)
                {
                    ApplyCurtainWallTypeSpec(b, present, curtain, name, isNew: false);
                    updatedChanges = eval.Differences;
                    return SystemTypeEnsureOutcome.Updated;
                }
                return SystemTypeEnsureOutcome.Unchanged;
            }

            var seed = b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Curtain);
            if (seed == null)
            {
                AddCurtainWarning(b, "CURTAIN_TYPE_NOT_CREATED", name, $"No curtain wall type in the project to duplicate '{name}' from.");
                return SystemTypeEnsureOutcome.Unchanged;
            }

            var type = (WallType)seed.Duplicate(name);
            ApplyCurtainWallTypeSpec(b, type, curtain, name, isNew: true);
            MarkBimmuxOwnedElementType(type);
            b.WallTypes.Add(type);
            return SystemTypeEnsureOutcome.Created;
        }

        /// <summary>
        /// Curtain templates have no flip arrows, and without them Revit refuses to change the hinge side
        /// or the swing direction of a placed door.
        /// </summary>
        private static void AddFlipControls(Document famDoc, View planView, Dictionary<string, double> varsMm)
        {
            double width = varsMm.TryGetValue("Width", out double w) ? w : 900.0;
            famDoc.FamilyCreate.NewControl(ControlShape.DoubleHorizontalArrow, planView, new XYZ(0, -width * 0.25 / 304.8, 0));
            famDoc.FamilyCreate.NewControl(ControlShape.DoubleVerticalArrow, planView, new XYZ(0, width * 0.25 / 304.8, 0));
        }

        // ------------------------------------------------------------------
        // Grid of one wall
        // ------------------------------------------------------------------

        private sealed class CurtainFrame
        {
            public Wall Wall;
            public Curve Curve;
            public double BaseZ;
            public double Height;
            public double Length => Curve.Length;

            /// <summary>Distance from the start of the wall curve, ft.</summary>
            public double Along(XYZ p)
            {
                var flat = new XYZ(p.X, p.Y, Curve.GetEndPoint(0).Z);
                if (Curve is Line line)
                    return (flat - line.GetEndPoint(0)).DotProduct(line.Direction);
                var hit = Curve.Project(flat);
                return hit == null ? 0.0 : Curve.ComputeNormalizedParameter(hit.Parameter) * Curve.Length;
            }

            public XYZ PointAt(double along, double up)
            {
                var p = Curve.Evaluate(along / Curve.Length, true);
                return new XYZ(p.X, p.Y, BaseZ + up);
            }
        }

        private static CurtainFrame ReadCurtainFrame(Wall wall)
        {
            var curve = (wall?.Location as LocationCurve)?.Curve;
            if (curve == null || wall.CurtainGrid == null)
                return null;
            var level = wall.Document.GetElement(wall.LevelId) as Level;
            double baseZ = (level?.ProjectElevation ?? 0.0) + (wall.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET)?.AsDouble() ?? 0.0);
            double height = wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.AsDouble() ?? 0.0;
            return new CurtainFrame { Wall = wall, Curve = curve, BaseZ = baseZ, Height = height };
        }

        private static double LinePosition(CurtainFrame f, CurtainGridLine line)
        {
            var mid = line.FullCurve.Evaluate(0.5, true);
            return line.IsUGridLine ? mid.Z - f.BaseZ : f.Along(mid);
        }

        private static List<(CurtainGridLine Line, double At)> GridLines(CurtainFrame f, bool horizontal)
        {
            var ids = horizontal ? f.Wall.CurtainGrid.GetUGridLineIds() : f.Wall.CurtainGrid.GetVGridLineIds();
            return ids.Select(id => f.Wall.Document.GetElement(id) as CurtainGridLine)
                .Where(l => l != null)
                .Select(l => (l, LinePosition(f, l)))
                .OrderBy(x => x.Item2)
                .ToList();
        }

        private static void SyncGridLines(BimBuildContext b, CurtainFrame f, bool horizontal, List<double> wantedFt, bool ownsTypeLines, string syncKey)
        {
            var present = GridLines(f, horizontal);
            if (!ownsTypeLines)
            {
                // Legacy offsets lists only add to what the wall type lays out itself.
                var typeDriven = present.Where(p => p.Line.Lock).Select(p => p.At).ToList();
                present = present.Where(p => !p.Line.Lock).ToList();
                wantedFt = wantedFt.Where(w => !typeDriven.Any(t => Math.Abs(t - w) < CurtainGridTolMm / 304.8)).ToList();
            }

            var match = MatchCurtainLines(present.Select(p => p.At).ToList(), wantedFt);
            var toAdd = new HashSet<int>(Enumerable.Range(0, wantedFt.Count));
            var moves = new List<(CurtainGridLine Line, double From, double To, int Wanted)>();
            for (int i = 0; i < present.Count; i++)
            {
                if (match[i] < 0)
                {
                    if (present[i].Line.Lock) present[i].Line.Lock = false;
                    b.Doc.Delete(present[i].Line.Id);
                    continue;
                }
                toAdd.Remove(match[i]);
                double to = wantedFt[match[i]];
                if (Math.Abs(to - present[i].At) > 1e-5)
                    moves.Add((present[i].Line, present[i].At, to, match[i]));
            }

            // Outermost first, so that a line never has to pass its neighbour.
            foreach (var m in moves.Where(m => m.To > m.From).OrderByDescending(m => m.From)
                         .Concat(moves.Where(m => m.To < m.From).OrderBy(m => m.From)))
            {
                try
                {
                    if (m.Line.Lock) m.Line.Lock = false;
                    ElementTransformUtils.MoveElement(b.Doc, m.Line.Id, horizontal
                        ? XYZ.BasisZ * (m.To - m.From)
                        : f.PointAt(m.To, 0) - f.PointAt(m.From, 0));
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException)
                {
                    // Lines of a curved wall can refuse to move: replace this one.
                    b.Doc.Delete(m.Line.Id);
                    toAdd.Add(m.Wanted);
                }
            }

            foreach (int w in toAdd.OrderBy(x => x))
            {
                try
                {
                    f.Wall.CurtainGrid.AddGridLine(horizontal, horizontal
                        ? f.PointAt(f.Length / 2.0, wantedFt[w])
                        : f.PointAt(wantedFt[w], f.Height / 2.0), false);
                }
                catch (Exception ex)
                {
                    AddCurtainWarning(b, "CURTAIN_GRID_LINE_FAILED", syncKey,
                        $"{(horizontal ? "Horizontal" : "Vertical")} grid line at {wantedFt[w] * 304.8:F1} mm was not added: {ex.Message}");
                }
            }
            b.Doc.Regenerate();

            var got = GridLines(f, horizontal).Select(x => x.At).ToList();
            foreach (double w in wantedFt)
            {
                if (!got.Any(g => Math.Abs(g - w) < CurtainGridTolMm / 304.8))
                {
                    AddCurtainWarning(b, "CURTAIN_GRID_DRIFT", syncKey,
                        $"{(horizontal ? "Horizontal" : "Vertical")} grid line should be at {w * 304.8:F1} mm; the wall has lines at {string.Join(", ", got.Select(g => (g * 304.8).ToString("F1")))} mm.");
                }
            }
        }

        internal static Dictionary<string, object> GetCurtainMullionParameters(Dictionary<string, object> el)
        {
            var spec = JsonCodec.FindObject(el, "curtain");
            return JsonCodec.FindObject(spec, "mullion_parameters");
        }

        internal static Dictionary<string, object> GetCurtainPanelParameters(Dictionary<string, object> el)
        {
            var spec = JsonCodec.FindObject(el, "curtain");
            return JsonCodec.FindObject(spec, "panel_parameters");
        }

        internal static Dictionary<string, Dictionary<string, object>> GetCurtainPanelParametersByType(Dictionary<string, object> el)
        {
            var spec = JsonCodec.FindObject(el, "curtain");
            var raw = JsonCodec.FindObject(spec, "panel_parameters_by_type");
            if (raw == null || raw.Count == 0)
                return null;

            var result = new Dictionary<string, Dictionary<string, object>>(StringComparer.Ordinal);
            foreach (var kv in raw)
            {
                if (!string.IsNullOrWhiteSpace(kv.Key) && kv.Value is Dictionary<string, object> map)
                    result[kv.Key] = map;
            }
            return result.Count > 0 ? result : null;
        }

        internal static bool HasAnyCurtainPanelParameters(Dictionary<string, object> el)
        {
            var common = GetCurtainPanelParameters(el);
            if (common != null && common.Count > 0)
                return true;
            var byType = GetCurtainPanelParametersByType(el);
            return byType != null && byType.Values.Any(m => m != null && m.Count > 0);
        }

        /// <summary>
        /// Pure-managed overlay computing effective instance parameters for one curtain panel:
        /// <c>curtain.panel_parameters</c> overlaid per parameter name by the matching entry of
        /// <c>curtain.panel_parameters_by_type</c> (matched exact, then case-insensitively on trimmed type name).
        /// </summary>
        internal static Dictionary<string, object> GetEffectiveCurtainPanelParameters(
            Dictionary<string, object> el,
            string panelTypeName)
        {
            var effective = new Dictionary<string, object>(StringComparer.Ordinal);
            var common = GetCurtainPanelParameters(el);
            if (common != null)
            {
                foreach (var kv in common)
                    effective[kv.Key] = kv.Value;
            }

            var byType = GetCurtainPanelParametersByType(el);
            if (byType != null && !string.IsNullOrWhiteSpace(panelTypeName))
            {
                string trimmed = panelTypeName.Trim();
                if (!byType.TryGetValue(trimmed, out var overlay))
                {
                    foreach (var kv in byType)
                    {
                        if (string.Equals(kv.Key.Trim(), trimmed, StringComparison.OrdinalIgnoreCase))
                        {
                            overlay = kv.Value;
                            break;
                        }
                    }
                }
                if (overlay != null)
                {
                    foreach (var kv in overlay)
                        effective[kv.Key] = kv.Value;
                }
            }

            return effective;
        }

        /// <summary>
        /// Pure-managed check returning any keys in <c>curtain.panel_parameters_by_type</c>
        /// that match no panel type present on the wall.
        /// </summary>
        internal static List<string> FindUnmatchedCurtainPanelParameterTypes(
            Dictionary<string, object> el,
            IEnumerable<string> presentPanelTypeNames)
        {
            var unmatched = new List<string>();
            var byType = GetCurtainPanelParametersByType(el);
            if (byType == null || byType.Count == 0)
                return unmatched;

            var present = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (presentPanelTypeNames != null)
            {
                foreach (var name in presentPanelTypeNames)
                {
                    if (!string.IsNullOrWhiteSpace(name))
                        present.Add(name.Trim());
                }
            }

            foreach (var key in byType.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
            {
                if (!present.Contains(key.Trim()))
                    unmatched.Add(key);
            }
            return unmatched;
        }

        /// <summary>
        /// Pure-managed collector mapping each curtain wall sync_key to the set of (column, row) cells
        /// claimed by own IR elements (doors, windows, or custom panels with host_sync_key + cell).
        /// </summary>
        internal static Dictionary<string, HashSet<(int Column, int Row)>> CollectCurtainInsertCellsByWall(
            IEnumerable<Dictionary<string, object>> elements)
        {
            var map = new Dictionary<string, HashSet<(int Column, int Row)>>(StringComparer.Ordinal);
            if (elements == null)
                return map;

            foreach (var el in elements)
            {
                if (el == null) continue;
                string hostKey = JsonCodec.GetString(el, "host_sync_key")?.Trim();
                if (string.IsNullOrEmpty(hostKey)) continue;
                var cellObj = JsonCodec.FindObject(el, "cell");
                if (!TryReadCell(cellObj, out int col, out int row)) continue;
                if (!map.TryGetValue(hostKey, out var set))
                {
                    set = new HashSet<(int Column, int Row)>();
                    map[hostKey] = set;
                }
                set.Add((col, row));
            }
            return map;
        }

        /// <summary>
        /// Pure-managed guard deciding whether a curtain panel must be skipped when applying
        /// wall-level <c>curtain.panel_parameters</c> or aggregating them on pull.
        /// Doors, windows, own tracked IR elements, and cells claimed by an IR insert keep their own parameters.
        /// </summary>
        internal static bool ShouldExcludeCurtainPanelFromWallParams(
            bool isDoorOrWindowCategory,
            bool isOwnTrackedIrElement,
            bool isCellClaimedByIrInsert)
        {
            return isDoorOrWindowCategory || isOwnTrackedIrElement || isCellClaimedByIrInsert;
        }

        /// <summary>
        /// Pure-managed enumerator of shared parameter binding requests implied by
        /// <c>curtain.mullion_parameters</c>, <c>curtain.panel_parameters</c>, and
        /// <c>curtain.panel_parameters_by_type</c> before a wall exists in Revit.
        /// </summary>
        internal static IEnumerable<(string Name, object Value, string CategoryKey)> EnumerateCurtainPartSharedParamRequests(
            Dictionary<string, object> el,
            bool hasBasicWallPanel = false)
        {
            var basicSet = hasBasicWallPanel ? new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "__any_basic__" } : null;
            return EnumerateCurtainPartSharedParamRequests(el, basicSet, defaultPanelTypeName: null, forceBasicForCommon: hasBasicWallPanel);
        }

        internal static IEnumerable<(string Name, object Value, string CategoryKey)> EnumerateCurtainPartSharedParamRequests(
            Dictionary<string, object> el,
            ISet<string> basicWallTypeNames,
            string defaultPanelTypeName = null,
            bool forceBasicForCommon = false)
        {
            var mullionParams = GetCurtainMullionParameters(el);
            if (mullionParams != null)
            {
                foreach (var kv in mullionParams)
                {
                    if (kv.Value != null)
                        yield return (kv.Key, kv.Value, "OST_CurtainWallMullions");
                }
            }

            if (!HasAnyCurtainPanelParameters(el))
                yield break;

            var candidateTypes = new List<string>();
            var seenTypes = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            void AddType(string name)
            {
                if (!string.IsNullOrWhiteSpace(name) && seenTypes.Add(name.Trim()))
                    candidateTypes.Add(name.Trim());
            }

            AddType(defaultPanelTypeName);
            var curtainSpec = JsonCodec.FindObject(el, "curtain");
            if (curtainSpec != null && curtainSpec.TryGetValue("panels", out var panelsRaw) && panelsRaw is IList<object> panelsList)
            {
                foreach (var item in panelsList.OfType<Dictionary<string, object>>())
                    AddType(JsonCodec.GetString(item, "type"));
            }
            var byType = GetCurtainPanelParametersByType(el);
            if (byType != null)
            {
                foreach (var key in byType.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
                    AddType(key);
            }

            bool yieldedNonBasicCommon = false;
            foreach (var pType in candidateTypes)
            {
                bool isBasic = basicWallTypeNames != null && basicWallTypeNames.Contains(pType);
                string catKey = isBasic ? "OST_Walls" : "OST_CurtainWallPanels";
                if (!isBasic)
                    yieldedNonBasicCommon = true;
                foreach (var kv in GetEffectiveCurtainPanelParameters(el, pType))
                {
                    if (kv.Value != null)
                        yield return (kv.Key, kv.Value, catKey);
                }
            }

            var commonParams = GetCurtainPanelParameters(el);
            if (commonParams != null && commonParams.Count > 0)
            {
                if (!yieldedNonBasicCommon)
                {
                    foreach (var kv in commonParams)
                    {
                        if (kv.Value != null)
                            yield return (kv.Key, kv.Value, "OST_CurtainWallPanels");
                    }
                }
                if (forceBasicForCommon)
                {
                    foreach (var kv in commonParams)
                    {
                        if (kv.Value != null)
                            yield return (kv.Key, kv.Value, "OST_Walls");
                    }
                }
            }
        }

        /// <summary>
        /// Pure-managed equality check for pulled parameter values (strings, bools, numbers, and unit objects).
        /// </summary>
        internal static bool PulledParamValuesEqual(object a, object b)
        {
            if (ReferenceEquals(a, b))
                return true;
            if (a == null || b == null)
                return false;

            if (a is string sa && b is string sb)
                return string.Equals(sa, sb, StringComparison.Ordinal);

            if (a is bool ba && b is bool bb)
                return ba == bb;

            if (IsNumericValue(a) && IsNumericValue(b))
            {
                double da = Convert.ToDouble(a, System.Globalization.CultureInfo.InvariantCulture);
                double db = Convert.ToDouble(b, System.Globalization.CultureInfo.InvariantCulture);
                return Math.Abs(da - db) <= 1e-6;
            }

            if (a is Dictionary<string, object> dictA && b is Dictionary<string, object> dictB)
            {
                if (dictA.Count != dictB.Count)
                    return false;
                foreach (var kv in dictA)
                {
                    if (!dictB.TryGetValue(kv.Key, out var bv) || !PulledParamValuesEqual(kv.Value, bv))
                        return false;
                }
                return true;
            }

            return Equals(a, b);
        }

        private static bool IsNumericValue(object v) =>
            v is int || v is long || v is short || v is byte || v is sbyte ||
            v is uint || v is ulong || v is ushort || v is double || v is float || v is decimal;

        /// <summary>
        /// Pure-managed intersection returning only parameters present with equal values across every part.
        /// Returns null when <paramref name="perPartParams"/> is empty or no parameter is uniform.
        /// </summary>
        internal static Dictionary<string, object> IntersectUniformParameters(
            IReadOnlyList<Dictionary<string, object>> perPartParams)
        {
            if (perPartParams == null || perPartParams.Count == 0)
                return null;

            var first = perPartParams[0];
            if (first == null || first.Count == 0)
                return null;

            var uniform = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (var kv in first)
            {
                if (kv.Value == null)
                    continue;
                bool allEqual = true;
                for (int i = 1; i < perPartParams.Count; i++)
                {
                    var other = perPartParams[i];
                    if (other == null || !other.TryGetValue(kv.Key, out var otherVal) || !PulledParamValuesEqual(kv.Value, otherVal))
                    {
                        allEqual = false;
                        break;
                    }
                }
                if (allEqual)
                    uniform[kv.Key] = kv.Value;
            }

            return uniform.Count > 0 ? uniform : null;
        }

        /// <summary>
        /// Pure-managed pull splitter for curtain panels:
        /// parameters uniform over all panels go to <c>Common</c> (<c>panel_parameters</c>);
        /// parameters uniform only within a single panel type go to <c>ByType</c> (<c>panel_parameters_by_type</c>).
        /// </summary>
        internal static (Dictionary<string, object> Common, Dictionary<string, Dictionary<string, object>> ByType)
            SplitUniformCurtainPanelParameters(
                IReadOnlyList<(string TypeName, Dictionary<string, object> Parameters)> panels)
        {
            if (panels == null || panels.Count == 0)
                return (null, null);

            var common = IntersectUniformParameters(panels.Select(p => p.Parameters).ToList());

            var groups = new Dictionary<string, List<Dictionary<string, object>>>(StringComparer.Ordinal);
            foreach (var (typeName, paramMap) in panels)
            {
                if (string.IsNullOrWhiteSpace(typeName))
                    continue;
                string key = typeName.Trim();
                if (!groups.TryGetValue(key, out var list))
                {
                    list = new List<Dictionary<string, object>>();
                    groups[key] = list;
                }
                list.Add(paramMap);
            }

            Dictionary<string, Dictionary<string, object>> byType = null;
            if (groups.Count > 0)
            {
                foreach (var typeName in groups.Keys.OrderBy(k => k, StringComparer.Ordinal))
                {
                    var uniform = IntersectUniformParameters(groups[typeName]);
                    if (uniform == null || uniform.Count == 0)
                        continue;

                    var specific = new Dictionary<string, object>(StringComparer.Ordinal);
                    foreach (var kv in uniform)
                    {
                        if (common != null && common.TryGetValue(kv.Key, out var commonVal) && PulledParamValuesEqual(commonVal, kv.Value))
                            continue;
                        specific[kv.Key] = kv.Value;
                    }
                    if (specific.Count > 0)
                    {
                        byType ??= new Dictionary<string, Dictionary<string, object>>(StringComparer.Ordinal);
                        byType[typeName] = specific;
                    }
                }
            }

            return (common, byType);
        }

        internal static bool HasCurtainSpec(Dictionary<string, object> el)
        {
            return JsonCodec.FindObject(el, "curtain") != null
                || ReadNumberList(el, "curtain_u_offsets").Count > 0
                || ReadNumberList(el, "curtain_v_offsets").Count > 0;
        }

        /// <summary>Brings the grid, panels and mullions of a curtain wall to what the IR says, in place.</summary>
        private static void SyncCurtainWall(BimBuildContext b, Wall wall, Dictionary<string, object> el, string syncKey)
        {
            b.Doc.Regenerate();
            var f = ReadCurtainFrame(wall);
            if (f == null)
            {
                AddCurtainWarning(b, "CURTAIN_GRID_MISSING", syncKey,
                    $"Wall type '{wall.WallType?.Name}' has no curtain grid; choose a curtain wall type.");
                return;
            }

            var spec = JsonCodec.FindObject(el, "curtain");
            if (spec == null)
            {
                double edge = 0.05;
                SyncGridLines(b, f, true, ReadNumberList(el, "curtain_u_offsets").Select(b.Ctx.ToFeet).Where(u => u > edge && u < f.Height - edge).ToList(), false, syncKey);
                SyncGridLines(b, f, false, ReadNumberList(el, "curtain_v_offsets").Select(b.Ctx.ToFeet).Where(v => v > edge && v < f.Length - edge).ToList(), false, syncKey);
                return;
            }

            bool hasColumns = spec.TryGetValue("columns", out var colRaw) && colRaw != null;
            bool hasRows = spec.TryGetValue("rows", out var rowRaw) && rowRaw != null;
            bool hasPanels = CurtainFidelityHelper.ShouldSyncCellPanels(spec);
            bool hasRemoved = spec.TryGetValue("remove_mullions", out var remRaw) && remRaw != null;
            bool hasMullionTypes = spec.TryGetValue("mullion_types", out var mtRaw) && mtRaw != null;
            bool hasRemovedGrid = (spec.TryGetValue("removed_grid_segments", out var rgsRaw) && rgsRaw != null)
                || (spec.TryGetValue("merged_cells", out var mcRaw) && mcRaw != null);
            bool hasMullionJoins = spec.TryGetValue("mullion_joins", out var mjRaw) && mjRaw != null;

            List<double> Lines(string axis, double totalFt) =>
                CurtainLinePositionsMm(ReadNumberList(spec, axis).Select(x => b.Ctx.ToFeet(x) * 304.8).ToList(), totalFt * 304.8, axis, syncKey)
                    .Select(mm => mm / 304.8).ToList();
            if (hasColumns)
                SyncGridLines(b, f, false, Lines("columns", f.Length), true, syncKey);
            if (hasRows)
                SyncGridLines(b, f, true, Lines("rows", f.Height), true, syncKey);

            // Remove/restore interior grid segments BEFORE panels and mullions so merged cells form first.
            if (hasColumns || hasRows || hasRemovedGrid)
                SyncRemovedGridSegments(b, f, spec, syncKey);

            // Only override cell panels when `curtain.panels` is explicitly supplied; omitting it preserves existing panels on update.
            if (hasPanels)
                SyncCellPanels(b, f, spec, syncKey);
            if (hasColumns || hasRows || hasRemoved || hasRemovedGrid)
                SyncRemovedMullions(b, f, spec, syncKey);
            if (hasColumns || hasRows || hasMullionTypes)
                SyncMullionTypes(b, f, spec, hasMullionTypes, syncKey);
            if (hasMullionJoins)
                SyncMullionJoins(b, f, spec, syncKey);
        }

        // ------------------------------------------------------------------
        // Curtain mullions & panels parameter application
        // ------------------------------------------------------------------

        internal static List<Element> GetCurtainWallMullionElements(Wall wall)
        {
            var result = new List<Element>();
            if (wall?.CurtainGrid == null)
                return result;
            var doc = wall.Document;
            var seen = new HashSet<long>();
            foreach (var id in wall.CurtainGrid.GetMullionIds())
            {
                var elem = doc.GetElement(id);
                if (elem != null && elem.IsValidObject && seen.Add(elem.Id.Value))
                    result.Add(elem);
            }
            return result;
        }

        private static Element ResolveCurtainPanelElement(Document doc, Element rawElem)
        {
            if (rawElem == null || !rawElem.IsValidObject)
                return null;
            if (rawElem is Panel panel)
            {
                try
                {
                    var hostPanelId = panel.FindHostPanel();
                    if (hostPanelId != null && hostPanelId != ElementId.InvalidElementId)
                    {
                        var hostPanel = doc.GetElement(hostPanelId);
                        if (hostPanel != null && hostPanel.IsValidObject)
                            return hostPanel;
                    }
                }
                catch { }
            }
            return rawElem;
        }

        private static bool IsOwnTrackedCurtainPart(Element elem, string wallSyncKey)
        {
            var tr = ElementTracker.TryRead(elem);
            if (tr == null || string.IsNullOrEmpty(tr.SyncKey))
                return false;
            return string.IsNullOrEmpty(wallSyncKey) || !string.Equals(tr.SyncKey, wallSyncKey, StringComparison.Ordinal);
        }

        /// <summary>
        /// Returns all panel elements of a curtain wall (including basic walls embedded in cells)
        /// excluding doors, windows, own tracked IR elements, and cells claimed by IR inserts.
        /// </summary>
        internal static List<Element> GetCurtainWallPanelsExcludingOwn(
            Wall wall,
            string wallSyncKey,
            HashSet<(int Column, int Row)> claimedCells = null)
        {
            var result = new List<Element>();
            if (wall?.CurtainGrid == null)
                return result;

            var doc = wall.Document;
            HashSet<long> claimedPanelIds = null;
            if (claimedCells != null && claimedCells.Count > 0)
            {
                var f = ReadCurtainFrame(wall);
                if (f != null)
                {
                    claimedPanelIds = new HashSet<long>();
                    foreach (var cell in ReadCells(f))
                    {
                        if (cell.Filling != null && claimedCells.Contains((cell.Column, cell.Row)))
                            claimedPanelIds.Add(cell.Filling.Id.Value);
                    }
                }
            }

            var seen = new HashSet<long>();
            foreach (var id in wall.CurtainGrid.GetPanelIds())
            {
                var rawElem = doc.GetElement(id);
                var elem = ResolveCurtainPanelElement(doc, rawElem);
                if (elem == null || !elem.IsValidObject)
                    continue;

                bool isDoorOrWindow = IsCurtainInsert(elem) || (rawElem != elem && IsCurtainInsert(rawElem));
                bool isOwnTracked = IsOwnTrackedCurtainPart(elem, wallSyncKey)
                    || (rawElem != elem && IsOwnTrackedCurtainPart(rawElem, wallSyncKey));
                bool isClaimedCell = claimedPanelIds != null
                    && (claimedPanelIds.Contains(id.Value) || claimedPanelIds.Contains(elem.Id.Value));

                if (ShouldExcludeCurtainPanelFromWallParams(isDoorOrWindow, isOwnTracked, isClaimedCell))
                    continue;

                if (seen.Add(elem.Id.Value))
                    result.Add(elem);
            }
            return result;
        }

        internal static string GetCurtainPanelTypeName(Element panel)
        {
            if (panel == null || !panel.IsValidObject)
                return null;
            if (panel is Wall wall)
                return wall.WallType?.Name;
            if (panel is FamilyInstance fi && fi.Symbol != null)
                return fi.Symbol.Name;
            var tid = panel.GetTypeId();
            if (tid != null && tid != ElementId.InvalidElementId)
                return (panel.Document?.GetElement(tid) as ElementType)?.Name;
            return null;
        }

        internal static void ApplyCurtainPartParameters(BimBuildContext b, Wall wall, Dictionary<string, object> el, string syncKey)
        {
            if (b == null || wall?.CurtainGrid == null || el == null)
                return;

            var mullionParams = GetCurtainMullionParameters(el);
            bool hasMullionParams = mullionParams != null && mullionParams.Count > 0;
            bool hasPanelParams = HasAnyCurtainPanelParameters(el);
            bool hasByTypeKeys = GetCurtainPanelParametersByType(el) != null;
            if (!hasMullionParams && !hasPanelParams && !hasByTypeKeys)
                return;

            if (hasMullionParams)
            {
                string mullionKey = string.IsNullOrEmpty(syncKey) ? "#mullions" : syncKey + "#mullions";
                foreach (var mullion in GetCurtainWallMullionElements(wall))
                {
                    foreach (var kv in mullionParams)
                        TrySetParameter(b, mullion, kv.Key, kv.Value, mullionKey, isInstance: true);
                }
            }

            if (hasPanelParams || hasByTypeKeys)
            {
                string panelKey = string.IsNullOrEmpty(syncKey) ? "#panels" : syncKey + "#panels";
                HashSet<(int Column, int Row)> claimedCells = null;
                if (!string.IsNullOrEmpty(syncKey))
                    b.CurtainInsertCellsByWall.TryGetValue(syncKey, out claimedCells);

                var panels = GetCurtainWallPanelsExcludingOwn(wall, syncKey, claimedCells);
                var presentTypeNames = new List<string>(panels.Count);
                foreach (var panel in panels)
                {
                    string pTypeName = GetCurtainPanelTypeName(panel);
                    if (!string.IsNullOrWhiteSpace(pTypeName))
                        presentTypeNames.Add(pTypeName);
                    var effective = GetEffectiveCurtainPanelParameters(el, pTypeName);
                    foreach (var kv in effective)
                        TrySetParameter(b, panel, kv.Key, kv.Value, panelKey, isInstance: true);
                }

                foreach (var unmatched in FindUnmatchedCurtainPanelParameterTypes(el, presentTypeNames))
                    b.UnmatchedCurtainPanelTypes.Record(unmatched, syncKey);
            }
        }

        // ------------------------------------------------------------------
        // Cells
        // ------------------------------------------------------------------

        private sealed class CurtainCell
        {
            public int Column, Row;
            public double Left, Right, Bottom, Top;
            public FamilyInstance Filling;
        }

        /// <summary>
        /// Reads interior grid segments currently removed via <c>CurtainGridLine.RemoveSegment</c>.
        /// </summary>
        private static List<(bool Horizontal, int LineIndex, int SegmentIndex)> ReadSkippedGridSegments(
            CurtainFrame f,
            IReadOnlyList<(CurtainGridLine Line, double At)> vLines,
            IReadOnlyList<(CurtainGridLine Line, double At)> uLines,
            IReadOnlyList<double> vBounds,
            IReadOnlyList<double> uBounds)
        {
            var skippedSegments = new List<(bool Horizontal, int LineIndex, int SegmentIndex)>();
            foreach (bool horizontal in new[] { false, true })
            {
                var lines = horizontal ? uLines : vLines;
                var crossBounds = horizontal ? vBounds : uBounds;
                for (int lineIdx = 0; lineIdx < lines.Count; lineIdx++)
                {
                    try
                    {
                        foreach (Curve seg in lines[lineIdx].Line.SkippedSegmentCurves)
                        {
                            for (int s = 0; s < crossBounds.Count - 1; s++)
                            {
                                double mid = (crossBounds[s] + crossBounds[s + 1]) / 2.0;
                                if (InSegment(f, horizontal, seg, mid))
                                    skippedSegments.Add((horizontal, lineIdx, s));
                            }
                        }
                    }
                    catch { }
                }
            }
            return skippedSegments;
        }

        /// <summary>
        /// Cells of the wall with what fills them now (a system panel, a door, a window), matched 1-to-1
        /// against connected merged components so non-rectangular merged panels never steal neighbor cells.
        /// </summary>
        private static List<CurtainCell> ReadCells(CurtainFrame f)
        {
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            var cells = new List<CurtainCell>();
            var cellLookup = new Dictionary<(int Column, int Row), CurtainCell>();
            for (int c = 0; c < colCount; c++)
            {
                for (int r = 0; r < rowCount; r++)
                {
                    var cell = new CurtainCell
                    {
                        Column = c,
                        Row = r,
                        Left = vBounds[c],
                        Right = vBounds[c + 1],
                        Bottom = uBounds[r],
                        Top = uBounds[r + 1]
                    };
                    cells.Add(cell);
                    cellLookup[(c, r)] = cell;
                }
            }

            var skipped = ReadSkippedGridSegments(f, vLines, uLines, vBounds, uBounds);
            var components = CurtainFidelityHelper.ComputeMergedCellComponents(colCount, rowCount, skipped);

            var panelGeoms = new List<(FamilyInstance Panel, double? MinAlong, double? MaxAlong, double? MinZ, double? MaxZ, double? OriginAlong, double? OriginZ)>();
            foreach (var id in f.Wall.CurtainGrid.GetPanelIds())
            {
                if (!(f.Wall.Document.GetElement(id) is FamilyInstance panel))
                    continue;
                double? minAlong = null, maxAlong = null, minZ = null, maxZ = null;
                try
                {
                    var bb = panel.get_BoundingBox(null);
                    if (bb != null && bb.Min != null && bb.Max != null)
                    {
                        var corners = new[]
                        {
                            new XYZ(bb.Min.X, bb.Min.Y, bb.Min.Z),
                            new XYZ(bb.Max.X, bb.Min.Y, bb.Min.Z),
                            new XYZ(bb.Min.X, bb.Max.Y, bb.Min.Z),
                            new XYZ(bb.Max.X, bb.Max.Y, bb.Min.Z)
                        };
                        minAlong = corners.Min(p => f.Along(p));
                        maxAlong = corners.Max(p => f.Along(p));
                        minZ = bb.Min.Z - f.BaseZ;
                        maxZ = bb.Max.Z - f.BaseZ;
                    }
                }
                catch { }

                double? originAlong = null, originZ = null;
                try
                {
                    var o = panel.GetTransform().Origin;
                    originAlong = f.Along(o);
                    originZ = o.Z - f.BaseZ;
                }
                catch { }

                panelGeoms.Add((panel, minAlong, maxAlong, minZ, maxZ, originAlong, originZ));
            }

            var assigned = CurtainFidelityHelper.AssignPanelsToMergedComponents(
                colCount, rowCount, vBounds, uBounds, components, panelGeoms);
            foreach (var kv in assigned)
            {
                if (cellLookup.TryGetValue(kv.Key, out var cell))
                    cell.Filling = kv.Value;
            }
            return cells;
        }

        private static CurtainCell RequireCell(CurtainFrame f, int column, int row, string syncKey)
        {
            var cells = ReadCells(f);
            var cell = cells.FirstOrDefault(c => c.Column == column && c.Row == row);
            if (cell?.Filling == null)
            {
                throw CurtainEx(
                    "CURTAIN_CELL_NOT_FOUND",
                    $"'{syncKey}': curtain wall has no cell column {column}, row {row} that can take a panel (columns 0..{cells.Max(c => c.Column)}, rows 0..{cells.Max(c => c.Row)}).",
                    syncKey);
            }
            return cell;
        }

        internal static bool IsCurtainInsert(Element e)
        {
            long cat = e?.Category?.Id.Value ?? 0L;
            return cat == (long)BuiltInCategory.OST_Doors || cat == (long)BuiltInCategory.OST_Windows;
        }

        private static Element SetCellFilling(Document doc, CurtainFrame f, FamilyInstance filling, ElementId typeId)
        {
            if (filling.GetTypeId() == typeId)
                return filling;
            if (filling.Pinned)
                filling.Pinned = false;
            var type = doc.GetElement(typeId) as ElementType;
            return f.Wall.CurtainGrid.ChangePanelType(filling, type) ?? filling;
        }

        private static void SyncCellPanels(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            var wanted = new Dictionary<(int, int), ElementId>();
            if (spec.TryGetValue("panels", out var raw) && raw is IList<object> list)
            {
                foreach (var item in list.OfType<Dictionary<string, object>>())
                {
                    if (!TryReadCell(item, out int c, out int r))
                        continue;
                    string name = JsonCodec.GetString(item, "type");
                    var type = FindPanelType(b, name);
                    if (type == null)
                        AddCurtainWarning(b, "CURTAIN_PANEL_TYPE_MISSING", syncKey, $"Panel type '{name}' for cell {c}/{r} is not in the project; the default panel stays.");
                    else
                        wanted[(c, r)] = type.Id;
                }
            }

            var typical = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId() ?? ElementId.InvalidElementId;
            var fillingById = new Dictionary<long, FamilyInstance>();
            var cellEntries = new List<(long PanelId, int Column, int Row, bool IsInsert)>();
            foreach (var cell in ReadCells(f))
            {
                if (cell.Filling == null)
                    continue;
                long panelId = cell.Filling.Id.Value;
                bool isInsert = IsCurtainInsert(cell.Filling);
                if (!isInsert && !fillingById.ContainsKey(panelId))
                    fillingById[panelId] = cell.Filling;
                cellEntries.Add((panelId, cell.Column, cell.Row, isInsert));
            }

            var (updates, unmatched) = CurtainFidelityHelper.PlanCellPanelUpdates(
                cellEntries,
                wanted,
                typical,
                hasDefaultType: typical != ElementId.InvalidElementId);

            foreach (var (panelId, targetTypeId) in updates)
            {
                if (fillingById.TryGetValue(panelId, out var filling) && filling.IsValidObject)
                    SetCellFilling(b.Doc, f, filling, targetTypeId);
            }
            foreach (var left in unmatched)
                AddCurtainWarning(b, "CURTAIN_CELL_NOT_FOUND", syncKey, $"No cell column {left.Column}, row {left.Row} for the panel in 'curtain.panels'.");
        }

        // ------------------------------------------------------------------
        // Removed interior grid segments / merged cells, per-segment mullions, per-node joins
        // ------------------------------------------------------------------

        private static void SyncRemovedGridSegments(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            b.Doc.Regenerate();
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var invalid = new List<string>();
            var wantedList = CurtainFidelityHelper.ResolveRemovedGridSegments(spec, colCount, rowCount, invalid);
            foreach (var bad in invalid)
                AddCurtainWarning(b, "CURTAIN_GRID_SEGMENT_NOT_FOUND", syncKey, $"Invalid removed grid segment '{bad}' on curtain wall '{syncKey}'.");

            var wantedSet = new HashSet<(bool Horizontal, int LineIndex, int SegmentIndex)>(wantedList);

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            bool changed = false;
            foreach (bool horizontal in new[] { false, true })
            {
                var lines = horizontal ? uLines : vLines;
                var crossBounds = horizontal ? vBounds : uBounds;
                int segCount = crossBounds.Count - 1;

                for (int lineIdx = 0; lineIdx < lines.Count; lineIdx++)
                {
                    var line = lines[lineIdx].Line;
                    double lineAt = lines[lineIdx].At;

                    // 1. Restore any previously skipped segment that is no longer in wantedSet.
                    try
                    {
                        var toRestore = new List<Curve>();
                        foreach (Curve seg in line.SkippedSegmentCurves)
                        {
                            bool stillWanted = false;
                            for (int s = 0; s < segCount; s++)
                            {
                                double segMid = (crossBounds[s] + crossBounds[s + 1]) / 2.0;
                                if (InSegment(f, horizontal, seg, segMid) && wantedSet.Contains((horizontal, lineIdx, s)))
                                {
                                    stillWanted = true;
                                    break;
                                }
                            }
                            if (!stillWanted)
                                toRestore.Add(seg);
                        }
                        foreach (var seg in toRestore)
                        {
                            try
                            {
                                line.AddSegment(seg);
                                changed = true;
                            }
                            catch (Exception ex)
                            {
                                AddCurtainWarning(b, "CURTAIN_GRID_SEGMENT_RESTORE_FAILED", syncKey,
                                    $"Could not restore {(horizontal ? "horizontal" : "vertical")} grid segment on line {lineIdx}: {ex.Message}");
                            }
                        }
                    }
                    catch { }

                    // 2. Remove wanted interior segments from ExistingSegmentCurves.
                    var targetSegIndices = wantedSet
                        .Where(x => x.Horizontal == horizontal && x.LineIndex == lineIdx)
                        .Select(x => x.SegmentIndex)
                        .OrderBy(x => x)
                        .ToList();
                    if (targetSegIndices.Count == 0)
                        continue;

                    foreach (int segIdx in targetSegIndices)
                    {
                        double segMid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;
                        Curve matchCurve = null;
                        foreach (Curve seg in line.ExistingSegmentCurves)
                        {
                            if (InSegment(f, horizontal, seg, segMid))
                            {
                                matchCurve = seg;
                                break;
                            }
                        }
                        if (matchCurve == null)
                            continue;

                        try
                        {
                            // Remove any locked mullion sitting on this segment first so RemoveSegment never fails.
                            var m = FindMullionAt(f, horizontal, lineAt, segMid);
                            if (m != null)
                            {
                                if (m.Lock) m.Lock = false;
                                b.Doc.Delete(m.Id);
                            }
                            line.RemoveSegment(matchCurve);
                            changed = true;
                        }
                        catch (Exception ex)
                        {
                            AddCurtainWarning(b, "CURTAIN_GRID_SEGMENT_REMOVE_FAILED", syncKey,
                                $"Could not remove {(horizontal ? "horizontal" : "vertical")} grid line {lineIdx} segment {segIdx}: {ex.Message}");
                        }
                    }
                }
            }

            if (changed)
                b.Doc.Regenerate();
        }

        private static Mullion ChangeMullionTypeSafe(Document doc, CurtainFrame f, Mullion m, ElementId targetTypeId, bool horizontal, double at, double mid)
        {
            if (m == null || !m.IsValidObject || m.GetTypeId() == targetTypeId)
                return m;
            if (m.Lock) m.Lock = false;
            ElementId newId = m.ChangeTypeId(targetTypeId);
            if (newId != null && newId != ElementId.InvalidElementId)
            {
                if (doc.GetElement(newId) is Mullion replaced && replaced.IsValidObject)
                    return replaced;
            }
            if (!m.IsValidObject)
                return FindMullionAt(f, horizontal, at, mid);
            return m;
        }

        private static bool ApplyMullionSegmentOrientation(
            BimBuildContext b,
            Mullion m,
            double? desiredRotationDeg,
            bool desiredMirrored,
            string syncKey,
            string segLabel)
        {
            if (m == null || !m.IsValidObject)
                return false;

            bool canFlipWp = false, isWpFlipped = false;
            bool canFlipFacing = false, isFacingFlipped = false;
            bool canFlipHand = false, isHandFlipped = false;
            try { canFlipWp = m.CanFlipWorkPlane; isWpFlipped = m.IsWorkPlaneFlipped; } catch { }
            try { canFlipFacing = m.CanFlipFacing; isFacingFlipped = m.FacingFlipped; } catch { }
            try { canFlipHand = m.CanFlipHand; isHandFlipped = m.HandFlipped; } catch { }

            double typeAngleDeg = 0.0;
            try
            {
                var tp = m.MullionType?.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                if (tp != null && tp.HasValue && tp.StorageType == StorageType.Double)
                    typeAngleDeg = tp.AsDouble() * 180.0 / Math.PI;
            }
            catch { }

            Parameter instAngleParam = null;
            double? currentAngleDeg = null;
            try
            {
                var p = m.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                if (p != null && !p.IsReadOnly && p.StorageType == StorageType.Double)
                {
                    instAngleParam = p;
                    if (p.HasValue)
                        currentAngleDeg = p.AsDouble() * 180.0 / Math.PI;
                }
            }
            catch { }

            var plan = CurtainMullionProfileHelper.PlanMullionOrientation(
                desiredRotationDeg,
                desiredMirrored,
                canFlipWp,
                canFlipFacing,
                canFlipHand,
                isWpFlipped,
                isFacingFlipped,
                isHandFlipped,
                hasWritableAngleParam: instAngleParam != null,
                currentAngleDeg: currentAngleDeg,
                typeAngleDeg: typeAngleDeg);

            bool changed = false;
            try
            {
                if (plan.FlipWorkPlane)
                {
                    if (m.Lock) m.Lock = false;
                    m.IsWorkPlaneFlipped = !m.IsWorkPlaneFlipped;
                    changed = true;
                }
                else if (plan.FlipFacing)
                {
                    if (m.Lock) m.Lock = false;
                    m.flipFacing();
                    changed = true;
                }
                else if (plan.FlipHand)
                {
                    if (m.Lock) m.Lock = false;
                    m.flipHand();
                    changed = true;
                }

                if (plan.SetAngleDeg.HasValue && instAngleParam != null)
                {
                    if (m.Lock) m.Lock = false;
                    instAngleParam.Set(plan.SetAngleDeg.Value * Math.PI / 180.0);
                    changed = true;
                }
            }
            catch (Exception ex)
            {
                AddCurtainWarning(b, "CURTAIN_MULLION_ORIENTATION_UNSUPPORTED", syncKey,
                    $"Could not apply orientation on mullion {segLabel}: {ex.Message}");
            }

            if ((plan.UnsupportedFlip || plan.UnsupportedRotation) && !string.IsNullOrEmpty(plan.Diagnostic))
            {
                AddCurtainWarning(b, "CURTAIN_MULLION_ORIENTATION_UNSUPPORTED", syncKey,
                    $"Mullion {segLabel}: {plan.Diagnostic}");
            }

            return changed;
        }

        private static void SyncMullionTypes(
            BimBuildContext b,
            CurtainFrame f,
            Dictionary<string, object> spec,
            bool hasExplicitMullionTypes,
            string syncKey)
        {
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var invalid = new List<string>();
            var overrides = CurtainFidelityHelper.ResolveMullionSegmentOverrides(spec, colCount, rowCount, invalid);
            foreach (var bad in invalid)
                AddCurtainWarning(b, "CURTAIN_MULLION_OVERRIDE_INVALID", syncKey, $"Invalid 'curtain.mullion_types' entry '{bad}'.");

            if (overrides.Count == 0 && !hasExplicitMullionTypes)
                return;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            MullionType ResolveOrEnsureMullionType(string typeName)
            {
                var mt = FindMullionType(b, typeName);
                if (mt != null)
                    return mt;
                var stubDef = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["kind"] = "mullion",
                    ["name"] = typeName
                };
                EnsureMullionType(b, stubDef, typeName, out _);
                return FindMullionType(b, typeName);
            }

            bool changed = false;
            foreach (var kv in overrides)
            {
                bool horizontal = kv.Key.Horizontal;
                int lineIdx = kv.Key.LineIndex;
                int segIdx = kv.Key.SegmentIndex;
                var ov = kv.Value;
                string wantedTypeName = ov.TypeName;
                string segLabel = $"{(horizontal ? "u" : "v")}[{lineIdx}][{segIdx}]";

                var targetMt = ResolveOrEnsureMullionType(wantedTypeName);
                if (targetMt == null)
                {
                    AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_MISSING", syncKey,
                        $"Mullion type '{wantedTypeName}' in 'curtain.mullion_types' could not be found or created.");
                    continue;
                }

                var axisBounds = horizontal ? uBounds : vBounds;
                var crossBounds = horizontal ? vBounds : uBounds;
                double at = axisBounds[lineIdx];
                double mid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;

                var m = FindMullionAt(f, horizontal, at, mid);
                if (m != null)
                {
                    if (m.GetTypeId() != targetMt.Id)
                    {
                        try
                        {
                            m = ChangeMullionTypeSafe(b.Doc, f, m, targetMt.Id, horizontal, at, mid);
                            changed = true;
                        }
                        catch (Exception ex)
                        {
                            AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_CHANGE_FAILED", syncKey,
                                $"Failed changing mullion at {segLabel} to '{wantedTypeName}': {ex.Message}");
                        }
                    }
                    if (m != null && ApplyMullionSegmentOrientation(b, m, ov.RotationDeg, ov.Mirrored, syncKey, segLabel))
                        changed = true;
                }
                else if (lineIdx > 0 && lineIdx < axisBounds.Count - 1)
                {
                    // Interior line where the wall type had no default mullion: add it with the requested type.
                    var gridLine = (horizontal ? uLines : vLines)[lineIdx - 1].Line;
                    foreach (Curve seg in gridLine.ExistingSegmentCurves)
                    {
                        if (InSegment(f, horizontal, seg, mid))
                        {
                            try
                            {
                                gridLine.AddMullions(seg, targetMt, true);
                                changed = true;
                                var added = FindMullionAt(f, horizontal, at, mid);
                                if (added != null)
                                    ApplyMullionSegmentOrientation(b, added, ov.RotationDeg, ov.Mirrored, syncKey, segLabel);
                            }
                            catch (Exception ex)
                            {
                                AddCurtainWarning(b, "CURTAIN_MULLION_TYPE_CHANGE_FAILED", syncKey,
                                    $"Failed adding mullion '{wantedTypeName}' at {segLabel}: {ex.Message}");
                            }
                            break;
                        }
                    }
                }
            }

            // When mullion_types is explicitly provided, revert non-overridden mullions whose type drifted back to the wall type default.
            if (hasExplicitMullionTypes)
            {
                var defaultIdBySlot = new Dictionary<string, ElementId>(StringComparer.Ordinal)
                {
                    ["left"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER1_VERT)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["right"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER2_VERT)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["vertical"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_VERT)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["bottom"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["top"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId,
                    ["horizontal"] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId
                };

                foreach (bool horizontal in new[] { false, true })
                {
                    var axisBounds = horizontal ? uBounds : vBounds;
                    var crossBounds = horizontal ? vBounds : uBounds;
                    for (int lineIdx = 0; lineIdx < axisBounds.Count; lineIdx++)
                    {
                        string slot = CurtainFidelityHelper.SlotNameForLine(horizontal, lineIdx, colCount, rowCount);
                        var defId = defaultIdBySlot[slot];
                        if (defId == ElementId.InvalidElementId)
                            continue;
                        double at = axisBounds[lineIdx];
                        for (int segIdx = 0; segIdx < crossBounds.Count - 1; segIdx++)
                        {
                            if (overrides.ContainsKey((horizontal, lineIdx, segIdx)))
                                continue;
                            double mid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;
                            var m = FindMullionAt(f, horizontal, at, mid);
                            if (m != null)
                            {
                                string segLabel = $"{(horizontal ? "u" : "v")}[{lineIdx}][{segIdx}]";
                                if (m.GetTypeId() != defId)
                                {
                                    try
                                    {
                                        m = ChangeMullionTypeSafe(b.Doc, f, m, defId, horizontal, at, mid);
                                        changed = true;
                                    }
                                    catch { }
                                }
                                if (m != null && ApplyMullionSegmentOrientation(b, m, desiredRotationDeg: null, desiredMirrored: false, syncKey, segLabel))
                                    changed = true;
                            }
                        }
                    }
                }
            }

            if (changed)
                b.Doc.Regenerate();
        }

        private static void SyncMullionJoins(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var invalid = new List<string>();
            var joins = CurtainFidelityHelper.ResolveMullionJoinOverrides(spec, colCount, rowCount, invalid);
            foreach (var bad in invalid)
                AddCurtainWarning(b, "CURTAIN_MULLION_JOIN_INVALID", syncKey, $"Invalid 'curtain.mullion_joins' entry '{bad}'.");

            if (joins.Count == 0)
                return;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            bool changed = false;
            foreach (var kv in joins.OrderBy(x => x.Key.UIndex).ThenBy(x => x.Key.VIndex))
            {
                int uIdx = kv.Key.UIndex;
                int vIdx = kv.Key.VIndex;
                bool verticalContinuous = kv.Value == "vertical";

                double nodeAlong = vBounds[vIdx];
                double nodeZ = uBounds[uIdx];

                var vertMullions = new List<Mullion>();
                if (uIdx > 0)
                {
                    var m = FindMullionAt(f, false, nodeAlong, (uBounds[uIdx - 1] + uBounds[uIdx]) / 2.0);
                    if (m != null) vertMullions.Add(m);
                }
                if (uIdx < rowCount)
                {
                    var m = FindMullionAt(f, false, nodeAlong, (uBounds[uIdx] + uBounds[uIdx + 1]) / 2.0);
                    if (m != null) vertMullions.Add(m);
                }

                var horizMullions = new List<Mullion>();
                if (vIdx > 0)
                {
                    var m = FindMullionAt(f, true, nodeZ, (vBounds[vIdx - 1] + vBounds[vIdx]) / 2.0);
                    if (m != null) horizMullions.Add(m);
                }
                if (vIdx < colCount)
                {
                    var m = FindMullionAt(f, true, nodeZ, (vBounds[vIdx] + vBounds[vIdx + 1]) / 2.0);
                    if (m != null) horizMullions.Add(m);
                }

                var toBreak = verticalContinuous ? horizMullions : vertMullions;
                var toJoin = verticalContinuous ? vertMullions : horizMullions;

                foreach (var m in toBreak)
                {
                    try
                    {
                        if (m.Lock) m.Lock = false;
                        m.BreakMullion();
                        changed = true;
                    }
                    catch { }
                }
                foreach (var m in toJoin)
                {
                    try
                    {
                        if (m.Lock) m.Lock = false;
                        m.JoinMullion();
                        changed = true;
                    }
                    catch { }
                }
            }

            if (changed)
                b.Doc.Regenerate();
        }

        // ------------------------------------------------------------------
        // Mullions taken out of one side of a cell (a door without a sill bar, for example)
        // ------------------------------------------------------------------

        private static void SyncRemovedMullions(BimBuildContext b, CurtainFrame f, Dictionary<string, object> spec, string syncKey)
        {
            b.Doc.Regenerate();
            var cells = ReadCells(f);
            var edges = new List<(bool Horizontal, double At, double Mid, string Name)>();
            if (spec.TryGetValue("remove_mullions", out var raw) && raw is IList<object> list)
            {
                foreach (var item in list.OfType<Dictionary<string, object>>())
                {
                    if (!TryReadCell(item, out int c, out int r))
                        continue;
                    string side = (JsonCodec.GetString(item, "side", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    var cell = cells.FirstOrDefault(x => x.Column == c && x.Row == r);
                    if (cell == null || !new[] { "bottom", "top", "left", "right" }.Contains(side))
                    {
                        AddCurtainWarning(b, "CURTAIN_CELL_NOT_FOUND", syncKey, $"No cell column {c}, row {r}, side '{side}' for 'curtain.remove_mullions'.");
                        continue;
                    }
                    bool horizontal = side == "bottom" || side == "top";
                    edges.Add((
                        horizontal,
                        side == "bottom" ? cell.Bottom : side == "top" ? cell.Top : side == "left" ? cell.Left : cell.Right,
                        horizontal ? (cell.Left + cell.Right) / 2.0 : (cell.Bottom + cell.Top) / 2.0,
                        $"{c}/{r} {side}"));
                }
            }

            // Interior mullions missing from a line although the type puts them there: an earlier exception that is gone now.
            var typeOf = new Dictionary<bool, ElementId>
            {
                [true] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ)?.AsElementId() ?? ElementId.InvalidElementId,
                [false] = f.Wall.WallType.get_Parameter(BuiltInParameter.AUTO_MULLION_INTERIOR_VERT)?.AsElementId() ?? ElementId.InvalidElementId
            };
            foreach (bool horizontal in new[] { true, false })
            {
                if (!(b.Doc.GetElement(typeOf[horizontal]) is MullionType mt))
                    continue;
                foreach (var (line, at) in GridLines(f, horizontal))
                {
                    foreach (Curve seg in line.ExistingSegmentCurves)
                    {
                        double mid = AlongEdge(f, horizontal, seg.Evaluate(0.5, true));
                        if (edges.Any(e => e.Horizontal == horizontal && Math.Abs(e.At - at) < 1e-3 && InSegment(f, horizontal, seg, e.Mid)))
                            continue;
                        if (FindMullionAt(f, horizontal, at, mid) == null)
                        {
                            try { line.AddMullions(seg, mt, true); }
                            catch (Autodesk.Revit.Exceptions.ApplicationException ex)
                            {
                                AddCurtainWarning(b, "CURTAIN_MULLION_NOT_RESTORED", syncKey, $"A mullion was not put back on a grid line: {ex.Message}");
                            }
                        }
                    }
                }
            }

            foreach (var e in edges)
            {
                var m = FindMullionAt(f, e.Horizontal, e.At, e.Mid);
                if (m == null)
                    continue;
                if (m.Lock) m.Lock = false;
                b.Doc.Delete(m.Id);
            }
            b.Doc.Regenerate();
            WarnAboutMissingBorders(b, f, cells, edges, syncKey);
        }

        /// <summary>
        /// Revit puts border mullions on a wall only when the wall is made: the API has no call to add one later.
        /// </summary>
        private static void WarnAboutMissingBorders(
            BimBuildContext b, CurtainFrame f, List<CurtainCell> cells, List<(bool Horizontal, double At, double Mid, string Name)> removed, string syncKey)
        {
            var missing = new List<string>();
            int lastColumn = cells.Max(c => c.Column), lastRow = cells.Max(c => c.Row);
            foreach (var side in new[]
            {
                (Name: "left", Horizontal: false, Type: BuiltInParameter.AUTO_MULLION_BORDER1_VERT),
                (Name: "right", Horizontal: false, Type: BuiltInParameter.AUTO_MULLION_BORDER2_VERT),
                (Name: "bottom", Horizontal: true, Type: BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ),
                (Name: "top", Horizontal: true, Type: BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ)
            })
            {
                if (!(b.Doc.GetElement(f.Wall.WallType.get_Parameter(side.Type)?.AsElementId() ?? ElementId.InvalidElementId) is MullionType))
                    continue;
                foreach (var c in cells)
                {
                    if (side.Name == "left" ? c.Column != 0 : side.Name == "right" ? c.Column != lastColumn : side.Name == "bottom" ? c.Row != 0 : c.Row != lastRow)
                        continue;
                    double at = side.Name == "left" || side.Name == "bottom" ? 0.0 : side.Horizontal ? f.Height : f.Length;
                    double mid = side.Horizontal ? (c.Left + c.Right) / 2.0 : (c.Bottom + c.Top) / 2.0;
                    if (removed.Any(e => e.Horizontal == side.Horizontal && Math.Abs(e.At - at) < 1e-3 && Math.Abs(e.Mid - mid) < 1e-3))
                        continue;
                    if (FindMullionAt(f, side.Horizontal, at, mid) == null)
                        missing.Add($"{c.Column}/{c.Row} {side.Name}");
                }
            }
            if (missing.Count > 0)
                AddCurtainWarning(b, "CURTAIN_BORDER_MULLION_NOT_RESTORED", syncKey,
                    $"Border mullions are missing at cells (column/row side): {string.Join(", ", missing)}. The Revit API cannot add them to an existing wall; add them in Revit, or delete the wall and apply again.");
        }

        private static double AlongEdge(CurtainFrame f, bool horizontal, XYZ p) => horizontal ? f.Along(p) : p.Z - f.BaseZ;

        private static bool InSegment(CurtainFrame f, bool horizontal, Curve seg, double at)
        {
            double a = AlongEdge(f, horizontal, seg.GetEndPoint(0)), z = AlongEdge(f, horizontal, seg.GetEndPoint(1));
            return at > Math.Min(a, z) - 1e-4 && at < Math.Max(a, z) + 1e-4;
        }

        /// <summary>The mullion on the line <paramref name="at"/> that covers the point <paramref name="mid"/> along it.</summary>
        private static Mullion FindMullionAt(CurtainFrame f, bool horizontal, double at, double mid)
        {
            foreach (var id in f.Wall.CurtainGrid.GetMullionIds())
            {
                if (!(f.Wall.Document.GetElement(id) is Mullion m) || m.LocationCurve == null)
                    continue;
                var a = m.LocationCurve.GetEndPoint(0);
                var z = m.LocationCurve.GetEndPoint(1);
                bool isHorizontal = Math.Abs(a.Z - z.Z) < 1e-4;
                if (isHorizontal != horizontal)
                    continue;
                var c = m.LocationCurve.Evaluate(0.5, true);
                double line = horizontal ? c.Z - f.BaseZ : f.Along(c);
                // A border mullion lies inside the wall, so its axis is off the edge by up to its width.
                if (Math.Abs(line - at) > MullionReach(m, at, horizontal ? f.Height : f.Length))
                    continue;
                if (InSegment(f, horizontal, m.LocationCurve, mid))
                    return m;
            }
            return null;
        }

        private static double MullionReach(Mullion m, double at, double total)
        {
            bool border = at < 1e-4 || at > total - 1e-4;
            if (!border)
                return 1e-3;
            double w1 = m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1)?.AsDouble() ?? 0.1;
            double w2 = m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2)?.AsDouble() ?? 0.1;
            return w1 + w2 + 1e-3;
        }

        // ------------------------------------------------------------------
        // A door or window that fills a cell
        // ------------------------------------------------------------------

        private static BimApplyItemResult UpsertCurtainInsert(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            FamilySymbol symbol,
            Element host,
            XYZ facing,
            XYZ hand,
            string syncKey)
        {
            var f = host is Wall wall ? ReadCurtainFrame(wall) : null;
            if (f == null)
                throw CurtainEx("CURTAIN_HOST_REQUIRED", $"'{syncKey}' has a 'cell', so host_sync_key must name a curtain wall.", syncKey);
            if (!TryReadCell(JsonCodec.GetObject(el, "cell"), out int column, out int row))
                throw CurtainEx("CURTAIN_CELL_NOT_FOUND", $"'{syncKey}': cell needs whole numbers column and row, from 0.", syncKey);
            // Curtain wall doors report the plain level-based placement; ones built for ordinary walls report a host.
            if (symbol.Family?.FamilyPlacementType == FamilyPlacementType.OneLevelBasedHosted)
            {
                throw CurtainEx(
                    "CURTAIN_FAMILY_REQUIRED",
                    $"'{syncKey}': family '{symbol.FamilyName}' cannot fill a curtain wall cell. It is made for ordinary walls.",
                    syncKey,
                    hint: "Give its family_definition \"hosting\": \"curtain_panel\" (and its own key if the same door is also used in ordinary walls).");
            }

            var cell = RequireCell(f, column, row, syncKey);
            var tracked = existing?.Element;
            // Two doors that trade cells: the first one has already taken this element over.
            if (tracked != null && (!tracked.IsValidObject ||
                (ElementTracker.TryRead(tracked) is TrackRecord now && now.SyncKey != syncKey)))
                tracked = null;
            bool sameElement = tracked != null && tracked.Id == cell.Filling.Id;
            if (tracked != null && !sameElement)
            {
                var oldHost = (tracked as FamilyInstance)?.Host as Wall;
                if (RemoveCurtainInsertOrDelete(b.Doc, tracked) && oldHost != null && oldHost.IsValidObject)
                    b.CurtainWallsNeedingPartParamRefresh.Add(oldHost.Id.Value);
            }

            var placed = SetCellFilling(b.Doc, f, cell.Filling, symbol.Id) as FamilyInstance;
            b.Doc.Regenerate();
            if (placed == null || placed.GetTypeId() != symbol.Id)
                throw CurtainEx("CURTAIN_CELL_NOT_FILLED", $"'{syncKey}': Revit did not put '{symbol.FamilyName}: {symbol.Name}' into cell {column}/{row}.", syncKey);

            ApplyFacingAndHand(placed, facing, hand);
            if ((facing != null && !placed.CanFlipFacing && placed.FacingOrientation.DotProduct(facing) < 0) ||
                (hand != null && !placed.CanFlipHand && placed.HandOrientation.DotProduct(hand) < 0))
            {
                AddCurtainWarning(b, "CURTAIN_INSERT_NOT_FLIPPED", syncKey, $"Family '{symbol.FamilyName}' has no flip controls, so the hinge side or swing direction from the IR was not applied.");
            }
            WarnIfInsertDoesNotFillCell(b, placed, symbol, syncKey);

            string action = sameElement ? "updated_in_place" : tracked != null ? "recreated" : "created";
            return new BimApplyItemResult { Element = placed, Action = action };
        }

        /// <summary>The family is built for one clear size; any other cell would leave gaps or overlaps at the mullions.</summary>
        private static void WarnIfInsertDoesNotFillCell(BimBuildContext b, FamilyInstance inst, FamilySymbol symbol, string syncKey)
        {
            foreach (var (bip, name) in new[]
            {
                (BuiltInParameter.CURTAIN_WALL_PANELS_WIDTH, "Width"),
                (BuiltInParameter.CURTAIN_WALL_PANELS_HEIGHT, "Height")
            })
            {
                double? clear = inst.get_Parameter(bip)?.AsDouble();
                double? own = symbol.GetParameters(name).FirstOrDefault(p => p.StorageType == StorageType.Double)?.AsDouble();
                if (clear > 1e-6 && own > 1e-6 && Math.Abs(clear.Value - own.Value) * 304.8 > CurtainGridTolMm)
                {
                    AddCurtainWarning(b, "CURTAIN_INSERT_SIZE_MISMATCH", syncKey,
                        $"'{symbol.FamilyName}: {symbol.Name}' has {name} {own.Value * 304.8:F1} mm, but the clear cell is {clear.Value * 304.8:F1} mm.");
                }
            }
        }

        /// <summary>
        /// Takes a curtain wall door or window out of the model. Its cell gets the wall type's panel back:
        /// deleting the element outright would leave a hole in the wall.
        /// Returns true when the cell was refilled and the element (same id, now a plain panel) must be untracked.
        /// </summary>
        internal static bool RemoveCurtainInsertOrDelete(Document doc, Element e)
        {
            if (e is FamilyInstance fi && fi.IsValidObject && IsCurtainInsert(fi) && fi.Host is Wall w && w.CurtainGrid != null &&
                w.CurtainGrid.GetPanelIds().Contains(fi.Id))
            {
                var typical = w.WallType.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId() ?? ElementId.InvalidElementId;
                if (typical == ElementId.InvalidElementId)
                {
                    typical = FindSystemPanelType(doc)?.Id ?? ElementId.InvalidElementId;
                }
                var f = ReadCurtainFrame(w);
                if (typical != ElementId.InvalidElementId && f != null)
                {
                    var panel = SetCellFilling(doc, f, fi, typical);
                    ElementTracker.Clear(panel);
                    return true;
                }
            }
            if (e != null && e.IsValidObject)
                doc.Delete(e.Id);
            return false;
        }

        // ------------------------------------------------------------------
        // Pull
        // ------------------------------------------------------------------

        /// <summary>
        /// Grid, per-segment mullion overrides, removed mullions, removed interior grid segments,
        /// per-cell panel overrides (including Empty panels), per-node mullion joins, and uniform
        /// mullion/panel parameters of a pulled curtain wall; null for non-curtain walls.
        /// </summary>
        internal static Dictionary<string, object> ReadCurtainForPull(
            Wall wall,
            CoordContext ctx,
            IList<string> extraParams = null,
            string wallSyncKey = null)
        {
            var f = ReadCurtainFrame(wall);
            if (f == null || f.Height <= 0)
                return null;

            var vLines = GridLines(f, false);
            var uLines = GridLines(f, true);
            int colCount = vLines.Count + 1;
            int rowCount = uLines.Count + 1;

            var vBounds = new List<double> { 0.0 };
            vBounds.AddRange(vLines.Select(x => x.At));
            vBounds.Add(f.Length);

            var uBounds = new List<double> { 0.0 };
            uBounds.AddRange(uLines.Select(x => x.At));
            uBounds.Add(f.Height);

            var colSizes = vBounds.Zip(vBounds.Skip(1), (p, q) => Math.Round(ctx.FromFeet(q - p), 4)).ToList();
            var rowSizes = uBounds.Zip(uBounds.Skip(1), (p, q) => Math.Round(ctx.FromFeet(q - p), 4)).ToList();

            var wallTypeSnap = ReadCurtainWallTypeSnapshot(wall.Document, wall.WallType);
            var defaultMullionBySlot = new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["left"] = wallTypeSnap.VerticalBorder1Mullion,
                ["right"] = wallTypeSnap.VerticalBorder2Mullion,
                ["bottom"] = wallTypeSnap.HorizontalBorder1Mullion,
                ["top"] = wallTypeSnap.HorizontalBorder2Mullion,
                ["vertical"] = wallTypeSnap.VerticalInteriorMullion,
                ["horizontal"] = wallTypeSnap.HorizontalInteriorMullion
            };

            // 1. Removed interior grid segments from CurtainGridLine.SkippedSegmentCurves
            var skippedSegments = ReadSkippedGridSegments(f, vLines, uLines, vBounds, uBounds);

            // 2. Present mullions by segment (including border lines and non-default orientation)
            var presentMullions = new List<(bool Horizontal, int LineIndex, int SegmentIndex, string MullionTypeName, double? RotationDeg, bool Mirrored)>();
            var mullionLookup = new Dictionary<(bool Horizontal, int LineIndex, int SegmentIndex), Mullion>();
            foreach (bool horizontal in new[] { false, true })
            {
                var axisBounds = horizontal ? uBounds : vBounds;
                var crossBounds = horizontal ? vBounds : uBounds;
                for (int lineIdx = 0; lineIdx < axisBounds.Count; lineIdx++)
                {
                    double at = axisBounds[lineIdx];
                    for (int segIdx = 0; segIdx < crossBounds.Count - 1; segIdx++)
                    {
                        double mid = (crossBounds[segIdx] + crossBounds[segIdx + 1]) / 2.0;
                        var m = FindMullionAt(f, horizontal, at, mid);
                        if (m != null && m.MullionType != null && !string.IsNullOrWhiteSpace(m.MullionType.Name))
                        {
                            bool mirrored = false;
                            try { mirrored = m.IsWorkPlaneFlipped || m.FacingFlipped || m.HandFlipped; } catch { }
                            double? instRotDeg = null;
                            try
                            {
                                var mp = m.get_Parameter(BuiltInParameter.MULLION_ANGLE);
                                if (mp != null && !mp.IsReadOnly && mp.HasValue && mp.StorageType == StorageType.Double)
                                {
                                    double typeAng = (m.MullionType.get_Parameter(BuiltInParameter.MULLION_ANGLE)?.AsDouble() ?? 0.0) * 180.0 / Math.PI;
                                    double deg = mp.AsDouble() * 180.0 / Math.PI;
                                    if (Math.Abs(deg - typeAng) > 0.05)
                                        instRotDeg = deg;
                                }
                            }
                            catch { }
                            presentMullions.Add((horizontal, lineIdx, segIdx, m.MullionType.Name, instRotDeg, mirrored));
                            mullionLookup[(horizontal, lineIdx, segIdx)] = m;
                        }
                    }
                }
            }

            // 3. Per-cell panels (anchor cell for merged panels, excluding curtain doors/windows)
            var panelEntriesForPull = new List<(int Column, int Row, string PanelTypeName, string PanelFullName)>();
            var seenPanelIds = new HashSet<long>();
            foreach (var cell in ReadCells(f).OrderBy(c => c.Column).ThenBy(c => c.Row))
            {
                if (cell.Filling == null || IsCurtainInsert(cell.Filling))
                    continue;
                var resolved = ResolveCurtainPanelElement(wall.Document, cell.Filling);
                if (resolved == null || IsCurtainInsert(resolved) || IsOwnTrackedCurtainPart(resolved, wallSyncKey))
                    continue;
                if (!seenPanelIds.Add(resolved.Id.Value))
                    continue;
                string typeName = GetCurtainPanelTypeName(resolved);
                string fullName = typeName;
                if (resolved is FamilyInstance pfi && pfi.Symbol != null && !string.IsNullOrWhiteSpace(pfi.Symbol.FamilyName))
                    fullName = pfi.Symbol.FamilyName + ": " + pfi.Symbol.Name;
                panelEntriesForPull.Add((cell.Column, cell.Row, typeName, fullName));
            }

            // 4. Per-node mullion joins inferred from mullion curve endpoints at grid intersections
            var nodeJoins = new List<(int UIndex, int VIndex, string Continuous)>();
            for (int uIdx = 0; uIdx <= rowCount; uIdx++)
            {
                for (int vIdx = 0; vIdx <= colCount; vIdx++)
                {
                    var vSpans = new List<(double Z0, double Z1, double WidthFt)>();
                    var hSpans = new List<(double U0, double U1, double WidthFt)>();

                    void AddVert(int rSeg)
                    {
                        if (rSeg < 0 || rSeg >= rowCount) return;
                        if (mullionLookup.TryGetValue((false, vIdx, rSeg), out var m) && m.LocationCurve != null)
                        {
                            double z0 = m.LocationCurve.GetEndPoint(0).Z - f.BaseZ;
                            double z1 = m.LocationCurve.GetEndPoint(1).Z - f.BaseZ;
                            double w = (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1)?.AsDouble() ?? 0.08)
                                     + (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2)?.AsDouble() ?? 0.08);
                            vSpans.Add((z0, z1, w));
                        }
                    }
                    void AddHoriz(int cSeg)
                    {
                        if (cSeg < 0 || cSeg >= colCount) return;
                        if (mullionLookup.TryGetValue((true, uIdx, cSeg), out var m) && m.LocationCurve != null)
                        {
                            double u0 = f.Along(m.LocationCurve.GetEndPoint(0));
                            double u1 = f.Along(m.LocationCurve.GetEndPoint(1));
                            double w = (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH1)?.AsDouble() ?? 0.08)
                                     + (m.MullionType?.get_Parameter(BuiltInParameter.RECT_MULLION_WIDTH2)?.AsDouble() ?? 0.08);
                            hSpans.Add((u0, u1, w));
                        }
                    }

                    AddVert(uIdx - 1);
                    AddVert(uIdx);
                    AddHoriz(vIdx - 1);
                    AddHoriz(vIdx);

                    string detected = CurtainFidelityHelper.DetectNodeContinuousDirection(vBounds[vIdx], uBounds[uIdx], vSpans, hSpans);
                    if (detected != null)
                        nodeJoins.Add((uIdx, vIdx, detected));
                }
            }

            // 5. Uniform part parameters
            var mullionParamSets = GetCurtainWallMullionElements(wall)
                .Select(m => SyncEngine.ReadPulledElementParameters(m, extraParams))
                .ToList();
            var uniformMullions = IntersectUniformParameters(mullionParamSets);

            var panelParamEntries = GetCurtainWallPanelsExcludingOwn(wall, wallSyncKey, claimedCells: null)
                .Select(p => (GetCurtainPanelTypeName(p), SyncEngine.ReadPulledElementParameters(p, extraParams)))
                .ToList();
            var (uniformPanels, byTypePanels) = SplitUniformCurtainPanelParameters(panelParamEntries);

            return CurtainFidelityHelper.BuildCanonicalPulledCurtainSpec(
                colSizes,
                rowSizes,
                wallTypeSnap.DefaultPanelName,
                wallTypeSnap.DefaultPanelFullName,
                wallTypeSnap.ContinuousJoinCondition,
                defaultMullionBySlot,
                skippedSegments,
                presentMullions,
                panelEntriesForPull,
                nodeJoins,
                uniformMullions,
                uniformPanels,
                byTypePanels);
        }

        private static PulledCurtainMaterialSpec ReadPulledMaterialSpec(Document doc, ElementType type)
        {
            if (doc == null || type == null || !type.IsValidObject)
                return null;
            try
            {
                var matId = type.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.AsElementId();
                if (matId == null || matId == ElementId.InvalidElementId)
                    return null;
                if (!(doc.GetElement(matId) is Material mat) || string.IsNullOrWhiteSpace(mat.Name))
                    return null;
                var spec = new PulledCurtainMaterialSpec
                {
                    Name = mat.Name.Trim(),
                    Transparency = mat.Transparency
                };
                if (mat.Color != null && mat.Color.IsValid)
                    spec.ColorRgb = new[] { (int)mat.Color.Red, (int)mat.Color.Green, (int)mat.Color.Blue };
                return spec;
            }
            catch
            {
                return null;
            }
        }

        /// <summary>
        /// Registers referenced curtain wall type, mullion types, panel types, and materials into pull output lists.
        /// </summary>
        internal static void RegisterPulledCurtainSystemTypesAndMaterials(
            Document doc,
            Wall wall,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys,
            List<object> outMaterials,
            HashSet<string> seenMaterialKeys,
            Dictionary<long, MullionProfileSpec> mullionProfileCache = null)
        {
            if (doc == null || wall?.WallType == null || wall.WallType.Kind != WallKind.Curtain)
                return;

            var mullionTypes = new List<MullionType>();
            var seenMullionTypeIds = new HashSet<long>();
            void CollectMullionType(MullionType mt)
            {
                if (mt != null && mt.IsValidObject && seenMullionTypeIds.Add(mt.Id.Value))
                    mullionTypes.Add(mt);
            }

            foreach (var bip in new[]
            {
                BuiltInParameter.AUTO_MULLION_INTERIOR_VERT,
                BuiltInParameter.AUTO_MULLION_BORDER1_VERT,
                BuiltInParameter.AUTO_MULLION_BORDER2_VERT,
                BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ,
                BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ,
                BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ
            })
            {
                try
                {
                    var id = wall.WallType.get_Parameter(bip)?.AsElementId();
                    if (id != null && id != ElementId.InvalidElementId)
                        CollectMullionType(doc.GetElement(id) as MullionType);
                }
                catch { }
            }

            if (wall.CurtainGrid != null)
            {
                foreach (var mid in wall.CurtainGrid.GetMullionIds())
                {
                    if (doc.GetElement(mid) is Mullion m)
                        CollectMullionType(m.MullionType);
                }
            }

            foreach (var mt in mullionTypes.OrderBy(t => t.Name, StringComparer.OrdinalIgnoreCase))
            {
                var snap = ReadMullionTypeSnapshot(doc, mt, includeProfileGeometry: true, profileCache: mullionProfileCache);
                CurtainFidelityHelper.TryRegisterPulledMullionSystemType(snap, outSystemTypes, seenSystemTypeKeys);
                var matSpec = ReadPulledMaterialSpec(doc, mt);
                CurtainFidelityHelper.TryRegisterPulledMaterial(matSpec, outMaterials, seenMaterialKeys);
            }

            var panelTypes = new List<ElementType>();
            var seenPanelTypeIds = new HashSet<long>();
            void CollectPanelType(ElementType pt)
            {
                if (pt != null && pt.IsValidObject && seenPanelTypeIds.Add(pt.Id.Value))
                    panelTypes.Add(pt);
            }

            try
            {
                var autoPanelId = wall.WallType.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId();
                if (autoPanelId != null && autoPanelId != ElementId.InvalidElementId)
                    CollectPanelType(doc.GetElement(autoPanelId) as ElementType);
            }
            catch { }

            if (wall.CurtainGrid != null)
            {
                foreach (var pid in wall.CurtainGrid.GetPanelIds())
                {
                    var raw = doc.GetElement(pid);
                    var resolved = ResolveCurtainPanelElement(doc, raw);
                    if (resolved == null || IsCurtainInsert(resolved))
                        continue;
                    if (resolved is Wall)
                        continue;
                    var tid = resolved.GetTypeId();
                    if (tid != null && tid != ElementId.InvalidElementId)
                        CollectPanelType(doc.GetElement(tid) as ElementType);
                }
            }

            foreach (var pt in panelTypes.OrderBy(t => t.Name, StringComparer.OrdinalIgnoreCase))
            {
                var snap = ReadCurtainPanelTypeSnapshot(doc, pt);
                CurtainFidelityHelper.TryRegisterPulledPanelSystemType(snap, outSystemTypes, seenSystemTypeKeys);
                var matSpec = ReadPulledMaterialSpec(doc, pt);
                CurtainFidelityHelper.TryRegisterPulledMaterial(matSpec, outMaterials, seenMaterialKeys);
            }

            var wtSnap = ReadCurtainWallTypeSnapshot(doc, wall.WallType);
            CurtainFidelityHelper.TryRegisterPulledCurtainWallSystemType(wtSnap, outSystemTypes, seenSystemTypeKeys);
        }

        /// <summary>Cell of a pulled curtain wall door or window; null when it is not in a curtain wall.</summary>
        internal static Dictionary<string, object> ReadCellForPull(FamilyInstance fi)
        {
            if (!IsCurtainInsert(fi) || !(fi.Host is Wall w))
                return null;
            var f = ReadCurtainFrame(w);
            var cell = f == null ? null : ReadCells(f).OrderBy(c => c.Column).ThenBy(c => c.Row).FirstOrDefault(c => c.Filling?.Id == fi.Id);
            return cell == null
                ? null
                : new Dictionary<string, object>(StringComparer.Ordinal) { ["column"] = cell.Column, ["row"] = cell.Row };
        }
    }
}
