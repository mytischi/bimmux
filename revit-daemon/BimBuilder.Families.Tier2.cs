using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Tier-2 parametric Revit family (.rfa) compiler.
    /// </summary>
    internal static partial class BimBuilder
    {
        private const double Tier2AnchorOffsetMm = 5000.0;
        private const double Tier2MmToFt = 1.0 / 304.8;
        private const double Tier2FtToMm = 304.8;

        /// <summary>
        /// Compiles a Tier-2 native parametric .rfa family from `def["parametric"]`:
        /// - Geometric (locale-independent) template datum discovery &amp; trim cleanup
        /// - Deduplicated star-topology ReferencePlanes anchored at -5000 mm (never flips sign or chains)
        /// - Native Extrusions + Void cuts + Z parameter associations + Material &amp; Subcategory binding
        /// - Conditional Yes/No visibility formulas + ARC-66 cut-plane visibility rules
        /// - Flexing 2D SymbolicCurves aligned to lowered ReferencePlanes
        /// - Per-form SubTransaction fallback to FreeFormElement if any single form fails
        /// - Strict multi-type + wall-thickness (120/250/400 mm) Flex Gate before saving to rfa-cache
        /// Returns saved cachePath on PASS, or null (with structured failure reason) to trigger Tier-3 fallback.
        /// </summary>
        private static string CompileTier2FamilyRfa(
            BimBuildContext b,
            Dictionary<string, object> def,
            string famName,
            string category,
            string hosting,
            string cachePath,
            out Dictionary<string, object> report,
            Dictionary<string, string> compiledRfaPathsByKey = null)
        {
            report = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["attempted"] = true,
                ["passed"] = false
            };

            var paramSpec = JsonCodec.GetObject(def, "parametric");
            var formDefs = new List<Dictionary<string, object>>();
            if (paramSpec != null && paramSpec.TryGetValue("forms", out var fObj) && fObj is IList<object> fList)
                formDefs.AddRange(fList.OfType<Dictionary<string, object>>());

            bool hasNested = HasNestedInstances(def);
            bool hasConnectors = HasFamilyConnectors(def);
            if (formDefs.Count == 0 && !hasNested && !hasConnectors)
            {
                report["reason"] = "no_parametric_forms";
                return null;
            }

            string key = JsonCodec.GetString(def, "key", famName) ?? famName;
            // A curtain wall door/window fills a grid cell: no host wall, no opening, and the cell gives its size.
            bool isCurtainPanel = hosting.Equals("curtain_panel", StringComparison.OrdinalIgnoreCase);
            bool isWallOpening = !isCurtainPanel && (
                hosting.Equals("wall_opening", StringComparison.OrdinalIgnoreCase) ||
                category.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase) ||
                category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase));
            bool isFaceHosted =
                hosting.Equals("face", StringComparison.OrdinalIgnoreCase) ||
                hosting.Equals("face_based", StringComparison.OrdinalIgnoreCase);
            // A window's Z counts from its sill, except in a curtain wall cell, where the cell starts at the bottom edge.
            bool isCurtainWindow = isCurtainPanel && category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase);
            bool isWindow = !isCurtainWindow && category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase);
            bool isDoor = category.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase);

            // Doors/Windows & Face-Based families require dedicated .rft templates;
            // level/work-plane categories use clean Generic Model.rft + OwnerFamily.FamilyCategory.
            string rftPath = (isWallOpening || isFaceHosted || isCurtainPanel)
                ? ResolveFamilyTemplatePathForDef(b, def, category, hosting)
                : ResolveFamilyTemplatePath(JsonCodec.GetString(def, "template_path", string.Empty), b.Doc);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
                rftPath = ResolveFamilyTemplatePathForDef(b, def, category, hosting);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
            {
                report["reason"] = "missing_rft_template";
                return null;
            }

            string cacheDir = Path.GetDirectoryName(cachePath);
            if (!string.IsNullOrEmpty(cacheDir))
                Directory.CreateDirectory(cacheDir);

            // Scan SharedParameterElements in host document once to preserve exact studio/AGR GUIDs
            var docSharedNames = new Dictionary<string, Guid>(StringComparer.OrdinalIgnoreCase);
            foreach (SharedParameterElement spe in new FilteredElementCollector(b.Doc).OfClass(typeof(SharedParameterElement)))
            {
                try
                {
                    var guid = spe.GuidValue;
                    var pName = spe.GetDefinition()?.Name;
                    if (guid != Guid.Empty && !string.IsNullOrWhiteSpace(pName) && !docSharedNames.ContainsKey(pName))
                        docSharedNames[pName] = guid;
                }
                catch { }
            }

            double flexTolMm = paramSpec != null ? GetDouble(paramSpec, "flex_tolerance_mm", 5.0) : 5.0;
            if (flexTolMm < 1.0) flexTolMm = 5.0;

            var famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out string tempRftCopy);
            bool didSaveAs = false;
            try
            {
                var famMgr = famDoc.FamilyManager;

                // Discover views, level, dummy host wall, and core planes purely geometrically (zero localized strings)
                var planView = new FilteredElementCollector(famDoc)
                    .OfClass(typeof(View))
                    .Cast<View>()
                    .FirstOrDefault(v => !v.IsTemplate && v.ViewType == ViewType.FloorPlan);
                var refLevel = new FilteredElementCollector(famDoc)
                    .OfClass(typeof(Level))
                    .Cast<Level>()
                    .OrderBy(l => Math.Abs(l.Elevation))
                    .FirstOrDefault();
                if (planView == null || refLevel == null)
                {
                    report["reason"] = "template_missing_plan_or_level";
                    return null;
                }

                var dummyWall = new FilteredElementCollector(famDoc).OfClass(typeof(Wall)).Cast<Wall>().FirstOrDefault();
                var templateFormIds = new HashSet<long>(
                    new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Select(e => e.Id.Value));
                double dummyWallWidthMm = dummyWall != null ? dummyWall.Width * Tier2FtToMm : 200.0;
                double halfWallFt = dummyWall != null ? dummyWall.Width * 0.5 : 100.0 * Tier2MmToFt;

                var allTemplatePlanes = new FilteredElementCollector(famDoc)
                    .OfClass(typeof(ReferencePlane))
                    .Cast<ReferencePlane>()
                    .ToList();

                ReferencePlane FindTemplatePlane(Func<ReferencePlane, bool> pred)
                {
                    foreach (var rp in allTemplatePlanes)
                    {
                        try { if (pred(rp)) return rp; } catch { }
                    }
                    return null;
                }

                var rpCenterLR = FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.X) > 0.99 && Math.Abs(rp.GetPlane().Origin.X) < 1e-4);
                var rpCenterFB = FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Y) > 0.99 && Math.Abs(rp.GetPlane().Origin.Y) < 1e-4);
                // Left/right planes of the curtain templates are driven by the cell, not by a family parameter.
                var rpLeft     = isCurtainPanel ? null : FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.X) > 0.99 && rp.GetPlane().Origin.X < -0.1);
                var rpRight    = isCurtainPanel ? null : FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.X) > 0.99 && rp.GetPlane().Origin.X > 0.1);
                var rpExtWall  = dummyWall != null
                    ? FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Y) > 0.99 && Math.Abs(rp.GetPlane().Origin.Y - halfWallFt) < 5.0 * Tier2MmToFt)
                    : null;
                var rpIntWall  = dummyWall != null
                    ? FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Y) > 0.99 && Math.Abs(rp.GetPlane().Origin.Y + halfWallFt) < 5.0 * Tier2MmToFt)
                    : null;
                var rpSill = isWindow
                    ? FindTemplatePlane(rp => Math.Abs(rp.GetPlane().Normal.Z) > 0.99 && rp.GetPlane().Origin.Z > 100.0 * Tier2MmToFt && rp.GetPlane().Origin.Z < 1500.0 * Tier2MmToFt)
                    : null;

                if (rpCenterLR == null || rpCenterFB == null)
                {
                    report["reason"] = "template_missing_center_planes";
                    return null;
                }

                // Discover built-in Width / Height / Window Default Sill Height parameters (locale-independent!)
                FamilyParameter pBuiltInWidth = isWallOpening
                    ? (famMgr.get_Parameter(BuiltInParameter.DOOR_WIDTH) ?? famMgr.get_Parameter(BuiltInParameter.FAMILY_WIDTH_PARAM))
                    : null;
                FamilyParameter pBuiltInHeight = isWallOpening
                    ? (famMgr.get_Parameter(BuiltInParameter.DOOR_HEIGHT) ?? famMgr.get_Parameter(BuiltInParameter.FAMILY_HEIGHT_PARAM) ?? famMgr.get_Parameter(BuiltInParameter.FURNITURE_HEIGHT))
                    : null;

                FamilyParameter pBuiltInSill = null;
                if (isWindow)
                {
                    // Match the Dimension labeling rpSill (e.g. "Default Sill Height" / "Высота подоконника по умолчанию")
                    if (rpSill != null)
                    {
                        foreach (Dimension dim in new FilteredElementCollector(famDoc).OfClass(typeof(Dimension)).Cast<Dimension>())
                        {
                            try
                            {
                                if (dim.FamilyLabel != null && dim.Value.HasValue &&
                                    Math.Abs(dim.Value.Value - rpSill.GetPlane().Origin.Z) < 5.0 * Tier2MmToFt)
                                {
                                    pBuiltInSill = dim.FamilyLabel;
                                    break;
                                }
                            }
                            catch { }
                        }
                    }
                    if (pBuiltInSill == null)
                    {
                        foreach (FamilyParameter fp in famMgr.Parameters)
                        {
                            string n = fp?.Definition?.Name ?? string.Empty;
                            if (fp.StorageType == StorageType.Double &&
                                (n.IndexOf("Sill", StringComparison.OrdinalIgnoreCase) >= 0 ||
                                 n.IndexOf("подоконник", StringComparison.OrdinalIgnoreCase) >= 0))
                            {
                                pBuiltInSill = fp;
                                break;
                            }
                        }
                    }
                }

                // Parse IR parameter definitions & default numeric variables (mm)
                var paramDefs = new List<Dictionary<string, object>>();
                if (def.TryGetValue("parameters", out var pObj) && pObj is IList<object> pList)
                    paramDefs.AddRange(pList.OfType<Dictionary<string, object>>());

                var defaultVarsMm = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase)
                {
                    ["Wall Thickness"] = dummyWallWidthMm
                };
                var paramIsLength = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase)
                {
                    ["Wall Thickness"] = true
                };
                foreach (var pd in paramDefs)
                {
                    string pn = JsonCodec.GetString(pd, "name")?.Trim();
                    if (string.IsNullOrEmpty(pn)) continue;
                    string spec = (JsonCodec.GetString(pd, "spec", "length") ?? "length").Trim().ToLowerInvariant();
                    paramIsLength[pn] = (spec == "length");
                    if (pd.TryGetValue("default", out var defVal) && TryExtractNumericMm(defVal, out double mm))
                        defaultVarsMm[pn] = mm;
                }

                var typeDefs = new List<Dictionary<string, object>>();
                if (def.TryGetValue("types", out var tObj) && tObj is IList<object> tList)
                    typeDefs.AddRange(tList.OfType<Dictionary<string, object>>());
                if (typeDefs.Count == 0)
                {
                    typeDefs.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = famName,
                        ["name"] = famName,
                        ["values"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    });
                }

                // Choose initial build type: prefer the type whose Width matches defaultVarsMm["Width"] (or first type)
                var firstTypeDef = typeDefs[0];
                if (defaultVarsMm.TryGetValue("Width", out double defW))
                {
                    var matching = typeDefs.FirstOrDefault(td =>
                    {
                        var v = JsonCodec.GetObject(td, "values");
                        return v != null && v.TryGetValue("Width", out var wObj) && TryExtractNumericMm(wObj, out double tw) && Math.Abs(tw - defW) < 1.0;
                    });
                    if (matching != null)
                        firstTypeDef = matching;
                }

                // Compute buildVarsMm = defaultVarsMm overlaid with firstTypeDef["values"]
                var buildVarsMm = new Dictionary<string, double>(defaultVarsMm, StringComparer.OrdinalIgnoreCase);
                var firstTypeVals = JsonCodec.GetObject(firstTypeDef, "values");
                if (firstTypeVals != null)
                {
                    foreach (var kv in firstTypeVals)
                    {
                        if (TryExtractNumericMm(kv.Value, out double mm))
                            buildVarsMm[kv.Key] = mm;
                    }
                }

                // Resolve subcategories for Doors / Windows
                Category subFrame = null, subPanel = null, subGlass = null, subPlanSwing = null;
                if (isDoor || isWindow || isCurtainWindow)
                {
                    var catObj = famDoc.Settings.Categories.get_Item(isDoor ? BuiltInCategory.OST_Doors : BuiltInCategory.OST_Windows);
                    if (catObj != null)
                    {
                        foreach (Category sc in catObj.SubCategories)
                        {
                            long sid = sc.Id.Value;
                            if (sid == (long)BuiltInCategory.OST_DoorsFrameMullionProjection || sid == (long)BuiltInCategory.OST_WindowsFrameMullionProjection)
                                subFrame = sc;
                            else if (sid == (long)BuiltInCategory.OST_DoorsPanelProjection)
                                subPanel = sc;
                            else if (sid == (long)BuiltInCategory.OST_DoorsGlassProjection || sid == (long)BuiltInCategory.OST_WindowsGlassProjection)
                                subGlass = sc;
                            else if (sc.Name.IndexOf("Swing", StringComparison.OrdinalIgnoreCase) >= 0 ||
                                     sc.Name.IndexOf("Поворот плана", StringComparison.OrdinalIgnoreCase) >= 0)
                                subPlanSwing = sc;
                        }
                    }
                }

                var paramSyms = new List<Dictionary<string, object>>();
                bool symsFromParametric = false;
                if (paramSpec != null && paramSpec.TryGetValue("symbols_2d", out var psObj) && psObj is IList<object> psList)
                {
                    paramSyms.AddRange(psList.OfType<Dictionary<string, object>>());
                    symsFromParametric = paramSyms.Count > 0;
                }
                if (paramSyms.Count == 0 && def.TryGetValue("symbols_2d", out var topSymObj) && topSymObj is IList<object> topSymList)
                    paramSyms.AddRange(topSymList.OfType<Dictionary<string, object>>());
                bool has2DSymbols = paramSyms.Count > 0;

                int compiledParametricForms = 0;
                int fallbackBakedForms = 0;
                int compiledSymbols = 0;
                int compiledNested = 0;
                int compiledConnectors = 0;
                var buildPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);

                // ------------------------------------------------------------------
                // Transaction 1: Build parametric ReferencePlanes, Extrusions, Voids,
                //                SymbolicCurves, and all FamilyTypes
                // ------------------------------------------------------------------
                using (var ftx = new Transaction(famDoc, "bimmux: compile Tier 2 parametric family " + famName))
                {
                    var fopts = ftx.GetFailureHandlingOptions();
                    fopts.SetFailuresPreprocessor(buildPrep);
                    fopts.SetClearAfterRollback(true);
                    ftx.SetFailureHandlingOptions(fopts);
                    ftx.Start();

                    // Enforce millimeters display unit so bare numeric formula literals are 100% locale-independent (EN/RU/DE/JP/ZH)
                    try
                    {
                        var units = famDoc.GetUnits();
                        var lenFmt = units.GetFormatOptions(SpecTypeId.Length);
                        if (lenFmt.GetUnitTypeId() != UnitTypeId.Millimeters)
                        {
                            lenFmt.SetUnitTypeId(UnitTypeId.Millimeters);
                            units.SetFormatOptions(SpecTypeId.Length, lenFmt);
                            famDoc.SetUnits(units);
                        }
                    }
                    catch { }

                    // 1a. Set category on clean Generic Model template for non-wall-opening categories
                    if (!isWallOpening && Enum.TryParse<BuiltInCategory>(category, true, out var targetBic) &&
                        targetBic != BuiltInCategory.OST_GenericModel &&
                        targetBic != BuiltInCategory.OST_Doors &&
                        targetBic != BuiltInCategory.OST_Windows)
                    {
                        try
                        {
                            var targetCat = famDoc.Settings.Categories.get_Item(targetBic);
                            if (targetCat != null && famDoc.OwnerFamily != null && famDoc.OwnerFamily.FamilyCategory?.Id != targetCat.Id)
                                famDoc.OwnerFamily.FamilyCategory = targetCat;
                        }
                        catch { }
                    }

                    // 1a-bis. Apply Stage 3 family behavior flags (Shared, Work Plane-Based, Always Vertical, Cut with Voids)
                    ApplyFamilyOptionsFlags(famDoc, def, hosting);

                    // 1b. Strip pre-existing template trim extrusions (keep Opening, dummy Wall/Host slab, core ReferencePlanes)
                    if (!isFaceHosted)
                    {
                        var oldForms = new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>().Select(g => g.Id).ToList();
                        if (oldForms.Count > 0)
                            famDoc.Delete(oldForms);
                    }

                    // 1c. Create/rename initial type (avoiding ghost blank " " type in Door/Window .rft)
                    string firstTypeName = JsonCodec.GetString(firstTypeDef, "name")?.Trim();
                    if (string.IsNullOrEmpty(firstTypeName)) firstTypeName = famName;
                    if (famMgr.CurrentType == null)
                        famMgr.NewType(firstTypeName);
                    else if (famMgr.Types.Size == 1 && string.IsNullOrWhiteSpace(famMgr.CurrentType.Name))
                        famMgr.RenameCurrentType(firstTypeName);
                    else
                    {
                        FamilyType foundFirst = null;
                        foreach (FamilyType ft in famMgr.Types)
                            if (string.Equals(ft.Name, firstTypeName, StringComparison.OrdinalIgnoreCase)) { foundFirst = ft; break; }
                        famMgr.CurrentType = foundFirst ?? famMgr.NewType(firstTypeName);
                    }

                    // 1d. Bind parameters (aliasing Width/Height/Sill Height to built-in template params on Doors/Windows!)
                    var aliasDefs = new List<Dictionary<string, object>>();
                    var paramMap = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
                    var revitNameMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

                    if (pBuiltInWidth != null)
                    {
                        paramMap["Width"] = pBuiltInWidth;
                        revitNameMap["Width"] = pBuiltInWidth.Definition.Name;
                    }
                    if (pBuiltInHeight != null)
                    {
                        paramMap["Height"] = pBuiltInHeight;
                        revitNameMap["Height"] = pBuiltInHeight.Definition.Name;
                    }
                    if (pBuiltInSill != null)
                    {
                        paramMap["Sill Height"] = pBuiltInSill;
                        revitNameMap["Sill Height"] = pBuiltInSill.Definition.Name;
                    }

                    foreach (var pd in paramDefs)
                    {
                        string pn = JsonCodec.GetString(pd, "name")?.Trim();
                        if (string.IsNullOrEmpty(pn)) continue;
                        if (paramMap.ContainsKey(pn)) continue; // Already aliased to built-in template param
                        aliasDefs.Add(pd);
                    }

                    var boundCustom = BindFamilyParametersSafe(b, famDoc, famMgr, aliasDefs, docSharedNames, key);
                    foreach (var kv in boundCustom)
                    {
                        if (!paramMap.ContainsKey(kv.Key))
                            paramMap[kv.Key] = kv.Value;
                        if (!revitNameMap.ContainsKey(kv.Key) && kv.Value?.Definition?.Name != null)
                            revitNameMap[kv.Key] = kv.Value.Definition.Name;
                    }
                    BindFamilyTypeParameters(famDoc, famMgr, paramDefs, paramMap, revitNameMap);

                    // Track all instance parameters (Revit forbids Type helper parameters referencing Instance parameters!)
                    var instanceParamNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "Wall Thickness" };
                    foreach (var kv in paramMap)
                    {
                        if (kv.Value != null && kv.Value.IsInstance)
                            instanceParamNames.Add(kv.Key);
                    }

                    // Apply default + first-type values before creating constrained geometry
                    ApplyTypeValuesToFamilyManager(b, famDoc, famMgr, paramDefs, paramMap, firstTypeVals, key);
                    famDoc.Regenerate();

                    // Read actual dummy wall width / sill after regen
                    if (dummyWall != null)
                    {
                        halfWallFt = dummyWall.Width * 0.5;
                        buildVarsMm["Wall Thickness"] = dummyWall.Width * Tier2FtToMm;
                    }

                    // 1e. Create star-topology anchor planes at X = -5000 mm and Y = -5000 mm (locked to CenterLR / CenterFB)
                    double anchorFt = Tier2AnchorOffsetMm * Tier2MmToFt;
                    var rpAnchorX = famDoc.FamilyCreate.NewReferencePlane(
                        new XYZ(-anchorFt, -10.0, 0.0), new XYZ(-anchorFt, 10.0, 0.0), XYZ.BasisZ, planView);
                    rpAnchorX.Name = "_bm_anchor_x";
                    rpAnchorX.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);

                    var rpAnchorY = famDoc.FamilyCreate.NewReferencePlane(
                        new XYZ(-10.0, -anchorFt, 0.0), new XYZ(10.0, -anchorFt, 0.0), XYZ.BasisZ, planView);
                    rpAnchorY.Name = "_bm_anchor_y";
                    rpAnchorY.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);

                    famDoc.Regenerate();

                    var raAx = new ReferenceArray();
                    raAx.Append(rpAnchorX.GetReference());
                    raAx.Append(rpCenterLR.GetReference());
                    var dimAx = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-anchorFt, 8.0, 0.0), new XYZ(0.0, 8.0, 0.0)), raAx);
                    dimAx.IsLocked = true;

                    var raAy = new ReferenceArray();
                    raAy.Append(rpAnchorY.GetReference());
                    raAy.Append(rpCenterFB.GetReference());
                    var dimAy = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-8.0, -anchorFt, 0.0), new XYZ(-8.0, 0.0, 0.0)), raAy);
                    dimAy.IsLocked = true;

                    // Eagerly create Instance Reporting Parameter for `Wall Thickness` directly on Host Wall faces
                    // (Revit ONLY allows Reporting Parameters in formulas when dimensioned to Host Wall faces,
                    // NOT ReferencePlanes! Creating it before the per-form SubTransaction loop also guarantees
                    // a rolled-back SubTransaction can never invalidate it.)
                    FamilyParameter pWallThickReport = null;
                    if (dummyWall != null)
                    {
                        try
                        {
                            var extFaces = HostObjectUtils.GetSideFaces(dummyWall, ShellLayerType.Exterior);
                            var intFaces = HostObjectUtils.GetSideFaces(dummyWall, ShellLayerType.Interior);
                            if (extFaces != null && extFaces.Count > 0 && intFaces != null && intFaces.Count > 0)
                            {
                                pWallThickReport = famMgr.AddParameter("_bm_wall_thick", GroupTypeId.Geometry, SpecTypeId.Length, isInstance: true);
                                var raWt = new ReferenceArray();
                                raWt.Append(intFaces[0]);
                                raWt.Append(extFaces[0]);
                                var dimWt = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-6.0, -halfWallFt, 0.0), new XYZ(-6.0, halfWallFt, 0.0)), raWt);
                                dimWt.FamilyLabel = pWallThickReport;
                                famMgr.MakeReporting(pWallThickReport);
                                revitNameMap["Wall Thickness"] = pWallThickReport.Definition.Name;
                            }
                        }
                        catch { pWallThickReport = null; }
                    }

                    void EnsureWallThicknessReportingParam()
                    {
                        if (pWallThickReport == null)
                            throw new InvalidOperationException("Wall Thickness reporting parameter unavailable on this family template.");
                    }

                    // Deduplicated lowered ReferencePlane and Z/Vis formula parameter caches
                    var xPlanes = new Dictionary<string, ReferencePlane>(StringComparer.OrdinalIgnoreCase);
                    var yPlanes = new Dictionary<string, ReferencePlane>(StringComparer.OrdinalIgnoreCase);
                    var zParams = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
                    var visParams = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
                    int helperSeq = 0;

                    var knownNames = paramMap.Keys.Concat(buildVarsMm.Keys).Distinct(StringComparer.OrdinalIgnoreCase).ToList();

                    ReferencePlane GetOrCreateAxisPlane(char axis, string rawExpr, out double evalMm)
                    {
                        string normKey = ParametricFormulaEngine.NormalizeExprKey(rawExpr);
                        var ast = ParametricFormulaEngine.Parse(rawExpr, knownNames);
                        evalMm = ParametricFormulaEngine.Evaluate(ast, buildVarsMm);

                        // Reuse exact template datums whenever possible
                        var canon = ParametricFormulaEngine.DetectCanonicalDatum(rawExpr);
                        if (axis == 'x')
                        {
                            if (canon == ParametricFormulaEngine.CanonicalDatum.Zero) return rpCenterLR;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.NegHalfWidth && rpLeft != null) return rpLeft;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.PosHalfWidth && rpRight != null) return rpRight;
                            if (xPlanes.TryGetValue(normKey, out var cachedX)) return cachedX;
                        }
                        else
                        {
                            if (canon == ParametricFormulaEngine.CanonicalDatum.Zero) return rpCenterFB;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.NegHalfWallThickness && rpIntWall != null) return rpIntWall;
                            if (canon == ParametricFormulaEngine.CanonicalDatum.PosHalfWallThickness && rpExtWall != null) return rpExtWall;
                            if (yPlanes.TryGetValue(normKey, out var cachedY)) return cachedY;
                        }

                        // Pre-check if formula references Wall Thickness so `_bm_wall_thick` exists before SetFormula
                        string previewRevit = ParametricFormulaEngine.TranspileToRevitFormula(
                            ast, revitNameMap, paramIsLength, expectLength: true, out bool usesWt);
                        if (usesWt)
                        {
                            EnsureWallThicknessReportingParam();
                            previewRevit = ParametricFormulaEngine.TranspileToRevitFormula(
                                ast, revitNameMap, paramIsLength, expectLength: true, out usesWt);
                        }

                        double coordFt = evalMm * Tier2MmToFt;
                        if (Tier2AnchorOffsetMm + evalMm <= 10.0)
                            throw new InvalidOperationException($"Coordinate {evalMm:F1} mm exceeds -5000 mm anchor envelope.");

                        helperSeq++;
                        ReferencePlane rp;
                        Dimension dim;
                        if (axis == 'x')
                        {
                            rp = famDoc.FamilyCreate.NewReferencePlane(
                                new XYZ(coordFt, -4.0, 0.0), new XYZ(coordFt, 4.0, 0.0), XYZ.BasisZ, planView);
                            rp.Name = $"_bm_x_{helperSeq}";
                            rp.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);
                            famDoc.Regenerate();

                            double dimY = 3.0 + (helperSeq % 8) * 0.4;
                            var ra = new ReferenceArray();
                            ra.Append(rpAnchorX.GetReference());
                            ra.Append(rp.GetReference());
                            dim = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(-anchorFt, dimY, 0.0), new XYZ(coordFt, dimY, 0.0)), ra);
                        }
                        else
                        {
                            rp = famDoc.FamilyCreate.NewReferencePlane(
                                new XYZ(-4.0, coordFt, 0.0), new XYZ(4.0, coordFt, 0.0), XYZ.BasisZ, planView);
                            rp.Name = $"_bm_y_{helperSeq}";
                            rp.get_Parameter(BuiltInParameter.ELEM_REFERENCE_NAME)?.Set(12);
                            famDoc.Regenerate();

                            double dimX = -3.0 - (helperSeq % 8) * 0.4;
                            var ra = new ReferenceArray();
                            ra.Append(rpAnchorY.GetReference());
                            ra.Append(rp.GetReference());
                            dim = famDoc.FamilyCreate.NewDimension(planView, Line.CreateBound(new XYZ(dimX, -anchorFt, 0.0), new XYZ(dimX, coordFt, 0.0)), ra);
                        }

                        if (ParametricFormulaEngine.IsConstant(ast, out _))
                        {
                            dim.IsLocked = true;
                        }
                        else
                        {
                            string pName = $"_bm_{axis}_{helperSeq}";
                            bool hpIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                            var hp = famMgr.AddParameter(pName, GroupTypeId.Constraints, SpecTypeId.Length, isInstance: hpIsInstance);
                            string formula = $"{ParametricFormulaEngine.FormatMmLiteral(Tier2AnchorOffsetMm)} + ({previewRevit})";
                            famMgr.SetFormula(hp, formula);
                            dim.FamilyLabel = hp;
                        }

                        if (axis == 'x') xPlanes[normKey] = rp;
                        else yPlanes[normKey] = rp;
                        return rp;
                    }

                    FamilyParameter GetOrCreateZFormulaParam(string rawExpr, out double evalZFt)
                    {
                        string normKey = ParametricFormulaEngine.NormalizeExprKey(rawExpr);
                        var ast = ParametricFormulaEngine.Parse(rawExpr, knownNames);
                        double evalMm = ParametricFormulaEngine.Evaluate(ast, buildVarsMm);

                        double sillMm = 0.0;
                        if (isWindow && pBuiltInSill != null)
                        {
                            double? curSill = famMgr.CurrentType?.AsDouble(pBuiltInSill);
                            sillMm = (curSill ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;
                        }
                        evalZFt = (evalMm + sillMm) * Tier2MmToFt;

                        if (!isWindow)
                        {
                            if (ParametricFormulaEngine.IsConstant(ast, out _))
                                return null; // Use constant StartOffset/EndOffset directly
                            string single = ParametricFormulaEngine.TryGetSingleParamName(ast);
                            if (single != null && paramMap.TryGetValue(single, out var directFp))
                                return directFp;
                        }
                        else if (pBuiltInSill != null && ParametricFormulaEngine.DetectCanonicalDatum(rawExpr) == ParametricFormulaEngine.CanonicalDatum.Zero)
                        {
                            return pBuiltInSill;
                        }

                        if (zParams.TryGetValue(normKey, out var cachedZ))
                            return cachedZ;

                        string revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                            ast, revitNameMap, paramIsLength, expectLength: true, out bool usesWt);
                        if (usesWt)
                        {
                            EnsureWallThicknessReportingParam();
                            revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                                ast, revitNameMap, paramIsLength, expectLength: true, out usesWt);
                        }

                        helperSeq++;
                        string zpName = $"_bm_z_{helperSeq}";
                        bool zpIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                        var zp = famMgr.AddParameter(zpName, GroupTypeId.Constraints, SpecTypeId.Length, isInstance: zpIsInstance);
                        string finalFormula = (isWindow && pBuiltInSill != null)
                            ? $"{pBuiltInSill.Definition.Name} + ({revitExpr})"
                            : revitExpr;
                        famMgr.SetFormula(zp, finalFormula);
                        zParams[normKey] = zp;
                        return zp;
                    }

                    FamilyParameter GetOrCreateVisibilityParam(string rawVisExpr)
                    {
                        string trimmedVis = (rawVisExpr ?? string.Empty).Trim();
                        if (!string.IsNullOrEmpty(trimmedVis) &&
                            trimmedVis.IndexOfAny(new[] { '<', '>', '=', '!', '+', '-', '*', '/', '(', ')', ',' }) < 0 &&
                            paramMap.TryGetValue(trimmedVis, out var directVisFp) &&
                            directVisFp?.Definition?.GetDataType() == SpecTypeId.Boolean.YesNo)
                        {
                            return directVisFp;
                        }

                        string normKey = ParametricFormulaEngine.NormalizeExprKey(rawVisExpr);
                        if (visParams.TryGetValue(normKey, out var cachedV))
                            return cachedV;

                        var ast = ParametricFormulaEngine.Parse(rawVisExpr, knownNames);
                        string revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                            ast, revitNameMap, paramIsLength, expectLength: false, out bool usesWt);
                        if (usesWt)
                        {
                            EnsureWallThicknessReportingParam();
                            revitExpr = ParametricFormulaEngine.TranspileToRevitFormula(
                                ast, revitNameMap, paramIsLength, expectLength: false, out usesWt);
                        }

                        helperSeq++;
                        string vpName = $"_bm_vis_{helperSeq}";
                        bool vpIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                        var vp = famMgr.AddParameter(vpName, GroupTypeId.Visibility, SpecTypeId.Boolean.YesNo, isInstance: vpIsInstance);
                        famMgr.SetFormula(vp, revitExpr);
                        visParams[normKey] = vp;
                        return vp;
                    }

                    // 1f. Create SketchPlane on Ref. Level and compile every form with per-form SubTransaction fallback!
                    var refSketchPlane = SketchPlane.Create(famDoc, refLevel.GetPlaneReference());
                    SketchPlane xzSketchPlane = null;
                    SketchPlane yzSketchPlane = null;
                    var localCtx = b.Ctx.CreateLocalZeroOrigin();
                    var compiledFormsById = new Dictionary<string, CombinableElement>(StringComparer.OrdinalIgnoreCase);
                    var compiledFormMaterialKey = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                    var failedForms = new List<Dictionary<string, object>>();
                    var fallbackFreeFormIds = new HashSet<long>();
                    int expectedSolidForms = 0;
                    int expectedMaterializedForms = 0;
                    double expectedFallbackVolM3 = 0.0;
                    int expectedVolMeshCount = 0;

                    // A void whose targets have different materials is queued again once per extra material (see SplitVoidForRemainingMaterials).
                    var formQueue = new List<Dictionary<string, object>>(formDefs);
                    for (int formIdx = 0; formIdx < formQueue.Count; formIdx++)
                    {
                        var fd = formQueue[formIdx];
                        string formId = JsonCodec.GetString(fd, "id", "form");
                        string formKind = (JsonCodec.GetString(fd, "kind", "box_extrusion") ?? "box_extrusion").Trim().ToLowerInvariant();
                        bool isVoid = JsonCodec.GetBool(fd, "is_void", false);
                        string matParamName = JsonCodec.GetString(fd, "material_param");
                        string fixedMatName = JsonCodec.GetString(fd, "material");
                        string subcatTag = (JsonCodec.GetString(fd, "subcategory", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                        string visExpr = JsonCodec.GetString(fd, "visible");

                        if (!isVoid)
                        {
                            expectedSolidForms++;
                            var fbMeshForAudit = fd.TryGetValue("fallback_mesh", out var fbmA) ? fbmA as Dictionary<string, object> : null;
                            string resolvedMatCheck = ResolveFormMaterialName(fd, fbMeshForAudit, firstTypeVals, paramDefs, out string mpCheck);
                            if (!string.IsNullOrWhiteSpace(resolvedMatCheck) || !string.IsNullOrWhiteSpace(mpCheck))
                                expectedMaterializedForms++;
                            if (fbMeshForAudit != null)
                            {
                                double mv = ComputeMeshVolumeM3(fbMeshForAudit, 0.001);
                                if (mv > 1e-9)
                                {
                                    expectedFallbackVolM3 += mv;
                                    expectedVolMeshCount++;
                                }
                            }
                        }

                        bool formCompiled = false;
                        if (formKind == "box_extrusion")
                        {
                            // Snapshot deduplication maps so a rolled-back SubTransaction never leaves deleted elements cached
                            var snapX = new HashSet<string>(xPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapY = new HashSet<string>(yPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapZ = new HashSet<string>(zParams.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapV = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);

                            using (var stx = new SubTransaction(famDoc))
                            {
                                stx.Start();
                                try
                                {
                                    string x0Expr = ReadExprString(fd, "x0");
                                    string x1Expr = ReadExprString(fd, "x1");
                                    string y0Expr = ReadExprString(fd, "y0");
                                    string y1Expr = ReadExprString(fd, "y1");
                                    string z0Expr = ReadExprString(fd, "z0");
                                    string z1Expr = ReadExprString(fd, "z1");

                                    var rpX0 = GetOrCreateAxisPlane('x', x0Expr, out double x0Mm);
                                    var rpX1 = GetOrCreateAxisPlane('x', x1Expr, out double x1Mm);
                                    var rpY0 = GetOrCreateAxisPlane('y', y0Expr, out double y0Mm);
                                    var rpY1 = GetOrCreateAxisPlane('y', y1Expr, out double y1Mm);

                                    if (x0Mm > x1Mm) { var tp = rpX0; rpX0 = rpX1; rpX1 = tp; double tv = x0Mm; x0Mm = x1Mm; x1Mm = tv; }
                                    if (y0Mm > y1Mm) { var tp = rpY0; rpY0 = rpY1; rpY1 = tp; double tv = y0Mm; y0Mm = y1Mm; y1Mm = tv; }

                                    var fpZ0 = GetOrCreateZFormulaParam(z0Expr, out double z0Ft);
                                    var fpZ1 = GetOrCreateZFormulaParam(z1Expr, out double z1Ft);
                                    if (z0Ft > z1Ft) { var tf = fpZ0; fpZ0 = fpZ1; fpZ1 = tf; double tv = z0Ft; z0Ft = z1Ft; z1Ft = tv; }

                                    double x0Ft = x0Mm * Tier2MmToFt;
                                    double x1Ft = x1Mm * Tier2MmToFt;
                                    double y0Ft = y0Mm * Tier2MmToFt;
                                    double y1Ft = y1Mm * Tier2MmToFt;

                                    if ((x1Ft - x0Ft) < famDoc.Application.ShortCurveTolerance ||
                                        (y1Ft - y0Ft) < famDoc.Application.ShortCurveTolerance ||
                                        (z1Ft - z0Ft) < famDoc.Application.ShortCurveTolerance)
                                    {
                                        throw new InvalidOperationException($"Degenerate box dimensions on {formId}.");
                                    }

                                    var profile = MakeRectCurveArrArray(x0Ft, y0Ft, x1Ft, y1Ft, 0.0);
                                    var ext = famDoc.FamilyCreate.NewExtrusion(!isVoid, profile, refSketchPlane,
                                        ComputeInitialExtrusionEndFt(z0Ft, z1Ft, famDoc.Application.ShortCurveTolerance));
                                    ext.StartOffset = z0Ft;
                                    ext.EndOffset = z1Ft;

                                    if (fpZ0 != null)
                                        famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_START_PARAM), fpZ0);
                                    if (fpZ1 != null)
                                        famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_END_PARAM), fpZ1);

                                    if (!isVoid)
                                    {
                                        if (subcatTag == "frame" && subFrame != null) ext.Subcategory = subFrame;
                                        else if (subcatTag == "panel" && subPanel != null) ext.Subcategory = subPanel;
                                        else if (subcatTag == "glass" && subGlass != null) ext.Subcategory = subGlass;

                                        if (!string.IsNullOrWhiteSpace(matParamName) && paramMap.TryGetValue(matParamName, out var matFp))
                                        {
                                            var mp = ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                            if (mp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(mp, matFp);
                                        }
                                        else if (!string.IsNullOrWhiteSpace(fixedMatName))
                                        {
                                            var matId = ResolveOrCreateFamilyMaterial(b, famDoc, fixedMatName, key);
                                            if (matId != null && matId != ElementId.InvalidElementId)
                                                ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                        }

                                        // Conditional visibility formula (e.g. Bed single vs double pillows)
                                        if (!string.IsNullOrWhiteSpace(visExpr))
                                        {
                                            var visFp = GetOrCreateVisibilityParam(visExpr);
                                            var ivp = ext.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                            if (ivp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                                        }

                                        // ARC-66 Visual QA cut-plane visibility rules for Doors & Windows:
                                        // 1) Any Door/Window solid above cut plane (z0 >= 1200 mm relative to sill/floor, e.g. HeadJamb)
                                        //    must set IsShownInPlanRCPCut = false so it doesn't mask side jambs in Floor Plan HLR.
                                        // 2) On Doors with 2D Plan Swing, hide closed 3D Door Leaf and Handles in Plan/RCP cut.
                                        double relZ0Mm = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(z0Expr, knownNames), buildVarsMm);
                                        double relZ1Mm = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(z1Expr, knownNames), buildVarsMm);
                                        bool explicitHide = fd.ContainsKey("hide_in_plan_cut") && JsonCodec.GetBool(fd, "hide_in_plan_cut", false);
                                        bool hideHeadAboveCut = (isDoor || isWindow) && relZ0Mm >= 1200.0;
                                        bool hideDoorLeafOrHandle = isDoor && has2DSymbols &&
                                            (subcatTag == "panel" || (string.IsNullOrEmpty(subcatTag) && relZ0Mm >= 500.0 && relZ1Mm <= 1500.0));

                                        if (explicitHide || hideHeadAboveCut || hideDoorLeafOrHandle)
                                        {
                                            var fev = ext.GetVisibility();
                                            fev.IsShownInPlanRCPCut = false;
                                            ext.SetVisibility(fev);
                                        }
                                    }

                                    famDoc.Regenerate();

                                    // Lock all 4 vertical planar side faces of the Extrusion to the lowered ReferencePlanes
                                    AlignExtrusionSideFaces(famDoc, planView, ext, rpX0, rpX1, rpY0, rpY1, x0Ft, x1Ft, y0Ft, y1Ft, formId);

                                    // NewExtrusion/NewBlend(isSolid: false) creates an uncut void until it is combined with its targets.
                                    var voidCut = isVoid ? CombineVoidWithTargets(famDoc, fd, ext, compiledFormsById, compiledFormMaterialKey) : null;

                                    stx.Commit();
                                    if (!isVoid)
                                    {
                                        compiledFormsById[formId] = ext;
                                        compiledFormMaterialKey[formId] = FormMaterialKey(matParamName, fixedMatName);
                                    }
                                    else
                                    {
                                        voidCut.RegisterResult(compiledFormsById);
                                        formQueue.InsertRange(formIdx + 1, SplitVoidForRemainingMaterials(fd, voidCut.RemainingGroups));
                                    }
                                    if (!fd.ContainsKey(VoidMaterialCopyKey))
                                        compiledParametricForms++;
                                    formCompiled = true;
                                }
                                catch (Exception ex)
                                {
                                    stx.RollBack();
                                    foreach (var k in xPlanes.Keys.Where(k => !snapX.Contains(k)).ToList()) xPlanes.Remove(k);
                                    foreach (var k in yPlanes.Keys.Where(k => !snapY.Contains(k)).ToList()) yPlanes.Remove(k);
                                    foreach (var k in zParams.Keys.Where(k => !snapZ.Contains(k)).ToList()) zParams.Remove(k);
                                    foreach (var k in visParams.Keys.Where(k => !snapV.Contains(k)).ToList()) visParams.Remove(k);
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_per_form_fallback",
                                        ["severity"] = "warning",
                                        ["sync_key"] = key,
                                        ["message"] = $"Form '{formId}' in '{famName}' fell back to FreeFormElement: {ex.Message}"
                                    });
                                }
                            }
                        }
                        else if (formKind == "polygon_extrusion" &&
                                 ParametricFormulaEngine.TryEvaluatePolygonExtrusion(fd, buildVarsMm, out var evalPoly))
                        {
                            var snapZ = new HashSet<string>(zParams.Keys, StringComparer.OrdinalIgnoreCase);
                            var snapV = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);

                            using (var stx = new SubTransaction(famDoc))
                            {
                                stx.Start();
                                try
                                {
                                    double sillMm = 0.0;
                                    if (isWindow && pBuiltInSill != null)
                                    {
                                        double? curSill = famMgr.CurrentType?.AsDouble(pBuiltInSill);
                                        sillMm = (curSill ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;
                                    }

                                    SketchPlane targetPlane;
                                    if (evalPoly.Plane == "xz")
                                    {
                                        if (xzSketchPlane == null)
                                            xzSketchPlane = SketchPlane.Create(famDoc, Plane.CreateByOriginAndBasis(XYZ.Zero, XYZ.BasisX, XYZ.BasisZ));
                                        targetPlane = xzSketchPlane;
                                    }
                                    else if (evalPoly.Plane == "yz")
                                    {
                                        if (yzSketchPlane == null)
                                            yzSketchPlane = SketchPlane.Create(famDoc, Plane.CreateByOriginAndBasis(XYZ.Zero, XYZ.BasisY, XYZ.BasisZ));
                                        targetPlane = yzSketchPlane;
                                    }
                                    else
                                    {
                                        targetPlane = refSketchPlane;
                                    }

                                    double shortTol = famDoc.Application.ShortCurveTolerance;
                                    var profileArr = new CurveArrArray();
                                    if (evalPoly.HasExactCurves)
                                    {
                                        foreach (var curveLoop in evalPoly.CurveLoops)
                                            profileArr.Append(BuildRevitExtrusionCurveArray(curveLoop, evalPoly.Plane, sillMm, shortTol));
                                    }
                                    else
                                    {
                                        foreach (var loop2d in evalPoly.LoopsMm)
                                        {
                                            var pts3d = new List<XYZ>(loop2d.Count);
                                            foreach (var (uMm, vMm) in loop2d)
                                            {
                                                var (px, py, pz) = ParametricFormulaEngine.ProjectExtrusionSketchPoint3DMm(evalPoly.Plane, uMm, vMm, sillMm);
                                                var pt = new XYZ(px * Tier2MmToFt, py * Tier2MmToFt, pz * Tier2MmToFt);

                                                if (pts3d.Count == 0 || pts3d[pts3d.Count - 1].DistanceTo(pt) > shortTol)
                                                    pts3d.Add(pt);
                                            }
                                            if (pts3d.Count >= 2 && pts3d[0].DistanceTo(pts3d[pts3d.Count - 1]) <= shortTol)
                                                pts3d.RemoveAt(pts3d.Count - 1);
                                            if (pts3d.Count < 3)
                                                throw new InvalidOperationException($"Degenerate polygon loop on {formId}.");

                                            var ca = new CurveArray();
                                            for (int i = 0; i < pts3d.Count; i++)
                                                ca.Append(Line.CreateBound(pts3d[i], pts3d[(i + 1) % pts3d.Count]));
                                            profileArr.Append(ca);
                                        }
                                    }

                                    double startFt = (evalPoly.FromMm + (evalPoly.Plane == "xy" ? sillMm : 0.0)) * Tier2MmToFt;
                                    double endFt = (evalPoly.ToMm + (evalPoly.Plane == "xy" ? sillMm : 0.0)) * Tier2MmToFt;
                                    if ((endFt - startFt) < shortTol)
                                        throw new InvalidOperationException($"Degenerate extrusion depth on {formId}.");

                                    double initEndFt = ComputeInitialExtrusionEndFt(startFt, endFt, shortTol);
                                    var ext = famDoc.FamilyCreate.NewExtrusion(!isVoid, profileArr, targetPlane, initEndFt);
                                    ext.StartOffset = startFt;
                                    ext.EndOffset = endFt;

                                    if (evalPoly.Plane == "xy")
                                    {
                                        string fExpr = ReadExprString(fd, "from");
                                        string tExpr = ReadExprString(fd, "to");
                                        var fpStart = GetOrCreateZFormulaParam(fExpr, out double fFt);
                                        var fpEnd = GetOrCreateZFormulaParam(tExpr, out double tFt);
                                        if (fFt > tFt) { var tmp = fpStart; fpStart = fpEnd; fpEnd = tmp; }
                                        if (fpStart != null)
                                            famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_START_PARAM), fpStart);
                                        if (fpEnd != null)
                                            famMgr.AssociateElementParameterToFamilyParameter(ext.get_Parameter(BuiltInParameter.EXTRUSION_END_PARAM), fpEnd);
                                    }

                                    if (!isVoid)
                                    {
                                        if (subcatTag == "frame" && subFrame != null) ext.Subcategory = subFrame;
                                        else if (subcatTag == "panel" && subPanel != null) ext.Subcategory = subPanel;
                                        else if (subcatTag == "glass" && subGlass != null) ext.Subcategory = subGlass;

                                        if (!string.IsNullOrWhiteSpace(matParamName) && paramMap.TryGetValue(matParamName, out var matFp))
                                        {
                                            var mp = ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                            if (mp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(mp, matFp);
                                        }
                                        else if (!string.IsNullOrWhiteSpace(fixedMatName))
                                        {
                                            var matId = ResolveOrCreateFamilyMaterial(b, famDoc, fixedMatName, key);
                                            if (matId != null && matId != ElementId.InvalidElementId)
                                                ext.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                        }

                                        if (!string.IsNullOrWhiteSpace(visExpr))
                                        {
                                            var visFp = GetOrCreateVisibilityParam(visExpr);
                                            var ivp = ext.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                            if (ivp != null)
                                                famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                                        }

                                        bool explicitHide = fd.ContainsKey("hide_in_plan_cut") && JsonCodec.GetBool(fd, "hide_in_plan_cut", false);
                                        bool hideHeadAboveCut = (isDoor || isWindow) && evalPoly.MinZMm >= 1200.0;
                                        bool hideDoorLeafOrHandle = isDoor && has2DSymbols &&
                                            (subcatTag == "panel" || (string.IsNullOrEmpty(subcatTag) && evalPoly.MinZMm >= 500.0 && evalPoly.MaxZMm <= 1500.0));

                                        if (explicitHide || hideHeadAboveCut || hideDoorLeafOrHandle)
                                        {
                                            var fev = ext.GetVisibility();
                                            fev.IsShownInPlanRCPCut = false;
                                            ext.SetVisibility(fev);
                                        }
                                    }

                                    famDoc.Regenerate();

                                    // NewExtrusion/NewBlend(isSolid: false) creates an uncut void until it is combined with its targets.
                                    var voidCut = isVoid ? CombineVoidWithTargets(famDoc, fd, ext, compiledFormsById, compiledFormMaterialKey) : null;

                                    stx.Commit();
                                    if (!isVoid)
                                    {
                                        compiledFormsById[formId] = ext;
                                        compiledFormMaterialKey[formId] = FormMaterialKey(matParamName, fixedMatName);
                                    }
                                    else
                                    {
                                        voidCut.RegisterResult(compiledFormsById);
                                        formQueue.InsertRange(formIdx + 1, SplitVoidForRemainingMaterials(fd, voidCut.RemainingGroups));
                                    }
                                    if (!fd.ContainsKey(VoidMaterialCopyKey))
                                        compiledParametricForms++;
                                    formCompiled = true;
                                }
                                catch (Exception ex)
                                {
                                    stx.RollBack();
                                    foreach (var k in zParams.Keys.Where(k => !snapZ.Contains(k)).ToList()) zParams.Remove(k);
                                    foreach (var k in visParams.Keys.Where(k => !snapV.Contains(k)).ToList()) visParams.Remove(k);
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_per_form_fallback",
                                        ["severity"] = "warning",
                                        ["sync_key"] = key,
                                        ["message"] = $"Polygon form '{formId}' in '{famName}' fell back to FreeFormElement: {ex.Message}"
                                    });
                                }
                            }
                        }
                        else if (formKind == "blend")
                        {
                            if (!ParametricFormulaEngine.TryEvaluateBlend(fd, buildVarsMm, out var evalBlend, out string blendErr))
                            {
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_blend_failed",
                                    ["severity"] = "warning",
                                    ["sync_key"] = key,
                                    ["form_id"] = formId,
                                    ["message"] = $"Blend form '{formId}' in family '{famName}' could not be evaluated ({blendErr}); attempting fallback."
                                });
                            }
                            else
                            {
                                var snapV = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);
                                using (var stx = new SubTransaction(famDoc))
                                {
                                    stx.Start();
                                    try
                                    {
                                        double sillMm = 0.0;
                                        if (isWindow && pBuiltInSill != null)
                                        {
                                            double? curSill = famMgr.CurrentType?.AsDouble(pBuiltInSill);
                                            sillMm = (curSill ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;
                                        }

                                        double shortTol = famDoc.Application.ShortCurveTolerance;
                                        var planeSpec = ParametricFormulaEngine.ComputeBlendPlaneSpecFt(
                                            evalBlend.Plane, evalBlend.BottomMm, evalBlend.TopMm, sillMm);
                                        if (planeSpec.SeparationFt <= shortTol)
                                            throw new InvalidOperationException($"Blend '{formId}' top and bottom planes are too close ({planeSpec.SeparationFt * Tier2FtToMm:F2} mm).");

                                        XYZ originPt = new XYZ(planeSpec.OriginXFt, planeSpec.OriginYFt, planeSpec.OriginZFt);
                                        XYZ basisU = evalBlend.Plane == "yz" ? XYZ.BasisY : XYZ.BasisX;
                                        XYZ basisV = evalBlend.Plane == "xy" ? XYZ.BasisY : XYZ.BasisZ;
                                        var blendSketchPlane = SketchPlane.Create(famDoc, Plane.CreateByOriginAndBasis(originPt, basisU, basisV));

                                        // Place baseProfile strictly on bottom elevation and topProfile strictly on top elevation
                                        // (Revit 2024 throws "Unexpected internal error: code 1" when both profiles share one plane).
                                        var baseProfile = BuildRevitBlendCurveArray(evalBlend.BottomCurves, evalBlend.Plane, evalBlend.BottomMm, sillMm, shortTol);
                                        var topProfile = BuildRevitBlendCurveArray(evalBlend.TopCurves, evalBlend.Plane, evalBlend.TopMm, sillMm, shortTol);

                                        var blend = famDoc.FamilyCreate.NewBlend(!isVoid, baseProfile, topProfile, blendSketchPlane);
                                        if (blend == null)
                                            throw new InvalidOperationException($"FamilyCreate.NewBlend returned null for '{formId}'.");

                                        if (!isVoid)
                                        {
                                            if (subcatTag == "frame" && subFrame != null) blend.Subcategory = subFrame;
                                            else if (subcatTag == "panel" && subPanel != null) blend.Subcategory = subPanel;
                                            else if (subcatTag == "glass" && subGlass != null) blend.Subcategory = subGlass;

                                            if (!string.IsNullOrWhiteSpace(matParamName) && paramMap.TryGetValue(matParamName, out var matFp))
                                            {
                                                var mp = blend.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                                if (mp != null)
                                                    famMgr.AssociateElementParameterToFamilyParameter(mp, matFp);
                                            }
                                            else if (!string.IsNullOrWhiteSpace(fixedMatName))
                                            {
                                                var matId = ResolveOrCreateFamilyMaterial(b, famDoc, fixedMatName, key);
                                                if (matId != null && matId != ElementId.InvalidElementId)
                                                    blend.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                            }

                                            if (!string.IsNullOrWhiteSpace(visExpr))
                                            {
                                                var visFp = GetOrCreateVisibilityParam(visExpr);
                                                var ivp = blend.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                                if (ivp != null)
                                                    famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                                            }

                                            bool explicitHide = fd.ContainsKey("hide_in_plan_cut") && JsonCodec.GetBool(fd, "hide_in_plan_cut", false);
                                            bool hideHeadAboveCut = (isDoor || isWindow) && evalBlend.MinZMm >= 1200.0;
                                            bool hideDoorLeafOrHandle = isDoor && has2DSymbols &&
                                                (subcatTag == "panel" || (string.IsNullOrEmpty(subcatTag) && evalBlend.MinZMm >= 500.0 && evalBlend.MaxZMm <= 1500.0));

                                            if (explicitHide || hideHeadAboveCut || hideDoorLeafOrHandle)
                                            {
                                                var fev = blend.GetVisibility();
                                                fev.IsShownInPlanRCPCut = false;
                                                blend.SetVisibility(fev);
                                            }
                                        }

                                        famDoc.Regenerate();

                                        // NewExtrusion/NewBlend(isSolid: false) creates an uncut void until it is combined with its targets.
                                        var voidCut = isVoid ? CombineVoidWithTargets(famDoc, fd, blend, compiledFormsById, compiledFormMaterialKey) : null;

                                        stx.Commit();
                                        if (!isVoid)
                                        {
                                            compiledFormsById[formId] = blend;
                                            compiledFormMaterialKey[formId] = FormMaterialKey(matParamName, fixedMatName);
                                        }
                                        else
                                        {
                                            voidCut.RegisterResult(compiledFormsById);
                                            formQueue.InsertRange(formIdx + 1, SplitVoidForRemainingMaterials(fd, voidCut.RemainingGroups));
                                        }
                                        if (!fd.ContainsKey(VoidMaterialCopyKey))
                                            compiledParametricForms++;
                                        formCompiled = true;
                                    }
                                    catch (Exception ex)
                                    {
                                        stx.RollBack();
                                        foreach (var k in visParams.Keys.Where(k => !snapV.Contains(k)).ToList()) visParams.Remove(k);
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "tier2_per_form_fallback",
                                            ["severity"] = "warning",
                                            ["sync_key"] = key,
                                            ["form_id"] = formId,
                                            ["message"] = $"Blend form '{formId}' in family '{famName}' failed native NewBlend ({ex.Message}); falling back to FreeFormElement."
                                        });
                                    }
                                }
                            }
                        }

                        if (!formCompiled && isVoid)
                        {
                            string reason = $"native void '{formKind}' compilation failed in family '{famName}'";
                            failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["form_id"] = formId,
                                ["kind"] = formKind,
                                ["family_key"] = key,
                                ["reason"] = reason
                            });
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier2_form_failed",
                                ["severity"] = "warning",
                                ["code"] = "FAMILY_FORM_FAILED",
                                ["sync_key"] = key,
                                ["form_id"] = formId,
                                ["message"] = $"Void form '{formId}' ({formKind}) in family '{famName}' ({key}) was not created: {reason}."
                            });
                        }

                        // Per-form fallback: emit single form as FreeFormElement solid so sibling forms stay 100% parametric!
                        if (!formCompiled && !isVoid)
                        {
                            if (fd.TryGetValue("fallback_mesh", out var fbMeshObj) && fbMeshObj is Dictionary<string, object> fbMesh)
                            {
                                try
                                {
                                    double zShiftMm = 0.0;
                                    if (isWindow && pBuiltInSill != null)
                                        zShiftMm = (famMgr.CurrentType?.AsDouble(pBuiltInSill) ?? (800.0 * Tier2MmToFt)) * Tier2FtToMm;

                                    var meshWrapper = new Dictionary<string, object>(StringComparer.Ordinal) { ["mesh"] = fbMesh };
                                    string resolvedMatName = ResolveFormMaterialName(fd, fbMesh, firstTypeVals, paramDefs, out string resolvedMatParam);
                                    ElementId matId = !string.IsNullOrWhiteSpace(resolvedMatName)
                                        ? ResolveOrCreateFamilyMaterial(b, famDoc, resolvedMatName, key)
                                        : ElementId.InvalidElementId;
                                    var geomObjs = GeometryConverter.BuildDirectShapeGeometry(famDoc, meshWrapper, localCtx, b.BaseDir, b.Warnings, out _, matId);
                                    int formSolidsCreated = 0;
                                    int nonSolidCount = 0;
                                    foreach (var g in geomObjs)
                                    {
                                        if (g is Solid solid && solid.Volume > 1e-9)
                                        {
                                            Solid placed = Math.Abs(zShiftMm) > 1e-3
                                                ? SolidUtils.CreateTransformed(solid, Transform.CreateTranslation(new XYZ(0, 0, zShiftMm * Tier2MmToFt)))
                                                : solid;
                                            var ffe = FreeFormElement.Create(famDoc, placed);
                                            if (ffe != null)
                                            {
                                                fallbackFreeFormIds.Add(ffe.Id.Value);
                                                var mp = ffe.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                                if (mp != null)
                                                {
                                                    if (!string.IsNullOrWhiteSpace(resolvedMatParam) && paramMap.TryGetValue(resolvedMatParam, out var matFp))
                                                    {
                                                        try { famMgr.AssociateElementParameterToFamilyParameter(mp, matFp); }
                                                        catch
                                                        {
                                                            if (!mp.IsReadOnly && matId != null && matId != ElementId.InvalidElementId)
                                                                mp.Set(matId);
                                                        }
                                                    }
                                                    else if (!mp.IsReadOnly && matId != null && matId != ElementId.InvalidElementId)
                                                    {
                                                        mp.Set(matId);
                                                    }
                                                }
                                                formSolidsCreated++;
                                            }
                                        }
                                        else
                                        {
                                            nonSolidCount++;
                                        }
                                    }

                                    if (formSolidsCreated > 0)
                                    {
                                        fallbackBakedForms++;
                                    }
                                    else
                                    {
                                        string reason = nonSolidCount > 0
                                            ? $"fallback_mesh produced {nonSolidCount} non-Solid mesh object(s) (cannot create FreeFormElement)"
                                            : "fallback_mesh produced zero geometry objects";
                                        failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["form_id"] = formId,
                                            ["kind"] = formKind,
                                            ["family_key"] = key,
                                            ["reason"] = reason
                                        });
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "tier2_form_failed",
                                            ["severity"] = "warning",
                                            ["code"] = "FAMILY_FORM_FAILED",
                                            ["sync_key"] = key,
                                            ["form_id"] = formId,
                                            ["message"] = $"Form '{formId}' ({formKind}) in family '{famName}' ({key}) was not created: {reason}."
                                        });
                                    }
                                }
                                catch (Exception ex)
                                {
                                    failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["form_id"] = formId,
                                        ["kind"] = formKind,
                                        ["family_key"] = key,
                                        ["reason"] = ex.Message
                                    });
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_form_failed",
                                        ["severity"] = "warning",
                                        ["code"] = "FAMILY_FORM_FAILED",
                                        ["sync_key"] = key,
                                        ["form_id"] = formId,
                                        ["message"] = $"Form '{formId}' ({formKind}) in family '{famName}' ({key}) failed in FreeFormElement fallback: {ex.Message}"
                                    });
                                }
                            }
                            else
                            {
                                string reason = "native compilation skipped/failed and no fallback_mesh present in IR";
                                failedForms.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["form_id"] = formId,
                                    ["kind"] = formKind,
                                    ["family_key"] = key,
                                    ["reason"] = reason
                                });
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_form_failed",
                                    ["severity"] = "warning",
                                    ["code"] = "FAMILY_FORM_FAILED",
                                    ["sync_key"] = key,
                                    ["form_id"] = formId,
                                    ["message"] = $"Form '{formId}' ({formKind}) in family '{famName}' ({key}) was not created: {reason}."
                                });
                            }
                        }
                    }

                    // 1g. Compile parametric 2D SymbolicCurves (e.g. flexing Door Plan Swing, circles, dots, visibility)
                    double symShortTol = famDoc.Application.ShortCurveTolerance;
                    foreach (var sym in paramSyms)
                    {
                        var snapSx = new HashSet<string>(xPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                        var snapSy = new HashSet<string>(yPlanes.Keys, StringComparer.OrdinalIgnoreCase);
                        var snapSv = new HashSet<string>(visParams.Keys, StringComparer.OrdinalIgnoreCase);
                        using (var stx = new SubTransaction(famDoc))
                        {
                            stx.Start();
                            try
                            {
                                string sType = (JsonCodec.GetString(sym, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                                var visPlan = ParametricFormulaEngine.PlanSymbolVisibility(sym, paramMap.Keys);
                                if (visPlan.IsStaticallyHidden)
                                {
                                    stx.Commit();
                                    continue;
                                }

                                FamilyParameter symVisFp = null;
                                if (visPlan.HasVisibilityControl)
                                {
                                    if (!string.IsNullOrWhiteSpace(visPlan.DirectParameterName))
                                    {
                                        if (paramMap.TryGetValue(visPlan.DirectParameterName, out var directFp) &&
                                            directFp?.Definition?.GetDataType() == SpecTypeId.Boolean.YesNo)
                                        {
                                            symVisFp = directFp;
                                        }
                                        else
                                        {
                                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                            {
                                                ["source"] = "tier2_symbols_2d",
                                                ["severity"] = "warning",
                                                ["sync_key"] = key,
                                                ["message"] = $"Visibility parameter '{visPlan.DirectParameterName}' for 2D symbol ({sType}) in '{famName}' was not found as a Yes/No family parameter."
                                            });
                                        }
                                    }
                                    else if (!string.IsNullOrWhiteSpace(visPlan.FormulaExpression))
                                    {
                                        symVisFp = GetOrCreateVisibilityParam(visPlan.FormulaExpression);
                                    }
                                }

                                void BindSymbolVisibility(SymbolicCurve scCurve)
                                {
                                    if (symVisFp == null || scCurve == null) return;
                                    var ivp = scCurve.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                    if (ivp != null && famMgr.CanElementParameterBeAssociated(ivp))
                                    {
                                        famMgr.AssociateElementParameterToFamilyParameter(ivp, symVisFp);
                                    }
                                    else
                                    {
                                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                        {
                                            ["source"] = "tier2_symbols_2d",
                                            ["severity"] = "warning",
                                            ["sync_key"] = key,
                                            ["message"] = $"Could not associate IS_VISIBLE_PARAM on 2D symbol ({sType}) in '{famName}' with '{symVisFp.Definition?.Name}'."
                                        });
                                    }
                                }

                                string symSubcatName = (JsonCodec.GetString(sym, "subcategory", string.Empty) ?? string.Empty).Trim();
                                if (string.IsNullOrEmpty(symSubcatName))
                                    symSubcatName = (JsonCodec.GetString(sym, "style", string.Empty) ?? string.Empty).Trim();
                                GraphicsStyle gs = null;
                                if (!string.IsNullOrEmpty(symSubcatName) && famDoc.OwnerFamily?.FamilyCategory != null)
                                {
                                    Category famCat = famDoc.OwnerFamily.FamilyCategory;
                                    Category targetSub = null;
                                    foreach (Category sc in famCat.SubCategories)
                                    {
                                        if (string.Equals(sc.Name, symSubcatName, StringComparison.OrdinalIgnoreCase))
                                        {
                                            targetSub = sc;
                                            break;
                                        }
                                    }
                                    if (targetSub == null)
                                    {
                                        try { targetSub = famDoc.Settings.Categories.NewSubcategory(famCat, symSubcatName); }
                                        catch (Exception subEx)
                                        {
                                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                            {
                                                ["source"] = "tier2_symbols_2d",
                                                ["severity"] = "warning",
                                                ["sync_key"] = key,
                                                ["message"] = $"Could not create subcategory '{symSubcatName}' for 2D symbol in '{famName}': {subEx.Message}"
                                            });
                                        }
                                    }
                                    gs = targetSub?.GetGraphicsStyle(GraphicsStyleType.Projection);
                                }
                                if (gs == null)
                                    gs = subPlanSwing?.GetGraphicsStyle(GraphicsStyleType.Projection);

                                if (!ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(
                                        sym, symsFromParametric, b.Ctx.Units, knownNames, buildVarsMm, symShortTol,
                                        out var plannedCurvesFt, out string planErr))
                                {
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier2_symbols_2d",
                                        ["severity"] = "warning",
                                        ["sync_key"] = key,
                                        ["message"] = $"Skipped parametric 2D symbol ({sType}) in '{famName}': {planErr}"
                                    });
                                    stx.Commit();
                                    continue;
                                }

                                if (sType == "line")
                                {
                                    bool hasExprEndpoints = symsFromParametric && sym.ContainsKey("x0") && sym.ContainsKey("y0") && sym.ContainsKey("x1") && sym.ContainsKey("y1");
                                    var pc = plannedCurvesFt[0];
                                    var p0 = new XYZ(pc.StartX, pc.StartY, 0.0);
                                    var p1 = new XYZ(pc.EndX, pc.EndY, 0.0);
                                    if (p0.DistanceTo(p1) > symShortTol)
                                    {
                                        var sc = famDoc.FamilyCreate.NewSymbolicCurve(Line.CreateBound(p0, p1), refSketchPlane);
                                        if (gs != null) sc.Subcategory = gs;
                                        BindSymbolVisibility(sc);
                                        if (hasExprEndpoints)
                                        {
                                            string x0e = ReadExprString(sym, "x0");
                                            string y0e = ReadExprString(sym, "y0");
                                            string x1e = ReadExprString(sym, "x1");
                                            string y1e = ReadExprString(sym, "y1");
                                            var rpX0 = GetOrCreateAxisPlane('x', x0e, out double x0Mm);
                                            var rpY0 = GetOrCreateAxisPlane('y', y0e, out double y0Mm);
                                            var rpX1 = GetOrCreateAxisPlane('x', x1e, out double x1Mm);
                                            var rpY1 = GetOrCreateAxisPlane('y', y1e, out double y1Mm);
                                            if (Math.Abs(x0Mm - x1Mm) < 0.2)
                                            {
                                                var al = famDoc.FamilyCreate.NewAlignment(planView, rpX0.GetReference(), sc.GeometryCurve.Reference);
                                                al.IsLocked = true;
                                                var a0 = famDoc.FamilyCreate.NewAlignment(planView, rpY0.GetReference(), sc.GeometryCurve.GetEndPointReference(0));
                                                a0.IsLocked = true;
                                                var a1 = famDoc.FamilyCreate.NewAlignment(planView, rpY1.GetReference(), sc.GeometryCurve.GetEndPointReference(1));
                                                a1.IsLocked = true;
                                            }
                                            else if (Math.Abs(y0Mm - y1Mm) < 0.2)
                                            {
                                                var al = famDoc.FamilyCreate.NewAlignment(planView, rpY0.GetReference(), sc.GeometryCurve.Reference);
                                                al.IsLocked = true;
                                                var a0 = famDoc.FamilyCreate.NewAlignment(planView, rpX0.GetReference(), sc.GeometryCurve.GetEndPointReference(0));
                                                a0.IsLocked = true;
                                                var a1 = famDoc.FamilyCreate.NewAlignment(planView, rpX1.GetReference(), sc.GeometryCurve.GetEndPointReference(1));
                                                a1.IsLocked = true;
                                            }
                                        }
                                        compiledSymbols++;
                                    }
                                }
                                else if (sType == "arc")
                                {
                                    bool canAlignQuarterArc = symsFromParametric && plannedCurvesFt.Count == 1 && sym.ContainsKey("cx") && sym.ContainsKey("cy") && sym.ContainsKey("radius");
                                    double a0Deg = 0.0;
                                    double a1Deg = 90.0;
                                    if (canAlignQuarterArc)
                                    {
                                        string a0e = sym.ContainsKey("start_deg") ? ReadExprString(sym, "start_deg") : "0";
                                        string a1e = sym.ContainsKey("end_deg") ? ReadExprString(sym, "end_deg") : "90";
                                        a0Deg = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(a0e, knownNames), buildVarsMm);
                                        a1Deg = ParametricFormulaEngine.Evaluate(ParametricFormulaEngine.Parse(a1e, knownNames), buildVarsMm);
                                    }

                                    int emittedArcs = 0;
                                    foreach (var pc in plannedCurvesFt)
                                    {
                                        var pStart = new XYZ(pc.StartX, pc.StartY, 0.0);
                                        var pEnd   = new XYZ(pc.EndX, pc.EndY, 0.0);
                                        var pMid   = new XYZ(pc.MidX, pc.MidY, 0.0);
                                        if (pStart.DistanceTo(pEnd) <= symShortTol || pStart.DistanceTo(pMid) <= symShortTol)
                                            continue;
                                        var sc = famDoc.FamilyCreate.NewSymbolicCurve(Arc.Create(pStart, pEnd, pMid), refSketchPlane);
                                        if (gs != null) sc.Subcategory = gs;
                                        BindSymbolVisibility(sc);
                                        emittedArcs++;

                                        if (canAlignQuarterArc &&
                                            Math.Abs(Math.Abs(a1Deg - a0Deg) - 90.0) < 0.5 &&
                                            Math.Abs(a0Deg % 90.0) < 0.5 && Math.Abs(a1Deg % 90.0) < 0.5)
                                        {
                                            string cxe = ReadExprString(sym, "cx");
                                            string cye = ReadExprString(sym, "cy");
                                            string re = ReadExprString(sym, "radius");
                                            double a0Rad = a0Deg * Math.PI / 180.0;
                                            double a1Rad = a1Deg * Math.PI / 180.0;
                                            string sxExpr = Math.Abs(Math.Cos(a0Rad)) > 0.5 ? $"({cxe}) + ({(Math.Cos(a0Rad) > 0 ? "" : "-")}{re})" : cxe;
                                            string syExpr = Math.Abs(Math.Sin(a0Rad)) > 0.5 ? $"({cye}) + ({(Math.Sin(a0Rad) > 0 ? "" : "-")}{re})" : cye;
                                            string exExpr = Math.Abs(Math.Cos(a1Rad)) > 0.5 ? $"({cxe}) + ({(Math.Cos(a1Rad) > 0 ? "" : "-")}{re})" : cxe;
                                            string eyExpr = Math.Abs(Math.Sin(a1Rad)) > 0.5 ? $"({cye}) + ({(Math.Sin(a1Rad) > 0 ? "" : "-")}{re})" : cye;

                                            var rpSx = GetOrCreateAxisPlane('x', sxExpr, out _);
                                            var rpSy = GetOrCreateAxisPlane('y', syExpr, out _);
                                            var rpEx = GetOrCreateAxisPlane('x', exExpr, out _);
                                            var rpEy = GetOrCreateAxisPlane('y', eyExpr, out _);

                                            famDoc.FamilyCreate.NewAlignment(planView, rpSx.GetReference(), sc.GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSy.GetReference(), sc.GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpEx.GetReference(), sc.GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpEy.GetReference(), sc.GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                        }
                                    }
                                    if (emittedArcs > 0)
                                        compiledSymbols++;
                                }
                                else if (sType == "circle" || sType == "dot")
                                {
                                    var createdHalfArcs = new List<SymbolicCurve>(plannedCurvesFt.Count);
                                    foreach (var pc in plannedCurvesFt)
                                    {
                                        var pStart = new XYZ(pc.StartX, pc.StartY, 0.0);
                                        var pEnd   = new XYZ(pc.EndX, pc.EndY, 0.0);
                                        var pMid   = new XYZ(pc.MidX, pc.MidY, 0.0);
                                        if (pStart.DistanceTo(pEnd) <= symShortTol || pStart.DistanceTo(pMid) <= symShortTol)
                                            continue;
                                        var sc = famDoc.FamilyCreate.NewSymbolicCurve(Arc.Create(pStart, pEnd, pMid), refSketchPlane);
                                        if (gs != null) sc.Subcategory = gs;
                                        BindSymbolVisibility(sc);
                                        createdHalfArcs.Add(sc);
                                    }

                                    // Optional parametric diameter alignment for circles/dots with expression center + radius
                                    if (symsFromParametric && createdHalfArcs.Count == 2 &&
                                        (sym.ContainsKey("cx") || sym.ContainsKey("x")) &&
                                        (sym.ContainsKey("cy") || sym.ContainsKey("y")))
                                    {
                                        string cxe = sym.ContainsKey("cx") ? ReadExprString(sym, "cx") : ReadExprString(sym, "x");
                                        string cye = sym.ContainsKey("cy") ? ReadExprString(sym, "cy") : ReadExprString(sym, "y");
                                        string re = sym.ContainsKey("radius")
                                            ? ReadExprString(sym, "radius")
                                            : ParametricFormulaEngine.FormatScalarLiteral(ParametricFormulaEngine.DefaultDotSymbolRadiusMm);
                                        try
                                        {
                                            var rpSymRight = GetOrCreateAxisPlane('x', $"({cxe}) + ({re})", out _);
                                            var rpSymLeft  = GetOrCreateAxisPlane('x', $"({cxe}) - ({re})", out _);
                                            var rpSymCy    = GetOrCreateAxisPlane('y', cye, out _);

                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymRight.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymLeft.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[0].GeometryCurve.GetEndPointReference(1)).IsLocked = true;

                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymLeft.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(0)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymRight.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                            famDoc.FamilyCreate.NewAlignment(planView, rpSymCy.GetReference(), createdHalfArcs[1].GeometryCurve.GetEndPointReference(1)).IsLocked = true;
                                        }
                                        catch (Exception alignEx)
                                        {
                                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                            {
                                                ["source"] = "tier2_symbols_2d",
                                                ["severity"] = "warning",
                                                ["sync_key"] = key,
                                                ["message"] = $"Could not parametrically align 2D {sType} symbol in '{famName}' (curves preserved): {alignEx.Message}"
                                            });
                                        }
                                    }

                                    if (createdHalfArcs.Count > 0)
                                        compiledSymbols++;
                                }
                                stx.Commit();
                            }
                            catch (Exception ex)
                            {
                                stx.RollBack();
                                foreach (var k in xPlanes.Keys.Where(k => !snapSx.Contains(k)).ToList()) xPlanes.Remove(k);
                                foreach (var k in yPlanes.Keys.Where(k => !snapSy.Contains(k)).ToList()) yPlanes.Remove(k);
                                foreach (var k in visParams.Keys.Where(k => !snapSv.Contains(k)).ToList()) visParams.Remove(k);
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_symbols_2d",
                                    ["severity"] = "warning",
                                    ["sync_key"] = key,
                                    ["message"] = $"Skipped parametric 2D symbol in '{famName}': {ex.Message}"
                                });
                            }
                        }
                    }

                    if (isCurtainPanel)
                        AddFlipControls(famDoc, planView, buildVarsMm);

                    // 1g-bis. Compile nested & shared child family instances with formula-driven helper parameters & <Family Type...> selectors
                    compiledNested = CompileNestedInstancesInFamily(
                        b, famDoc, famMgr, def, key, famName, compiledRfaPathsByKey,
                        paramMap, revitNameMap, paramIsLength, instanceParamNames, buildVarsMm, knownNames,
                        GetOrCreateVisibilityParam, EnsureWallThicknessReportingParam, ref helperSeq);

                    // 1g-ter. Compile native Pipe / Electrical / Duct MEP Connectors inside this loadable family
                    compiledConnectors = CompileFamilyConnectors(b, famDoc, def, key, famName, knownNames, buildVarsMm);

                    // 1h. Create all remaining FamilyTypes and apply their parameter overrides
                    foreach (var td in typeDefs)
                    {
                        string tName = JsonCodec.GetString(td, "name")?.Trim();
                        if (string.IsNullOrEmpty(tName)) continue;
                        if (string.Equals(tName, firstTypeName, StringComparison.OrdinalIgnoreCase)) continue;

                        FamilyType ft = null;
                        foreach (FamilyType existingFt in famMgr.Types)
                            if (string.Equals(existingFt.Name, tName, StringComparison.OrdinalIgnoreCase)) { ft = existingFt; break; }
                        if (ft == null)
                            ft = famMgr.NewType(tName);
                        famMgr.CurrentType = ft;

                        ApplyTypeValuesToFamilyManager(b, famDoc, famMgr, paramDefs, paramMap, JsonCodec.GetObject(td, "values"), key);
                    }

                    // Restore current type to firstTypeName
                    foreach (FamilyType ft in famMgr.Types)
                        if (string.Equals(ft.Name, firstTypeName, StringComparison.OrdinalIgnoreCase)) { famMgr.CurrentType = ft; break; }

                    if (compiledParametricForms == 0 && fallbackBakedForms == 0 && compiledNested == 0 && compiledConnectors == 0)
                    {
                        ftx.RollBack();
                        report["reason"] = "empty_family_zero_solids";
                        if (failedForms.Count > 0)
                            report["failed_forms"] = failedForms;
                        return null;
                    }

                    famDoc.Regenerate();

                    // Post-build audit: verify actual solid count, volume, and materials against IR
                    var (actSolids, actVolM3, actMatSolids) = MeasureFamilySolidsAndMaterials(famDoc, famMgr, templateFormIds);
                    // The meshes hold the parameter defaults, so the volume compares only when the first type has those sizes too.
                    bool firstTypeIsDefault = firstTypeVals == null || firstTypeVals.All(kv =>
                        !TryExtractNumericMm(kv.Value, out double typeMm)
                        || !defaultVarsMm.TryGetValue(kv.Key, out double defaultMm)
                        || Math.Abs(typeMm - defaultMm) < 0.5);
                    string firstTypeKey = JsonCodec.GetString(firstTypeDef, "key")?.Trim();
                    double? expVolM3 = ComputeExpectedFamilyVolumeM3(
                        def,
                        formDefs,
                        firstTypeKey,
                        firstTypeName,
                        firstTypeIsDefault,
                        expectedSolidForms,
                        expectedVolMeshCount,
                        expectedFallbackVolM3);
                    var (isEmptyErr, auditWarns) = EvaluateCompiledFamilyAudit(
                        key,
                        expectedSolidForms,
                        actSolids,
                        expVolM3,
                        actVolM3,
                        expectedMaterializedForms,
                        actMatSolids,
                        compiledNested,
                        compiledConnectors);
                    if (isEmptyErr)
                    {
                        ftx.RollBack();
                        report["reason"] = "empty_family_zero_solids";
                        if (failedForms.Count > 0)
                            report["failed_forms"] = failedForms;
                        return null;
                    }
                    foreach (var aw in auditWarns)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "family_build_audit",
                            ["severity"] = "warning",
                            ["code"] = "FAMILY_BUILD_AUDIT_MISMATCH",
                            ["sync_key"] = key,
                            ["message"] = aw
                        });
                    }
                    if (failedForms.Count > 0)
                        report["failed_forms"] = failedForms;
                    report["audit"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["expected_solids"] = expectedSolidForms,
                        ["actual_solids"] = actSolids,
                        ["actual_volume_m3"] = Math.Round(actVolM3, 6),
                        ["expected_materialized"] = expectedMaterializedForms,
                        ["actual_materialized"] = actMatSolids
                    };
                    var buildStatus = ftx.Commit();
                    if (buildStatus != TransactionStatus.Committed || buildPrep.CapturedErrors.Count > 0)
                    {
                        report["reason"] = "build_transaction_failed";
                        report["errors"] = buildPrep.CapturedErrors;
                        return null;
                    }
                }

                // ------------------------------------------------------------------
                // Transaction 2: STRICT FLEX GATE (every FamilyType + wall widths 120/250/400 mm)
                // ------------------------------------------------------------------
                var flexDetails = new List<object>();
                foreach (var td in typeDefs)
                {
                    string tName = JsonCodec.GetString(td, "name")?.Trim();
                    if (string.IsNullOrEmpty(tName)) continue;

                    var flexPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                    using (var ftx = new Transaction(famDoc, "bimmux: flex gate " + tName))
                    {
                        var fopts = ftx.GetFailureHandlingOptions();
                        fopts.SetFailuresPreprocessor(flexPrep);
                        fopts.SetClearAfterRollback(true);
                        ftx.SetFailureHandlingOptions(fopts);
                        ftx.Start();

                        var targetFt = famMgr.Types.Cast<FamilyType>().FirstOrDefault(t => string.Equals(t.Name, tName, StringComparison.OrdinalIgnoreCase));
                        if (targetFt == null)
                        {
                            report["reason"] = $"flex_missing_type:{tName}";
                            return null;
                        }
                        famMgr.CurrentType = targetFt;
                        famDoc.Regenerate();

                        // Measure all compiled solid GenericForm bounds (Extrusion, Blend, Sweep, Revolution, SweptBlend)
                        // vs AST-evaluated expectation (excluding template forms and voids)
                        var expectedVars = new Dictionary<string, double>(defaultVarsMm, StringComparer.OrdinalIgnoreCase);
                        var tv = JsonCodec.GetObject(td, "values");
                        if (tv != null)
                        {
                            foreach (var kv in tv)
                                if (TryExtractNumericMm(kv.Value, out double mm)) expectedVars[kv.Key] = mm;
                        }
                        if (dummyWall != null)
                            expectedVars["Wall Thickness"] = dummyWall.Width * Tier2FtToMm;

                        ComputeExpectedFormSpanMm(formDefs, expectedVars, out double? expSpanX, out double? expSpanY, out double? expSpanZ);

                        var flexGeomOpt = new Options
                        {
                            ComputeReferences = false,
                            IncludeNonVisibleObjects = false,
                            DetailLevel = ViewDetailLevel.Fine
                        };
                        var measuredForms = new List<MeasuredFormBboxRecord>();
                        foreach (var gf in new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>())
                        {
                            bool isTemplate = templateFormIds.Contains(gf.Id.Value);
                            if (!gf.IsSolid || isTemplate)
                            {
                                measuredForms.Add(new MeasuredFormBboxRecord(
                                    gf.Id.Value, gf.GetType().Name, gf.IsSolid, isTemplate,
                                    hasBoundingBox: false, 0, 0, 0, 0, 0, 0));
                                continue;
                            }

                            var bb = TryGetGenericFormBoundingBox(gf, flexGeomOpt);
                            if (bb != null)
                            {
                                measuredForms.Add(new MeasuredFormBboxRecord(
                                    gf.Id.Value, gf.GetType().Name, isSolid: true, isTemplate: false,
                                    hasBoundingBox: true,
                                    bb.Min.X, bb.Max.X, bb.Min.Y, bb.Max.Y, bb.Min.Z, bb.Max.Z));
                            }
                            else
                            {
                                measuredForms.Add(new MeasuredFormBboxRecord(
                                    gf.Id.Value, gf.GetType().Name, isSolid: true, isTemplate: false,
                                    hasBoundingBox: false, 0, 0, 0, 0, 0, 0));
                            }
                        }

                        var flexCheck = EvaluateFlexGateBbox(
                            tName,
                            compiledParametricForms,
                            measuredForms,
                            expSpanX,
                            expSpanY,
                            expSpanZ,
                            flexTolMm);

                        var st = ftx.Commit();
                        if (st != TransactionStatus.Committed || flexPrep.CapturedErrors.Count > 0)
                        {
                            report["reason"] = $"flex_failed_type:{tName}";
                            report["errors"] = flexPrep.CapturedErrors;
                            return null;
                        }

                        if (!flexCheck.Passed)
                        {
                            report["reason"] = flexCheck.FailureReason;
                            return null;
                        }

                        flexDetails.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["type"] = tName,
                            ["span_x_mm"] = flexCheck.ActualSpanXMm,
                            ["span_y_mm"] = flexCheck.ActualSpanYMm,
                            ["span_z_mm"] = flexCheck.ActualSpanZMm,
                            ["ok"] = true
                        });
                    }
                }

                // Wall thickness flex gate (120 / 250 / 400 mm) for wall-hosted Doors & Windows
                if (isWallOpening && dummyWall != null)
                {
                    var wtPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                    using (var ftx = new Transaction(famDoc, "bimmux: flex wall thicknesses"))
                    {
                        var fopts = ftx.GetFailureHandlingOptions();
                        fopts.SetFailuresPreprocessor(wtPrep);
                        fopts.SetClearAfterRollback(true);
                        ftx.SetFailureHandlingOptions(fopts);
                        ftx.Start();

                        var wt = famDoc.GetElement(dummyWall.GetTypeId()) as WallType;
                        if (wt != null && wt.GetCompoundStructure() != null)
                        {
                            var origCs = wt.GetCompoundStructure();
                            foreach (double testWallMm in new[] { 120.0, 250.0, 400.0 })
                            {
                                var cs = wt.GetCompoundStructure();
                                cs.SetLayerWidth(0, testWallMm * Tier2MmToFt);
                                wt.SetCompoundStructure(cs);
                                famDoc.Regenerate();
                            }
                            wt.SetCompoundStructure(origCs);
                            famDoc.Regenerate();
                        }

                        var st = ftx.Commit();
                        if (st != TransactionStatus.Committed || wtPrep.CapturedErrors.Count > 0)
                        {
                            report["reason"] = "flex_wall_thickness_failed";
                            report["errors"] = wtPrep.CapturedErrors;
                            return null;
                        }
                    }
                }

                // Restore initial default type before saving
                using (var ftx = new Transaction(famDoc, "bimmux: restore default type"))
                {
                    ftx.Start();
                    string firstName = JsonCodec.GetString(firstTypeDef, "name")?.Trim();
                    foreach (FamilyType ft in famMgr.Types)
                    {
                        if (string.Equals(ft.Name, firstName, StringComparison.OrdinalIgnoreCase))
                        {
                            famMgr.CurrentType = ft;
                            break;
                        }
                    }
                    famDoc.Regenerate();
                    ftx.Commit();
                }

                famDoc.SaveAs(cachePath, new SaveAsOptions { OverwriteExistingFile = true });
                didSaveAs = true;

                report["passed"] = true;
                report["compiled_forms"] = compiledParametricForms;
                report["fallback_forms"] = fallbackBakedForms;
                report["compiled_symbols"] = compiledSymbols;
                report["compiled_nested"] = compiledNested;
                report["compiled_connectors"] = compiledConnectors;
                report["flex_types"] = flexDetails;
                return cachePath;
            }
            catch (Exception ex)
            {
                report["reason"] = "exception:" + ex.Message;
                return null;
            }
            finally
            {
                CloseFamilyDocumentSafe(famDoc, didSaveAs, tempRftCopy);
            }
        }
    }
}
