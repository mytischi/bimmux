using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal static partial class BimBuilder
    {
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
    }
}
