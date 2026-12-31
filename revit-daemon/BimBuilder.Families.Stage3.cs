using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;
using Autodesk.Revit.DB.Structure;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Stage 3 (ARC-68) extensions for loadable families:
    /// - Provenance Guard (preventing .rvt-imported mesh-only families from overwriting native parametric .rfa)
    /// - Family option flags (FAMILY_SHARED, FAMILY_WORK_PLANE_BASED, FAMILY_ALWAYS_VERTICAL, FAMILY_ALLOW_CUT_WITH_VOIDS)
    /// - Nested &amp; Shared Family DAG loading inside parent .rfa, helper parameter synthesis for formula-driven
    ///   NestedInstance.params, and &lt;Family Type...&gt; parameter selectors
    /// - MEP Connectors (ConnectorElement.CreatePipeConnector / CreateElectricalConnector / CreateDuctConnector)
    /// - Adaptive Components (AdaptiveComponentFamilyUtils points, curves-by-points, patch/loft forms + flex check)
    /// </summary>
    internal static partial class BimBuilder
    {
        // ------------------------------------------------------------------
        // Pure-managed Stage 3 helpers (unit-tested headlessly without RevitAPI.dll)
        // ------------------------------------------------------------------

        internal static bool HasAdaptiveSpec(Dictionary<string, object> def)
        {
            var adp = JsonCodec.GetObject(def, "adaptive");
            return adp != null &&
                   adp.TryGetValue("placement_points", out var ptsObj) &&
                   ptsObj is IList<object> pts &&
                   pts.Count > 0;
        }

        internal static bool HasNestedInstances(Dictionary<string, object> def)
        {
            return def != null &&
                   def.TryGetValue("nested_instances", out var niObj) &&
                   niObj is IList<object> niList &&
                   niList.Count > 0;
        }

        internal static bool HasFamilyConnectors(Dictionary<string, object> def)
        {
            return def != null &&
                   def.TryGetValue("connectors", out var cObj) &&
                   cObj is IList<object> cList &&
                   cList.Count > 0;
        }

        /// <summary>
        /// Provenance Guard: prevents `.rvt`-imported or mesh-only (`Form::mesh`) families from ever
        /// overwriting a native parametric `.rfa` already loaded in Revit (either untracked studio/native
        /// family OR a previously compiled `tier2:` / `adaptive:` parametric family).
        /// Replaceable `tier3:` baked mesh families may still be updated cleanly.
        /// </summary>
        internal static bool ShouldBlockProvenanceOverwrite(
            Dictionary<string, object> def,
            bool existingFamilyLoaded,
            string existingTrackedHash,
            out string reason)
        {
            reason = null;
            if (!existingFamilyLoaded || def == null)
                return false;

            // If incoming definition has genuine parametric or adaptive geometry, allow normal upgrade
            if (HasParametricForms(def) || HasAdaptiveSpec(def))
                return false;

            var prov = JsonCodec.GetObject(def, "provenance");
            if (prov == null)
                return false;

            string srcFmt = (JsonCodec.GetString(prov, "source_format", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            bool hasMeshOnly = JsonCodec.GetBool(prov, "has_mesh_only", false);
            bool incomingIsImportedMesh = hasMeshOnly || srcFmt == "rvt_import" || srcFmt == "mesh_import";
            if (!incomingIsImportedMesh)
                return false;

            // Existing family in Revit is replaceable ONLY if explicitly tagged by bimmux as a Tier-3 baked mesh
            bool existingIsTier3Baked = !string.IsNullOrWhiteSpace(existingTrackedHash) &&
                existingTrackedHash.StartsWith("tier3:", StringComparison.OrdinalIgnoreCase);

            if (existingIsTier3Baked)
                return false;

            reason = string.IsNullOrWhiteSpace(existingTrackedHash)
                ? $"Incoming '{srcFmt}' mesh-only family blocked from overwriting native untracked Revit family."
                : $"Incoming '{srcFmt}' mesh-only family blocked from overwriting native parametric bimmux family.";
            return true;
        }

        /// <summary>
        /// Full ARC-241 native family overwrite guard: protects any existing loaded family without
        /// bimmux ownership provenance under <c>existing</c> (reuse) and <c>new</c> (block), even when
        /// the incoming definition has parametric or adaptive forms.
        /// </summary>
        internal static bool ShouldBlockFamilyOverwrite(
            Dictionary<string, object> def,
            bool existingFamilyLoaded,
            bool existingIsBimmuxOwned,
            string existingTrackedHash,
            string familyPolicy,
            out FamilyPolicyDecision decision)
        {
            decision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                familyPolicy,
                existingFamilyLoaded,
                existingIsBimmuxOwned,
                def,
                existingTrackedHash);
            return !decision.AllowCompileAndLoad;
        }

        internal static bool DoesTrackedFamilyHashMatch(string storedHash, string defHash)
        {
            if (string.IsNullOrWhiteSpace(storedHash) || string.IsNullOrWhiteSpace(defHash))
                return false;
            if (string.Equals(storedHash, defHash, StringComparison.OrdinalIgnoreCase))
                return true;
            int colon = storedHash.IndexOf(':');
            if (colon >= 0 && colon + 1 < storedHash.Length)
            {
                string raw = storedHash.Substring(colon + 1);
                return string.Equals(raw, defHash, StringComparison.OrdinalIgnoreCase);
            }
            return false;
        }

        // ------------------------------------------------------------------
        // Family Category Validation & Fallback Warnings (ARC-254)
        // ------------------------------------------------------------------

        private static bool HasCategoryFallbackWarning(BimBuildContext b, string syncKey, string requestedCategory)
        {
            if (b?.Warnings == null)
                return false;
            foreach (var w in b.Warnings)
            {
                if (w == null) continue;
                if (string.Equals(JsonCodec.GetString(w, "code"), FamilyCategoryHelper.CodeFamilyCategoryNotAssignable, StringComparison.Ordinal) &&
                    string.Equals(JsonCodec.GetString(w, "sync_key"), syncKey ?? string.Empty, StringComparison.OrdinalIgnoreCase) &&
                    string.Equals(JsonCodec.GetString(w, "requested_category"), (requestedCategory ?? string.Empty).Trim(), StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
            }
            return false;
        }

        private static void WarnIfNonAssignableFamilyCategory(
            BimBuildContext b,
            string syncKey,
            string famName,
            string category,
            string runtimeError = null)
        {
            if (b?.Warnings == null)
                return;
            var check = FamilyCategoryHelper.CheckLoadableFamilyCategory(category);
            if (check.IsAssignable && string.IsNullOrWhiteSpace(runtimeError))
                return;
            if (HasCategoryFallbackWarning(b, syncKey, category))
                return;

            var warning = !check.IsAssignable
                ? FamilyCategoryHelper.BuildCategoryNotAssignableWarning(syncKey, famName, check, "apply_family_category", runtimeError)
                : FamilyCategoryHelper.BuildRuntimeCategoryFallbackWarning(syncKey, famName, category, runtimeError, "apply_family_category");
            b.Warnings.Add(warning);
        }

        private static void TryAssignLoadableFamilyCategory(
            BimBuildContext b,
            Document famDoc,
            string syncKey,
            string famName,
            string category)
        {
            var check = FamilyCategoryHelper.CheckLoadableFamilyCategory(category);
            if (!check.IsAssignable)
            {
                WarnIfNonAssignableFamilyCategory(b, syncKey, famName, category);
                return;
            }

            if (string.IsNullOrWhiteSpace(category))
                return;

            if (!Enum.TryParse<BuiltInCategory>(category.Trim(), true, out var bic))
            {
                WarnIfNonAssignableFamilyCategory(b, syncKey, famName, category, "unrecognized BuiltInCategory");
                return;
            }

            if (bic == BuiltInCategory.OST_GenericModel ||
                bic == BuiltInCategory.OST_Doors ||
                bic == BuiltInCategory.OST_Windows)
            {
                return;
            }

            try
            {
                var targetCat = famDoc?.Settings?.Categories?.get_Item(bic);
                if (targetCat == null)
                {
                    WarnIfNonAssignableFamilyCategory(b, syncKey, famName, category, "category unavailable in family template");
                    return;
                }
                if (famDoc.OwnerFamily != null && famDoc.OwnerFamily.FamilyCategory?.Id != targetCat.Id)
                    famDoc.OwnerFamily.FamilyCategory = targetCat;
            }
            catch (Exception ex)
            {
                WarnIfNonAssignableFamilyCategory(b, syncKey, famName, category, ex.Message);
            }
        }

        // ------------------------------------------------------------------
        // Family Options & <Family Type...> Parameters
        // ------------------------------------------------------------------

        private static void ApplyFamilyOptionsFlags(Document famDoc, Dictionary<string, object> def, string hosting)
        {
            if (famDoc?.OwnerFamily == null || def == null)
                return;

            var owner = famDoc.OwnerFamily;
            string normHost = (hosting ?? string.Empty).Trim().ToLowerInvariant();

            void TrySetInt(BuiltInParameter bip, int val)
            {
                try
                {
                    var p = owner.get_Parameter(bip);
                    if (p != null && !p.IsReadOnly)
                        p.Set(val);
                }
                catch { }
            }

            if (JsonCodec.GetBool(def, "shared", false))
                TrySetInt(BuiltInParameter.FAMILY_SHARED, 1);

            bool wpBased = JsonCodec.GetBool(def, "work_plane_based", false) || normHost == "work_plane";
            if (wpBased)
                TrySetInt(BuiltInParameter.FAMILY_WORK_PLANE_BASED, 1);

            if (def.ContainsKey("always_vertical"))
                TrySetInt(BuiltInParameter.FAMILY_ALWAYS_VERTICAL, JsonCodec.GetBool(def, "always_vertical", true) ? 1 : 0);

            if (JsonCodec.GetBool(def, "cut_with_voids_when_loaded", false))
                TrySetInt(BuiltInParameter.FAMILY_ALLOW_CUT_WITH_VOIDS, 1);
        }

        private static void BindFamilyTypeParameters(
            Document famDoc,
            FamilyManager famMgr,
            List<Dictionary<string, object>> paramDefs,
            Dictionary<string, FamilyParameter> paramMap,
            Dictionary<string, string> revitNameMap)
        {
            if (famDoc == null || famMgr == null || paramDefs == null)
                return;

            foreach (var pd in paramDefs)
            {
                string pName = JsonCodec.GetString(pd, "name")?.Trim();
                string spec = (JsonCodec.GetString(pd, "spec", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                if (string.IsNullOrEmpty(pName) || (spec != "family_type" && spec != "familytype"))
                    continue;
                if (paramMap.ContainsKey(pName))
                    continue;

                bool isInst = string.Equals(JsonCodec.GetString(pd, "scope", "type"), "instance", StringComparison.OrdinalIgnoreCase);
                string catName = JsonCodec.GetString(pd, "family_type_category", "OST_GenericModel");
                if (!Enum.TryParse<BuiltInCategory>(catName, true, out var bic))
                    bic = BuiltInCategory.OST_GenericModel;

                try
                {
                    var cat = famDoc.Settings.Categories.get_Item(bic)
                        ?? famDoc.Settings.Categories.get_Item(BuiltInCategory.OST_GenericModel);
                    if (cat != null)
                    {
                        var fp = famMgr.AddParameter(pName, GroupTypeId.Data, cat, isInst);
                        paramMap[pName] = fp;
                        revitNameMap[pName] = fp.Definition.Name;
                    }
                }
                catch { }
            }
        }

        // ------------------------------------------------------------------
        // Nested & Shared Family DAG Compilation inside Parent .rfa
        // ------------------------------------------------------------------

        private static int CompileNestedInstancesInFamily(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            Dictionary<string, object> def,
            string parentKey,
            string parentFamName,
            Dictionary<string, string> compiledRfaPathsByKey,
            Dictionary<string, FamilyParameter> paramMap,
            Dictionary<string, string> revitNameMap,
            Dictionary<string, bool> paramIsLength,
            HashSet<string> instanceParamNames,
            Dictionary<string, double> buildVarsMm,
            List<string> knownNames,
            Func<string, FamilyParameter> getOrCreateVisParam,
            Action ensureWallThickParam,
            ref int helperSeq)
        {
            if (def == null || !def.TryGetValue("nested_instances", out var niObj) || !(niObj is IList<object> niList) || niList.Count == 0)
                return 0;

            var loadedChildren = new Dictionary<string, Family>(StringComparer.OrdinalIgnoreCase);
            int placedCount = 0;

            foreach (var ni in niList.OfType<Dictionary<string, object>>())
            {
                string childRef = JsonCodec.GetString(ni, "family_ref", string.Empty)?.Trim() ?? string.Empty;
                string childRawName = JsonCodec.GetString(ni, "family_name")?.Trim();
                if (string.IsNullOrEmpty(childRawName)) childRawName = SanitizeFamilyName(childRef);
                string childName = SanitizeFamilyName(childRawName);
                string typeName = JsonCodec.GetString(ni, "type_name", "Default")?.Trim() ?? "Default";

                try
                {
                    if (!loadedChildren.TryGetValue(childRef, out var childFam) || childFam == null || !childFam.IsValidObject)
                    {
                        string childRfaPath = null;
                        if (compiledRfaPathsByKey != null)
                            compiledRfaPathsByKey.TryGetValue(childRef, out childRfaPath);

                        if (string.IsNullOrEmpty(childRfaPath) || !File.Exists(childRfaPath))
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier2_nested_dag",
                                ["severity"] = "warning",
                                ["sync_key"] = parentKey,
                                ["message"] = $"Child family '{childName}' ({childRef}) has no compiled .rfa on disk; skipping nested instance."
                            });
                            continue;
                        }

                        string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_nest_" + Guid.NewGuid().ToString("N"));
                        Directory.CreateDirectory(tempDir);
                        string namedPath = Path.Combine(tempDir, childName + ".rfa");
                        try
                        {
                            File.Copy(childRfaPath, namedPath, overwrite: true);
                            famDoc.LoadFamily(namedPath, new BimmuxFamilyLoadOptions(false), out childFam);
                        }
                        finally
                        {
                            try { Directory.Delete(tempDir, recursive: true); } catch { }
                        }

                        if (childFam == null)
                        {
                            childFam = new FilteredElementCollector(famDoc)
                                .OfClass(typeof(Family))
                                .Cast<Family>()
                                .FirstOrDefault(f => string.Equals(f.Name, childName, StringComparison.OrdinalIgnoreCase));
                        }
                        if (childFam == null)
                            continue;

                        loadedChildren[childRef] = childFam;
                    }

                    if (loadedChildren.TryGetValue(childRef, out var childFamLoaded) && childFamLoaded != null && childFamLoaded.IsValidObject)
                    {
                        // Bind any deferred <Family Type...> parameters now that at least one child family is loaded
                        if (def.TryGetValue("parameters", out var npObj) && npObj is IList<object> npList)
                        {
                            BindFamilyTypeParameters(famDoc, famMgr, npList.OfType<Dictionary<string, object>>().ToList(), paramMap, revitNameMap);
                        }
                    }

                    var symbols = childFam.GetFamilySymbolIds()
                        .Select(id => famDoc.GetElement(id) as FamilySymbol)
                        .Where(s => s != null && s.IsValidObject)
                        .ToList();
                    if (symbols.Count == 0)
                        continue;

                    var sym = symbols.FirstOrDefault(s => string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase)) ?? symbols[0];
                    if (!sym.IsActive)
                    {
                        sym.Activate();
                        famDoc.Regenerate();
                    }

                    double xMm = EvalExprOrDefaultMm(ni, "x", knownNames, buildVarsMm, 0.0);
                    double yMm = EvalExprOrDefaultMm(ni, "y", knownNames, buildVarsMm, 0.0);
                    double zMm = EvalExprOrDefaultMm(ni, "z", knownNames, buildVarsMm, 0.0);
                    double angleDeg = EvalExprOrDefaultMm(ni, "angle_deg", knownNames, buildVarsMm, 0.0);

                    var pt = new XYZ(xMm * Tier2MmToFt, yMm * Tier2MmToFt, zMm * Tier2MmToFt);
                    var childInst = famDoc.FamilyCreate.NewFamilyInstance(pt, sym, StructuralType.NonStructural);
                    if (childInst == null)
                        continue;

                    // Ensure Z offset is honored in Family Editor (level-hosted nested instances can clamp Z to 0)
                    if (Math.Abs(pt.Z) > 1e-5)
                    {
                        double placedZ = (childInst.Location as LocationPoint)?.Point.Z ?? 0.0;
                        if (Math.Abs(placedZ - pt.Z) > 1e-4)
                        {
                            var elevP = childInst.get_Parameter(BuiltInParameter.INSTANCE_ELEVATION_PARAM)
                                ?? childInst.get_Parameter(BuiltInParameter.INSTANCE_FREE_HOST_OFFSET_PARAM);
                            if (elevP != null && !elevP.IsReadOnly)
                            {
                                try { elevP.Set(pt.Z); } catch { }
                            }
                            else
                            {
                                try { ElementTransformUtils.MoveElement(famDoc, childInst.Id, new XYZ(0, 0, pt.Z - placedZ)); } catch { }
                            }
                        }
                    }

                    if (Math.Abs(angleDeg) > 1e-4)
                    {
                        var axis = Line.CreateBound(pt, pt + XYZ.BasisZ);
                        ElementTransformUtils.RotateElement(famDoc, childInst.Id, axis, angleDeg * Math.PI / 180.0);
                    }

                    // Bind <Family Type...> label selector parameter if declared (ELEM_TYPE_LABEL sets FamilyParameter.Id)
                    string labelParamName = JsonCodec.GetString(ni, "label_param")?.Trim();
                    if (!string.IsNullOrEmpty(labelParamName) && paramMap.TryGetValue(labelParamName, out var labelFp))
                    {
                        try
                        {
                            try { famMgr.Set(labelFp, sym.Id); } catch { }
                            var typeLabelParam = childInst.get_Parameter(BuiltInParameter.ELEM_TYPE_LABEL);
                            if (typeLabelParam != null && !typeLabelParam.IsReadOnly)
                            {
                                typeLabelParam.Set(labelFp.Id);
                            }
                            else
                            {
                                var elemTypeParam = childInst.get_Parameter(BuiltInParameter.ELEM_TYPE_PARAM)
                                    ?? childInst.get_Parameter(BuiltInParameter.ELEM_FAMILY_AND_TYPE_PARAM);
                                if (elemTypeParam != null && famMgr.CanElementParameterBeAssociated(elemTypeParam))
                                    famMgr.AssociateElementParameterToFamilyParameter(elemTypeParam, labelFp);
                            }
                        }
                        catch { }
                    }

                    // Bind conditional visibility
                    string visExpr = JsonCodec.GetString(ni, "visible")?.Trim();
                    if (!string.IsNullOrEmpty(visExpr))
                    {
                        try
                        {
                            var visFp = getOrCreateVisParam(visExpr);
                            var ivp = childInst.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                            if (ivp != null && visFp != null)
                                famMgr.AssociateElementParameterToFamilyParameter(ivp, visFp);
                        }
                        catch { }
                    }

                    // Bind formula-driven or direct child instance parameters via parent helper synthesis!
                    var boundParams = JsonCodec.GetObject(ni, "params");
                    if (boundParams != null)
                    {
                        foreach (var kv in boundParams)
                        {
                            if (kv.Value == null) continue;
                            Parameter childParam = childInst.LookupParameter(kv.Key);
                            if (childParam == null || childParam.IsReadOnly)
                                continue;

                            string rawExpr = kv.Value is string s ? s.Trim() : Convert.ToString(kv.Value, CultureInfo.InvariantCulture);
                            if (string.IsNullOrEmpty(rawExpr))
                                continue;

                            // 1. Direct parent parameter match -> associate directly
                            if (paramMap.TryGetValue(rawExpr, out var directParentFp))
                            {
                                try
                                {
                                    if (famMgr.CanElementParameterBeAssociated(childParam))
                                    {
                                        famMgr.AssociateElementParameterToFamilyParameter(childParam, directParentFp);
                                        continue;
                                    }
                                }
                                catch { }
                            }

                            // 2. Numeric / formula expression -> synthesize hidden parent helper FamilyParameter
                            if (childParam.StorageType == StorageType.Double || childParam.StorageType == StorageType.Integer)
                            {
                                try
                                {
                                    var ast = ParametricFormulaEngine.Parse(rawExpr, knownNames);
                                    if (ParametricFormulaEngine.IsConstant(ast, out double constVal))
                                    {
                                        if (childParam.StorageType == StorageType.Double)
                                        {
                                            var specId = childParam.Definition.GetDataType();
                                            double internalVal = (specId == SpecTypeId.Length) ? constVal * Tier2MmToFt : constVal;
                                            childParam.Set(internalVal);
                                        }
                                        else
                                        {
                                            childParam.Set((int)Math.Round(constVal));
                                        }
                                        continue;
                                    }

                                    var childSpec = childParam.Definition.GetDataType();
                                    bool expectLen = (childSpec == SpecTypeId.Length);
                                    string revitFormula = ParametricFormulaEngine.TranspileToRevitFormula(
                                        ast, revitNameMap, paramIsLength, expectLen, out bool usesWt);
                                    if (usesWt)
                                    {
                                        ensureWallThickParam();
                                        revitFormula = ParametricFormulaEngine.TranspileToRevitFormula(
                                            ast, revitNameMap, paramIsLength, expectLen, out usesWt);
                                    }

                                    helperSeq++;
                                    string helperName = $"_bm_nest_{helperSeq}";
                                    bool helperIsInstance = usesWt || ParametricFormulaEngine.ReferencesAnyParameter(ast, instanceParamNames);
                                    var helperFp = famMgr.AddParameter(helperName, GroupTypeId.Constraints, childSpec, isInstance: helperIsInstance);
                                    famMgr.SetFormula(helperFp, revitFormula);
                                    if (famMgr.CanElementParameterBeAssociated(childParam))
                                        famMgr.AssociateElementParameterToFamilyParameter(childParam, helperFp);
                                }
                                catch { }
                            }
                            else if (childParam.StorageType == StorageType.String)
                            {
                                try { childParam.Set(rawExpr); } catch { }
                            }
                        }
                    }

                    placedCount++;
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "tier2_nested_dag",
                        ["severity"] = "warning",
                        ["sync_key"] = parentKey,
                        ["message"] = $"Failed placing nested instance '{childName}:{typeName}' inside '{parentFamName}': {ex.Message}"
                    });
                }
            }

            if (placedCount > 0)
                famDoc.Regenerate();

            return placedCount;
        }

        private static double EvalExprOrDefaultMm(
            Dictionary<string, object> dict,
            string key,
            List<string> knownNames,
            Dictionary<string, double> varsMm,
            double fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            if (TryExtractNumericMm(val, out double num))
                return num;
            if (val is string s && !string.IsNullOrWhiteSpace(s))
            {
                try
                {
                    var ast = ParametricFormulaEngine.Parse(s.Trim(), knownNames);
                    return ParametricFormulaEngine.Evaluate(ast, varsMm);
                }
                catch { }
            }
            return fallback;
        }

        // ------------------------------------------------------------------
        // MEP Connectors inside Loadable Families (Pipe / Electrical / Duct)
        // ------------------------------------------------------------------

        private static int CompileFamilyConnectors(
            BimBuildContext b,
            Document famDoc,
            Dictionary<string, object> def,
            string defKey,
            string famName,
            List<string> knownNames,
            Dictionary<string, double> buildVarsMm)
        {
            if (def == null || !def.TryGetValue("connectors", out var cObj) || !(cObj is IList<object> cList) || cList.Count == 0)
                return 0;

            int created = 0;
            foreach (var cd in cList.OfType<Dictionary<string, object>>())
            {
                string kind = (JsonCodec.GetString(cd, "kind", "power") ?? "power").Trim().ToLowerInvariant();
                try
                {
                    XYZ atFt = ReadConnectorPointFt(cd, "at", knownNames, buildVarsMm, new XYZ(0, 0, 100.0 * Tier2MmToFt));
                    XYZ dir = ReadConnectorDir(cd, "direction", knownNames, buildVarsMm, XYZ.BasisZ);

                    Reference faceRef = FindExistingSolidFaceForConnector(famDoc, atFt, dir)
                        ?? CreateConnectorCarrierBossFace(famDoc, atFt, dir);
                    if (faceRef == null)
                        continue;

                    if (kind == "pipe")
                    {
                        var pipeSys = MapBimcraftPipeDomain(JsonCodec.GetString(cd, "domain"));
                        var conn = ConnectorElement.CreatePipeConnector(famDoc, pipeSys, faceRef);
                        if (conn != null)
                        {
                            double diamMm = EvalExprOrDefaultMm(cd, "size", knownNames, buildVarsMm, 25.0);
                            if (diamMm > 1.0)
                                conn.get_Parameter(BuiltInParameter.CONNECTOR_DIAMETER)?.Set(diamMm * Tier2MmToFt);

                            string flow = (JsonCodec.GetString(cd, "flow", "both") ?? "both").Trim().ToLowerInvariant();
                            var flowDir = flow == "in" ? FlowDirectionType.In : (flow == "out" ? FlowDirectionType.Out : FlowDirectionType.Bidirectional);
                            conn.get_Parameter(BuiltInParameter.RBS_PIPE_FLOW_DIRECTION_PARAM)?.Set((int)flowDir);
                            created++;
                        }
                    }
                    else if (kind == "duct")
                    {
                        var conn = ConnectorElement.CreateDuctConnector(famDoc, DuctSystemType.SupplyAir, ConnectorProfileType.Round, faceRef);
                        if (conn != null)
                        {
                            double diamMm = EvalExprOrDefaultMm(cd, "size", knownNames, buildVarsMm, 150.0);
                            if (diamMm > 5.0)
                                conn.get_Parameter(BuiltInParameter.CONNECTOR_DIAMETER)?.Set(diamMm * Tier2MmToFt);
                            created++;
                        }
                    }
                    else
                    {
                        // power | switch | data | earthing
                        var elecSys = MapBimcraftElectricalSystem(kind, JsonCodec.GetString(cd, "system"));
                        var conn = ConnectorElement.CreateElectricalConnector(famDoc, elecSys, faceRef);
                        if (conn != null)
                        {
                            double voltage = EvalExprOrDefaultMm(cd, "voltage", knownNames, buildVarsMm, 0.0);
                            if (voltage > 0.0)
                            {
                                try
                                {
                                    double internalV = UnitUtils.ConvertToInternalUnits(voltage, UnitTypeId.Volts);
                                    conn.get_Parameter(BuiltInParameter.RBS_ELEC_VOLTAGE)?.Set(internalV);
                                }
                                catch { }
                            }
                            double loadVa = EvalExprOrDefaultMm(cd, "load_va", knownNames, buildVarsMm, 0.0);
                            if (loadVa > 0.0)
                            {
                                try
                                {
                                    double internalVa = UnitUtils.ConvertToInternalUnits(loadVa, UnitTypeId.VoltAmperes);
                                    conn.get_Parameter(BuiltInParameter.RBS_ELEC_APPARENT_LOAD)?.Set(internalVa);
                                }
                                catch { }
                            }
                            if (cd.TryGetValue("poles", out var polesObj) && polesObj != null)
                            {
                                try { conn.get_Parameter(BuiltInParameter.RBS_ELEC_NUMBER_OF_POLES)?.Set(Math.Max(1, Convert.ToInt32(polesObj))); } catch { }
                            }
                            double pf = EvalExprOrDefaultMm(cd, "power_factor", knownNames, buildVarsMm, 0.0);
                            if (pf > 0.0 && pf <= 1.0)
                            {
                                try { conn.get_Parameter(BuiltInParameter.RBS_ELEC_POWER_FACTOR)?.Set(pf); } catch { }
                            }
                            created++;
                        }
                    }
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "tier2_connectors",
                        ["severity"] = "warning",
                        ["sync_key"] = defKey,
                        ["message"] = $"Skipped {kind} connector in '{famName}': {ex.Message}"
                    });
                }
            }

            if (created > 0)
                famDoc.Regenerate();

            return created;
        }

        private static XYZ ReadConnectorPointFt(
            Dictionary<string, object> cd,
            string key,
            List<string> knownNames,
            Dictionary<string, double> varsMm,
            XYZ fallback)
        {
            if (cd != null && cd.TryGetValue(key, out var raw) && raw is IList<object> arr && arr.Count >= 3)
            {
                var tmp = new Dictionary<string, object> { ["x"] = arr[0], ["y"] = arr[1], ["z"] = arr[2] };
                double x = EvalExprOrDefaultMm(tmp, "x", knownNames, varsMm, 0.0);
                double y = EvalExprOrDefaultMm(tmp, "y", knownNames, varsMm, 0.0);
                double z = EvalExprOrDefaultMm(tmp, "z", knownNames, varsMm, 0.0);
                return new XYZ(x * Tier2MmToFt, y * Tier2MmToFt, z * Tier2MmToFt);
            }
            return fallback;
        }

        private static XYZ ReadConnectorDir(
            Dictionary<string, object> cd,
            string key,
            List<string> knownNames,
            Dictionary<string, double> varsMm,
            XYZ fallback)
        {
            if (cd != null && cd.TryGetValue(key, out var raw) && raw is IList<object> arr && arr.Count >= 3)
            {
                var tmp = new Dictionary<string, object> { ["x"] = arr[0], ["y"] = arr[1], ["z"] = arr[2] };
                double dx = EvalExprOrDefaultMm(tmp, "x", knownNames, varsMm, 0.0);
                double dy = EvalExprOrDefaultMm(tmp, "y", knownNames, varsMm, 0.0);
                double dz = EvalExprOrDefaultMm(tmp, "z", knownNames, varsMm, 0.0);
                var v = new XYZ(dx, dy, dz);
                if (v.GetLength() > 1e-6)
                    return v.Normalize();
            }
            return fallback;
        }

        private static Reference FindExistingSolidFaceForConnector(Document famDoc, XYZ atFt, XYZ dir)
        {
            var opt = new Options { ComputeReferences = true, IncludeNonVisibleObjects = false, DetailLevel = ViewDetailLevel.Fine };
            Reference best = null;
            double bestDist = 15.0 * Tier2MmToFt; // match existing face within 15 mm

            foreach (var gf in new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>())
            {
                if (!gf.IsSolid) continue;
                var geom = gf.get_Geometry(opt);
                if (geom == null) continue;
                foreach (var obj in geom)
                {
                    if (!(obj is Solid s) || s.Faces.Size == 0) continue;
                    foreach (Face f in s.Faces)
                    {
                        if (f is PlanarFace pf && pf.Reference != null && pf.FaceNormal.DotProduct(dir) > 0.95)
                        {
                            var ir = pf.Project(atFt);
                            if (ir != null && ir.Distance < bestDist)
                            {
                                bestDist = ir.Distance;
                                best = pf.Reference;
                            }
                        }
                    }
                }
            }
            return best;
        }

        private static Reference CreateConnectorCarrierBossFace(Document famDoc, XYZ atFt, XYZ dir)
        {
            XYZ n = dir.Normalize();
            XYZ up = Math.Abs(n.DotProduct(XYZ.BasisZ)) < 0.95 ? XYZ.BasisZ : XYZ.BasisX;
            XYZ u = up.CrossProduct(n).Normalize();
            XYZ v = n.CrossProduct(u).Normalize();

            double halfSide = 8.0 * Tier2MmToFt; // 16 mm x 16 mm carrier pad
            double thick = 4.0 * Tier2MmToFt;
            XYZ baseOrigin = atFt - n * thick;

            var plane = Plane.CreateByOriginAndBasis(baseOrigin, u, v);
            var sp = SketchPlane.Create(famDoc, plane);
            var p0 = baseOrigin - u * halfSide - v * halfSide;
            var p1 = baseOrigin + u * halfSide - v * halfSide;
            var p2 = baseOrigin + u * halfSide + v * halfSide;
            var p3 = baseOrigin - u * halfSide + v * halfSide;

            var loop = new CurveArray();
            loop.Append(Line.CreateBound(p0, p1));
            loop.Append(Line.CreateBound(p1, p2));
            loop.Append(Line.CreateBound(p2, p3));
            loop.Append(Line.CreateBound(p3, p0));
            var arr = new CurveArrArray();
            arr.Append(loop);

            var ext = famDoc.FamilyCreate.NewExtrusion(true, arr, sp, thick);
            famDoc.Regenerate();

            var opt = new Options { ComputeReferences = true, DetailLevel = ViewDetailLevel.Fine };
            foreach (var obj in ext.get_Geometry(opt))
            {
                if (obj is Solid s)
                {
                    foreach (Face f in s.Faces)
                    {
                        if (f is PlanarFace pf && pf.Reference != null && pf.FaceNormal.DotProduct(n) > 0.98)
                            return pf.Reference;
                    }
                }
            }
            return null;
        }

        private static PipeSystemType MapBimcraftPipeDomain(string domain)
        {
            switch ((domain ?? string.Empty).Trim().ToLowerInvariant())
            {
                case "cold": return PipeSystemType.DomesticColdWater;
                case "hot": return PipeSystemType.DomesticHotWater;
                case "waste":
                case "sanitary": return PipeSystemType.Sanitary;
                case "vent": return PipeSystemType.Vent;
                case "fire": return PipeSystemType.FireProtectWet;
                default: return PipeSystemType.Global;
            }
        }

        private static ElectricalSystemType MapBimcraftElectricalSystem(string kind, string system)
        {
            switch (kind)
            {
                case "switch": return ElectricalSystemType.PowerBalanced;
                case "data": return ElectricalSystemType.Data;
                case "earthing": return ElectricalSystemType.PowerBalanced;
                default:
                    if (string.Equals(system, "power-unbalanced", StringComparison.OrdinalIgnoreCase))
                        return ElectricalSystemType.PowerUnBalanced;
                    return ElectricalSystemType.PowerBalanced;
            }
        }

        // ------------------------------------------------------------------
        // Adaptive Component Compiler (AdaptiveComponentFamilyUtils + Lofts)
        // ------------------------------------------------------------------

        private static string CompileAdaptiveFamilyRfa(
            BimBuildContext b,
            Dictionary<string, object> def,
            string famName,
            string cachePath,
            out Dictionary<string, object> report)
        {
            report = new Dictionary<string, object>(StringComparer.Ordinal) { ["attempted"] = true, ["passed"] = false };
            string key = JsonCodec.GetString(def, "key", famName) ?? famName;
            var adpSpec = JsonCodec.GetObject(def, "adaptive");
            if (adpSpec == null || !adpSpec.TryGetValue("placement_points", out var ptsObj) || !(ptsObj is IList<object> rawPts) || rawPts.Count == 0)
            {
                report["reason"] = "no_adaptive_points";
                return null;
            }

            string rftPath = ResolveFamilyTemplatePathForDef(b, def, "OST_GenericModel", "adaptive");
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
            {
                report["reason"] = "missing_adaptive_rft_template";
                return null;
            }

            string cacheDir = Path.GetDirectoryName(cachePath);
            if (!string.IsNullOrEmpty(cacheDir))
                Directory.CreateDirectory(cacheDir);

            var famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out string tempRftCopy);
            bool didSaveAs = false;
            try
            {
                var famMgr = famDoc.FamilyManager;
                var prep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                var refPtsById = new Dictionary<string, ReferencePoint>(StringComparer.OrdinalIgnoreCase);
                var curvesById = new Dictionary<string, List<CurveByPoints>>(StringComparer.OrdinalIgnoreCase);
                int formsCreated = 0;

                using (var ftx = new Transaction(famDoc, "bimmux: compile adaptive family " + famName))
                {
                    var opts = ftx.GetFailureHandlingOptions();
                    opts.SetFailuresPreprocessor(prep);
                    opts.SetClearAfterRollback(true);
                    ftx.SetFailureHandlingOptions(opts);
                    ftx.Start();

                    ApplyFamilyOptionsFlags(famDoc, def, "adaptive");

                    // 1. Create Adaptive Placement Points
                    foreach (var ptDef in rawPts.OfType<Dictionary<string, object>>())
                    {
                        string id = JsonCodec.GetString(ptDef, "id", string.Empty);
                        int num = Convert.ToInt32(ptDef.ContainsKey("number") ? ptDef["number"] : 1);
                        var posList = GeometryConverter.GetList(ptDef, "position");
                        XYZ xyz = (posList != null && posList.Count >= 3)
                            ? new XYZ(
                                Convert.ToDouble(posList[0], CultureInfo.InvariantCulture) * Tier2MmToFt,
                                Convert.ToDouble(posList[1], CultureInfo.InvariantCulture) * Tier2MmToFt,
                                Convert.ToDouble(posList[2], CultureInfo.InvariantCulture) * Tier2MmToFt)
                            : XYZ.Zero;

                        var rp = famDoc.FamilyCreate.NewReferencePoint(xyz);
                        AdaptiveComponentFamilyUtils.MakeAdaptivePoint(famDoc, rp.Id, AdaptivePointType.PlacementPoint);
                        AdaptiveComponentFamilyUtils.SetPlacementNumber(famDoc, rp.Id, num);
                        if (!string.IsNullOrEmpty(id))
                            refPtsById[id] = rp;
                    }

                    // 2. Create CurveByPoints for `lines[]`
                    if (adpSpec.TryGetValue("lines", out var lObj) && lObj is IList<object> linesList)
                    {
                        foreach (var lDef in linesList.OfType<Dictionary<string, object>>())
                        {
                            string id = JsonCodec.GetString(lDef, "id", string.Empty);
                            string a = JsonCodec.GetString(lDef, "a", string.Empty);
                            string bId = JsonCodec.GetString(lDef, "b", string.Empty);
                            if (refPtsById.TryGetValue(a, out var rpA) && refPtsById.TryGetValue(bId, out var rpB))
                            {
                                var rpa = new ReferencePointArray();
                                rpa.Append(rpA);
                                rpa.Append(rpB);
                                var cbp = famDoc.FamilyCreate.NewCurveByPoints(rpa);
                                cbp.IsReferenceLine = true;
                                if (!string.IsNullOrEmpty(id))
                                    curvesById[id] = new List<CurveByPoints> { cbp };
                            }
                        }
                    }

                    // 3. Create CurveByPoints segments for `polylines[]`
                    if (adpSpec.TryGetValue("polylines", out var plObj) && plObj is IList<object> plList)
                    {
                        foreach (var plDef in plList.OfType<Dictionary<string, object>>())
                        {
                            string id = JsonCodec.GetString(plDef, "id", string.Empty);
                            bool closed = JsonCodec.GetBool(plDef, "closed", false);
                            if (!plDef.TryGetValue("points", out var pIdsObj) || !(pIdsObj is IList<object> pIds) || pIds.Count < 2)
                                continue;

                            var segs = new List<CurveByPoints>();
                            var ptList = pIds.Select(x => Convert.ToString(x)).Where(s => !string.IsNullOrEmpty(s) && refPtsById.ContainsKey(s)).ToList();
                            int count = closed ? ptList.Count : ptList.Count - 1;
                            for (int i = 0; i < count; i++)
                            {
                                var pA = refPtsById[ptList[i]];
                                var pB = refPtsById[ptList[(i + 1) % ptList.Count]];
                                var rpa = new ReferencePointArray();
                                rpa.Append(pA);
                                rpa.Append(pB);
                                var cbp = famDoc.FamilyCreate.NewCurveByPoints(rpa);
                                cbp.IsReferenceLine = true;
                                segs.Add(cbp);
                            }
                            if (!string.IsNullOrEmpty(id) && segs.Count > 0)
                                curvesById[id] = segs;
                        }
                    }

                    famDoc.Regenerate();

                    // 4. Create adaptive surface / loft forms (`patch`, `loft`, `extrude`)
                    if (adpSpec.TryGetValue("forms", out var fObj) && fObj is IList<object> formsList)
                    {
                        foreach (var fDef in formsList.OfType<Dictionary<string, object>>())
                        {
                            string fKind = (JsonCodec.GetString(fDef, "kind", "patch") ?? "patch").Trim().ToLowerInvariant();
                            bool isVoid = JsonCodec.GetBool(fDef, "is_void", false);
                            string matName = JsonCodec.GetString(fDef, "material");
                            if (!fDef.TryGetValue("profiles", out var prObj) || !(prObj is IList<object> profIds) || profIds.Count == 0)
                                continue;

                            try
                            {
                                Form createdForm = null;
                                if (fKind == "patch" || (fKind == "extrude" && profIds.Count == 1))
                                {
                                    string chainId = Convert.ToString(profIds[0]);
                                    if (!string.IsNullOrEmpty(chainId) && curvesById.TryGetValue(chainId, out var segs) && segs.Count > 0)
                                    {
                                        var ra = new ReferenceArray();
                                        foreach (var seg in segs)
                                            ra.Append(seg.GeometryCurve.Reference);
                                        createdForm = famDoc.FamilyCreate.NewFormByCap(!isVoid, ra);
                                    }
                                }
                                else if (fKind == "loft" && profIds.Count >= 2)
                                {
                                    var raa = new ReferenceArrayArray();
                                    foreach (var pidObj in profIds)
                                    {
                                        string pid = Convert.ToString(pidObj);
                                        if (!string.IsNullOrEmpty(pid) && curvesById.TryGetValue(pid, out var segs) && segs.Count > 0)
                                        {
                                            var ra = new ReferenceArray();
                                            foreach (var seg in segs)
                                                ra.Append(seg.GeometryCurve.Reference);
                                            raa.Append(ra);
                                        }
                                    }
                                    if (raa.Size >= 2)
                                        createdForm = famDoc.FamilyCreate.NewLoftForm(!isVoid, raa);
                                }

                                if (createdForm != null)
                                {
                                    if (!isVoid && !string.IsNullOrWhiteSpace(matName))
                                    {
                                        var matId = ResolveOrCreateFamilyMaterial(b, famDoc, matName, key);
                                        if (matId != null && matId != ElementId.InvalidElementId)
                                            createdForm.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM)?.Set(matId);
                                    }
                                    formsCreated++;
                                }
                            }
                            catch { }
                        }
                    }

                    // Ensure requested types exist in FamilyManager
                    if (def.TryGetValue("types", out var tObj) && tObj is IList<object> tList)
                    {
                        foreach (var td in tList.OfType<Dictionary<string, object>>())
                        {
                            string tName = JsonCodec.GetString(td, "name")?.Trim();
                            if (string.IsNullOrEmpty(tName)) continue;
                            bool exists = famMgr.Types.Cast<FamilyType>().Any(ft => string.Equals(ft.Name, tName, StringComparison.OrdinalIgnoreCase));
                            if (!exists)
                            {
                                if (famMgr.Types.Size == 1 && string.IsNullOrWhiteSpace(famMgr.CurrentType?.Name))
                                    famMgr.RenameCurrentType(tName);
                                else
                                    famMgr.NewType(tName);
                            }
                        }
                    }

                    if (formsCreated == 0)
                    {
                        ftx.RollBack();
                        report["reason"] = "zero_adaptive_forms_created";
                        return null;
                    }

                    famDoc.Regenerate();
                    var st = ftx.Commit();
                    if (st != TransactionStatus.Committed || prep.CapturedErrors.Count > 0)
                    {
                        report["reason"] = "adaptive_build_failed";
                        report["errors"] = prep.CapturedErrors;
                        return null;
                    }
                }

                // Adaptive flex check: perturb point #1 by +150 mm Z, regenerate, then restore!
                var firstPt = refPtsById.Values.FirstOrDefault();
                if (firstPt != null)
                {
                    var flexPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                    using (var ftx = new Transaction(famDoc, "bimmux: adaptive flex check"))
                    {
                        var opts = ftx.GetFailureHandlingOptions();
                        opts.SetFailuresPreprocessor(flexPrep);
                        opts.SetClearAfterRollback(true);
                        ftx.SetFailureHandlingOptions(opts);
                        ftx.Start();
                        var origPos = firstPt.Position;
                        firstPt.Position = origPos + new XYZ(0, 0, 150.0 * Tier2MmToFt);
                        famDoc.Regenerate();
                        firstPt.Position = origPos;
                        famDoc.Regenerate();
                        var st = ftx.Commit();
                        if (st != TransactionStatus.Committed || flexPrep.CapturedErrors.Count > 0)
                        {
                            report["reason"] = "adaptive_flex_failed";
                            report["errors"] = flexPrep.CapturedErrors;
                            return null;
                        }
                    }
                }

                famDoc.SaveAs(cachePath, new SaveAsOptions { OverwriteExistingFile = true });
                didSaveAs = true;
                report["passed"] = true;
                report["adaptive_points"] = refPtsById.Count;
                report["adaptive_forms"] = formsCreated;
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
