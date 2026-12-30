using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// IR v0.3 Pass-0 engine (ARC-65):
    /// - Reusable Materials &amp; Compound System Family Types (Wall/Floor/Roof/Ceiling CompoundStructure)
    /// - Decoupled Loadable Family Definitions with Tier 1 (Library / ADSK Catalog Bind + Type Duplicate)
    ///   and Tier 3 (Category- &amp; Hosting-correct parameterized .rfa with Shared Parameter GUIDs,
    ///   FreeFormElement solids, 2D GOST SymbolicCurves, and %LOCALAPPDATA%\bimmux\rfa-cache).
    /// Pure-managed helpers avoid RevitAPI types so they execute directly in headless xUnit tests.
    /// </summary>
    internal static partial class BimBuilder
    {
        // ------------------------------------------------------------------
        // Pure-managed helpers (unit-tested headlessly without RevitAPI.dll)
        // ------------------------------------------------------------------

        internal static List<Dictionary<string, object>> SortFamilyDefinitionsTopologically(
            List<Dictionary<string, object>> defs)
        {
            if (defs == null || defs.Count <= 1)
                return defs != null ? new List<Dictionary<string, object>>(defs) : new List<Dictionary<string, object>>();

            int n = defs.Count;
            var keyToIndex = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);
            for (int i = 0; i < n; i++)
            {
                var k = JsonCodec.GetString(defs[i], "key", string.Empty)?.Trim();
                if (!string.IsNullOrEmpty(k) && !keyToIndex.ContainsKey(k))
                    keyToIndex[k] = i;
            }

            var adj = new List<int>[n];
            var inDegree = new int[n];
            for (int i = 0; i < n; i++)
                adj[i] = new List<int>();

            for (int i = 0; i < n; i++)
            {
                if (defs[i] != null && defs[i].TryGetValue("depends_on", out var dObj) && dObj is IList<object> dList)
                {
                    foreach (var item in dList)
                    {
                        var depKey = Convert.ToString(item)?.Trim();
                        if (!string.IsNullOrEmpty(depKey) && keyToIndex.TryGetValue(depKey, out int depIdx) && depIdx != i)
                        {
                            if (!adj[depIdx].Contains(i))
                            {
                                adj[depIdx].Add(i);
                                inDegree[i]++;
                            }
                        }
                    }
                }
            }

            var ready = new SortedSet<int>();
            for (int i = 0; i < n; i++)
            {
                if (inDegree[i] == 0)
                    ready.Add(i);
            }

            var ordered = new List<Dictionary<string, object>>(n);
            var emitted = new bool[n];
            while (ready.Count > 0)
            {
                int idx = ready.Min;
                ready.Remove(idx);
                emitted[idx] = true;
                ordered.Add(defs[idx]);
                foreach (int next in adj[idx])
                {
                    inDegree[next]--;
                    if (inDegree[next] == 0)
                        ready.Add(next);
                }
            }

            if (ordered.Count < n)
            {
                for (int i = 0; i < n; i++)
                {
                    if (!emitted[i])
                        ordered.Add(defs[i]);
                }
            }

            return ordered;
        }

        internal static string ComputeFamilyDefinitionHash(Dictionary<string, object> def)
        {
            if (def == null)
                return string.Empty;

            var subset = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (var k in new[]
            {
                "key", "name", "category", "hosting", "shared", "work_plane_based",
                "always_vertical", "cut_with_voids_when_loaded", "parameters", "types",
                "symbols_2d", "parametric", "nested_instances", "connectors", "adaptive",
                "baked", "resolve", "depends_on"
            })
            {
                if (def.TryGetValue(k, out var val) && val != null)
                    subset[k] = val;
            }
            if (subset.ContainsKey("parametric") || subset.ContainsKey("nested_instances") || subset.ContainsKey("connectors") || subset.ContainsKey("adaptive"))
                subset["_compiler_version"] = HasVoidAcrossMaterials(def) ? "tier2-v9" : "tier2-v8";

            var canonical = ElementTracker.ComputeHashes(subset, includeAnnotationWriteParams: false);
            return canonical.FullHash;
        }

        internal static string ResolveRfaCachePath(string revitVersion, string defHash, string cacheRootOverride = null)
        {
            string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
            string shortHash = string.IsNullOrWhiteSpace(defHash)
                ? "default"
                : (defHash.Length > 24 ? defHash.Substring(0, 24) : defHash);

            string root = !string.IsNullOrWhiteSpace(cacheRootOverride)
                ? cacheRootOverride.Trim()
                : Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "bimmux",
                    "rfa-cache");

            return Path.Combine(root, ver, shortHash + ".rfa");
        }

        internal static string MapLayerFunctionName(string bimcraftFn, bool isExteriorSide)
        {
            string fn = (bimcraftFn ?? string.Empty).Trim().ToLowerInvariant();
            switch (fn)
            {
                case "structure":
                    return "Structure";
                case "substrate":
                    return "Substrate";
                case "thermal":
                case "thermalair":
                case "insulation":
                    return "ThermalAir";
                case "membrane":
                    return "Membrane";
                case "finish1":
                    return "Finish1";
                case "finish2":
                    return "Finish2";
                case "finish":
                    return isExteriorSide ? "Finish1" : "Finish2";
                default:
                    return "Structure";
            }
        }

        /// <summary>
        /// Maps BIMCraft's layer list (ordered exterior->interior / top->bottom) into Revit
        /// CompoundStructure exterior/interior shell counts based on the first-to-last core/structure span.
        /// </summary>
        internal static void ComputeCompoundShellCounts(
            IReadOnlyList<Dictionary<string, object>> layers,
            out int exteriorShellCount,
            out int interiorShellCount)
        {
            exteriorShellCount = 0;
            interiorShellCount = 0;
            if (layers == null || layers.Count <= 1)
                return;

            int firstCore = -1;
            int lastCore = -1;
            for (int i = 0; i < layers.Count; i++)
            {
                var l = layers[i];
                bool explicitCore = JsonCodec.GetBool(l, "is_core", false);
                bool hasExplicitCore = l != null && l.ContainsKey("is_core");
                string fn = (JsonCodec.GetString(l, "function", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                bool isCore = hasExplicitCore ? explicitCore : (fn == "structure");
                if (isCore)
                {
                    if (firstCore < 0) firstCore = i;
                    lastCore = i;
                }
            }

            if (firstCore < 0)
                return; // Keep all layers inside core when no structural/core layer was marked

            exteriorShellCount = firstCore;
            interiorShellCount = layers.Count - 1 - lastCore;
        }

        internal static string PlanFamilyResolutionTier(
            Dictionary<string, object> def,
            bool loadedInDoc,
            bool libraryFileExists,
            bool hasCachedRfa)
        {
            var resolve = JsonCodec.GetObject(def, "resolve");
            bool allowLibrary = true;
            bool allowParametric = true;
            bool allowBaked = true;

            if (resolve != null && resolve.TryGetValue("policy", out var pObj) && pObj is IList<object> pList && pList.Count > 0)
            {
                var policies = new HashSet<string>(pList.Select(x => (Convert.ToString(x) ?? string.Empty).Trim().ToLowerInvariant()));
                allowLibrary = policies.Contains("library");
                allowParametric = policies.Contains("parametric");
                allowBaked = policies.Contains("baked");
            }

            bool hasParametricSpec = HasParametricForms(def) || HasNestedInstances(def) || HasFamilyConnectors(def);
            bool hasAdaptive = HasAdaptiveSpec(def);

            if (allowLibrary)
            {
                if (loadedInDoc)
                    return "library_loaded";
                if (libraryFileExists)
                    return "library_file";
            }

            if (allowParametric || allowBaked)
            {
                if (hasCachedRfa)
                    return "cached_rfa";
                if (allowParametric && hasAdaptive)
                    return "compile_adaptive";
                if (allowParametric && hasParametricSpec)
                    return "compile_tier2";
                if (allowBaked)
                    return "compile_tier3";
            }

            return "unresolved";
        }

        internal static bool HasParametricForms(Dictionary<string, object> def)
        {
            var paramSpec = JsonCodec.GetObject(def, "parametric");
            return paramSpec != null &&
                   paramSpec.TryGetValue("forms", out var fObj) &&
                   fObj is IList<object> fList &&
                   fList.Count > 0;
        }

        internal static string MakeFamilySymbolLookupKey(string familyRef, string typeRef)
        {
            string f = (familyRef ?? string.Empty).Trim();
            string t = (typeRef ?? string.Empty).Trim();
            return string.IsNullOrEmpty(t) ? f : $"{f}|{t}";
        }

        // ------------------------------------------------------------------
        // Live Revit Pre-Pass 0: Compile missing Tier-2 / Tier-3 .rfa OUTSIDE any host Transaction/Group!
        // ------------------------------------------------------------------

        internal sealed class PrecompiledFamilyInfo
        {
            public string CachePath { get; set; }
            public string ResolvedTier { get; set; }
            public string Action { get; set; }
            public Dictionary<string, object> Tier2Report { get; set; }
        }

        /// <summary>
        /// Families a batched apply has already tried to compile and not loaded yet, by cache path. An entry without
        /// a file is a failed attempt: later calls of the same apply report it and do not try again. UI thread only.
        /// </summary>
        private static readonly Dictionary<string, PrecompiledFamilyInfo> CompiledInEarlierCall =
            new Dictionary<string, PrecompiledFamilyInfo>(StringComparer.OrdinalIgnoreCase);

        /// <summary>The failure reason of a family build report with the first Revit error or failed form behind it.</summary>
        internal static string DescribeFamilyFailure(Dictionary<string, object> report)
        {
            string reason = JsonCodec.GetString(report, "reason", "unknown");
            string detail = null;
            if (report != null && report.TryGetValue("errors", out var errs) && errs is IEnumerable<Dictionary<string, object>> errList)
                detail = errList.Select(e => JsonCodec.GetString(e, "message")).FirstOrDefault(m => !string.IsNullOrWhiteSpace(m));
            if (detail == null && report != null && report.TryGetValue("failed_forms", out var forms) && forms is System.Collections.IEnumerable formList && !(forms is string))
            {
                var first = formList.Cast<object>().FirstOrDefault();
                detail = first is Dictionary<string, object> fm ? JsonCodec.GetString(fm, "message") ?? JsonCodec.GetString(fm, "error") : first?.ToString();
            }
            return string.IsNullOrWhiteSpace(detail) ? reason : $"{reason}: {detail}";
        }

        /// <summary>
        /// Compiles any missing Tier-2 / Tier-3 `.rfa` files into `%LOCALAPPDATA%\bimmux\rfa-cache`
        /// strictly OUTSIDE any active Transaction or TransactionGroup on `b.Doc`.
        /// Revit's `Application.NewFamilyDocument` runs internal `PostLoadDocument.cpp` upgrade
        /// transactions that collide with an open host Transaction/UndoMgr if invoked inside a batch tx.
        /// </summary>
        internal static Dictionary<string, PrecompiledFamilyInfo> PrecompileFamilyDefinitionsOutsideTransaction(
            BimBuildContext b,
            Dictionary<string, object> ir,
            ApplyBatch batch = null)
        {
            var precompiled = new Dictionary<string, PrecompiledFamilyInfo>(StringComparer.OrdinalIgnoreCase);
            if (b?.Doc == null || ir == null)
                return precompiled;
            if (!ir.TryGetValue("family_definitions", out var famObj) || !(famObj is IList<object> rawFamList))
                return precompiled;

            var famDefs = rawFamList.OfType<Dictionary<string, object>>().ToList();
            string revitVer = b.Doc.Application?.VersionNumber ?? "2024";
            var compiledRfaPathsByKey = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

            // A new apply tries failed families again: the add-in or the templates may have changed.
            if (batch?.Resumed != true)
            {
                foreach (var failed in CompiledInEarlierCall.Keys.Where(p => !File.Exists(p)).ToList())
                    CompiledInEarlierCall.Remove(failed);
            }
            if (batch != null)
                batch.FamiliesTotal = batch.FamiliesPrepared = famDefs.Count;

            int triedInThisCall = 0;
            int famIndex = -1;
            foreach (var def in SortFamilyDefinitionsTopologically(famDefs))
            {
                famIndex++;
                string key = JsonCodec.GetString(def, "key", string.Empty) ?? string.Empty;
                if (batch?.FailedFamilies.Contains(key) == true)
                    continue;
                string rawName = JsonCodec.GetString(def, "name") ?? key;
                string famName = SanitizeFamilyName(rawName);
                string category = JsonCodec.GetString(def, "category", "OST_GenericModel") ?? "OST_GenericModel";
                string hosting = JsonCodec.GetString(def, "hosting", "level") ?? "level";
                var resolve = JsonCodec.GetObject(def, "resolve");
                string targetFamily = JsonCodec.GetString(resolve, "target_family");
                string libraryPath = ResolveLibraryFilePath(JsonCodec.GetString(resolve, "library_path"), b.BaseDir);

                string defHash = ComputeFamilyDefinitionHash(def);
                string cachePath = ResolveRfaCachePath(revitVer, defHash);
                string lookupFamName = !string.IsNullOrWhiteSpace(targetFamily) ? targetFamily.Trim() : famName;

                Family existingFam = FindLoadedFamilyByName(b.Doc, lookupFamName);
                bool hasLibraryFile = !string.IsNullOrEmpty(libraryPath) && File.Exists(libraryPath);
                bool hasCache = File.Exists(cachePath);

                // Native Family Protection (ARC-241) + Provenance Guard: never compile/overwrite an unowned
                // native Revit family under --families existing (default) or --families new — even when parametric.
                var precompileCandidates = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(rawName, famName, targetFamily, libraryPath);
                Family existingGenerated = FindExistingLoadedFamily(b.Doc, precompileCandidates);
                string existingHash = existingGenerated != null ? ElementTracker.TryRead(existingGenerated)?.ContentHash : null;
                bool existingIsOwned = existingGenerated != null && IsBimmuxOwnedFamily(b.Doc, existingGenerated);
                if (ShouldBlockFamilyOverwrite(def, existingGenerated != null, existingIsOwned, existingHash, b.FamilyPolicy, out _))
                    continue;

                if (hasCache)
                    compiledRfaPathsByKey[key] = cachePath;

                string tier = PlanFamilyResolutionTier(def, existingFam != null && !string.IsNullOrWhiteSpace(targetFamily), hasLibraryFile, hasCache);
                if (tier == "library_loaded" || tier == "library_file" || tier == "cached_rfa" || tier == "unresolved")
                {
                    if (hasLibraryFile && !compiledRfaPathsByKey.ContainsKey(key))
                        compiledRfaPathsByKey[key] = libraryPath;
                    // Compiled by an earlier call of this batched apply: keep its tier and report.
                    if (tier == "cached_rfa" && CompiledInEarlierCall.TryGetValue(cachePath, out var earlier))
                        precompiled[key] = earlier;
                    continue;
                }

                // Skip compilation if already loaded in doc with matching content hash (unless needed as nested child on disk)
                if (existingGenerated != null && DoesTrackedFamilyHashMatch(existingHash, defHash) && hasCache)
                    continue;

                if (batch?.Enabled == true && !hasCache && CompiledInEarlierCall.TryGetValue(cachePath, out var failedEarlier))
                {
                    precompiled[key] = failedEarlier;
                    continue;
                }

                if (batch?.ShouldStop(triedInThisCall) == true)
                {
                    batch.StopAt("families");
                    batch.FamiliesPrepared = famIndex;
                    break;
                }

                try
                {
                    if (tier == "compile_adaptive")
                    {
                        var rfa = CompileAdaptiveFamilyRfa(b, def, famName, cachePath, out var adpReport);
                        if (!string.IsNullOrEmpty(rfa) && File.Exists(rfa))
                        {
                            compiledRfaPathsByKey[key] = rfa;
                            precompiled[key] = new PrecompiledFamilyInfo
                            {
                                CachePath = rfa,
                                ResolvedTier = "tier2_adaptive",
                                Action = "compiled_adaptive",
                                Tier2Report = adpReport
                            };
                        }
                        else
                        {
                            string failReason = JsonCodec.GetString(adpReport, "reason", "unknown");
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier2_adaptive",
                                ["severity"] = "warning",
                                ["sync_key"] = key,
                                ["message"] = $"Adaptive compilation failed for '{famName}' ({failReason}); falling back to Tier-3 baked .rfa."
                            });
                            var fbRfa = CompileTier3FamilyRfa(b, def, famName, category, hosting, cachePath);
                            if (!string.IsNullOrEmpty(fbRfa)) compiledRfaPathsByKey[key] = fbRfa;
                            precompiled[key] = new PrecompiledFamilyInfo
                            {
                                CachePath = fbRfa,
                                ResolvedTier = "tier3_fallback_from_adaptive",
                                Action = "compiled_tier3_fallback",
                                Tier2Report = adpReport
                            };
                        }
                    }
                    else if (tier == "compile_tier2")
                    {
                        var rfa = CompileTier2FamilyRfa(b, def, famName, category, hosting, cachePath, out var tier2Report, compiledRfaPathsByKey);
                        if (!string.IsNullOrEmpty(rfa) && File.Exists(rfa))
                        {
                            compiledRfaPathsByKey[key] = rfa;
                            precompiled[key] = new PrecompiledFamilyInfo
                            {
                                CachePath = rfa,
                                ResolvedTier = "tier2_parametric",
                                Action = "compiled_tier2",
                                Tier2Report = tier2Report
                            };
                        }
                        else
                        {
                            string failReason = DescribeFamilyFailure(tier2Report);
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier2_flex_gate",
                                ["severity"] = "warning",
                                ["sync_key"] = key,
                                ["message"] = $"Tier-2 parametric compilation/flex failed for '{famName}' ({failReason}); falling back to Tier-3 baked .rfa."
                            });
                            var fbRfa = CompileTier3FamilyRfa(b, def, famName, category, hosting, cachePath);
                            if (!string.IsNullOrEmpty(fbRfa)) compiledRfaPathsByKey[key] = fbRfa;
                            precompiled[key] = new PrecompiledFamilyInfo
                            {
                                CachePath = fbRfa,
                                ResolvedTier = "tier3_fallback_from_tier2",
                                Action = "compiled_tier3_fallback",
                                Tier2Report = tier2Report
                            };
                        }
                    }
                    else if (tier == "compile_tier3")
                    {
                        var rfa = CompileTier3FamilyRfa(b, def, famName, category, hosting, cachePath);
                        if (!string.IsNullOrEmpty(rfa)) compiledRfaPathsByKey[key] = rfa;
                        precompiled[key] = new PrecompiledFamilyInfo
                        {
                            CachePath = rfa,
                            ResolvedTier = "tier3_baked",
                            Action = "compiled_tier3"
                        };
                    }
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "pass0_precompile",
                        ["severity"] = "error",
                        ["sync_key"] = key,
                        ["message"] = $"Failed precompiling family_definition '{key}': {ex.Message}"
                    });
                    precompiled[key] = new PrecompiledFamilyInfo
                    {
                        ResolvedTier = "failed",
                        Action = "failed",
                        Tier2Report = new Dictionary<string, object>(StringComparer.Ordinal) { ["reason"] = ex.Message }
                    };
                }

                // A failed attempt is work too: otherwise a call full of failures never spends its budget.
                triedInThisCall++;
                if (batch?.Enabled == true && precompiled.TryGetValue(key, out var info))
                    CompiledInEarlierCall[cachePath] = info;
            }

            return precompiled;
        }

        // ------------------------------------------------------------------
        // Live Revit Pass 0a: Materials & Compound System Family Types
        // ------------------------------------------------------------------

        internal static Dictionary<string, object> ApplyPass0Definitions(
            BimBuildContext b,
            Dictionary<string, object> ir,
            string sourceId,
            Dictionary<string, PrecompiledFamilyInfo> precompiled = null,
            ApplyBatch batch = null)
        {
            int matsCreated = 0;
            int sysTypesCreated = 0;
            int sysTypesUpdated = 0;
            var updatedOwnedTypes = new List<object>();
            var familyResults = new List<object>();

            // 1. Materials
            if (ir.TryGetValue("materials", out var matsObj) && matsObj is IList<object> matsList)
            {
                foreach (var item in matsList)
                {
                    if (item is Dictionary<string, object> matDef)
                    {
                        if (EnsureProjectMaterial(b, matDef))
                            matsCreated++;
                    }
                }
            }

            // 2. Compound & Curtain System Family Types (WallType, FloorType, RoofType, CeilingType, ToposolidType, MullionType, PanelType)
            if (ir.TryGetValue("system_types", out var sysObj) && sysObj is IList<object> sysList)
            {
                var sysDefs = sysList.OfType<Dictionary<string, object>>().ToList();
                var irPanelThicknessByName = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
                foreach (var sd in sysDefs)
                {
                    string sdKind = (JsonCodec.GetString(sd, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                    string sdName = JsonCodec.GetString(sd, "name")?.Trim();
                    if (sdKind == "curtain_panel" && !string.IsNullOrEmpty(sdName))
                    {
                        double? th = CurtainTypeDiffHelper.TryReadOptionalDouble(sd, "thickness_mm");
                        if (th.HasValue)
                            irPanelThicknessByName[sdName] = th.Value;
                    }
                }

                foreach (var sysDef in sysDefs.OrderBy(SystemTypeOrder))
                {
                    var outcome = EnsureSystemFamilyType(b, sysDef, irPanelThicknessByName, out var updatedChanges);
                    if (outcome == SystemTypeEnsureOutcome.Created)
                    {
                        sysTypesCreated++;
                    }
                    else if (outcome == SystemTypeEnsureOutcome.Updated)
                    {
                        sysTypesUpdated++;
                        string kind = (JsonCodec.GetString(sysDef, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                        string name = JsonCodec.GetString(sysDef, "name")?.Trim() ?? string.Empty;
                        var changes = updatedChanges ?? new List<string>();
                        System.Diagnostics.Debug.WriteLine(
                            $"[bimmux] updated_owned_type {kind} '{name}': {string.Join("; ", changes)}");
                        updatedOwnedTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["action"] = "updated_owned_type",
                            ["kind"] = kind,
                            ["name"] = name,
                            ["changes"] = changes.Cast<object>().ToList()
                        });
                    }
                }
            }

            // 3. Decoupled Loadable Family Definitions (post-order DAG)
            if (ir.TryGetValue("family_definitions", out var famObj) && famObj is IList<object> rawFamList)
            {
                var famDefs = rawFamList.OfType<Dictionary<string, object>>().ToList();
                int loadedInThisCall = 0;
                foreach (var famDef in SortFamilyDefinitionsTopologically(famDefs))
                {
                    string key = JsonCodec.GetString(famDef, "key", string.Empty) ?? string.Empty;
                    if (batch?.FailedFamilies.Contains(key) == true)
                    {
                        batch.FamiliesDone++;
                        continue;
                    }
                    if (batch?.ShouldStop(loadedInThisCall) == true)
                    {
                        batch.StopAt("definitions");
                        break;
                    }
                    if (batch != null)
                        batch.FamiliesDone++;
                    var res = ApplyFamilyDefinition(b, famDef, sourceId, precompiled);
                    familyResults.Add(res);
                    string action = JsonCodec.GetString(res, "action", string.Empty);
                    if (action == "failed")
                        batch?.FailedFamilies.Add(key);
                    if (action != "noop" && action != "bound_library" && action != "reuse_native" && action != "blocked_native")
                        loadedInThisCall++;
                    if (precompiled != null && precompiled.TryGetValue(key, out var info) && !string.IsNullOrEmpty(info.CachePath))
                        CompiledInEarlierCall.Remove(info.CachePath);
                }
            }

            var summary = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["materials_created"] = matsCreated,
                ["system_types_created"] = sysTypesCreated,
                ["families"] = familyResults
            };
            if (sysTypesUpdated > 0)
            {
                summary["system_types_updated"] = sysTypesUpdated;
                summary["updated_owned_types"] = updatedOwnedTypes;
            }
            return summary;
        }

        internal const string FamilyTrackKeyPrefix = "family_def:";

        private static bool EnsureProjectMaterial(BimBuildContext b, Dictionary<string, object> matDef)
        {
            string name = JsonCodec.GetString(matDef, "name")?.Trim();
            if (string.IsNullOrEmpty(name))
                return false;

            if (b.MaterialsByName.ContainsKey(name))
                return false;

            try
            {
                var matId = Material.Create(b.Doc, name);
                if (matId != null && matId != ElementId.InvalidElementId && b.Doc.GetElement(matId) is Material mat)
                {
                    if (matDef.TryGetValue("color_rgb", out var rgbObj) && rgbObj is IList<object> rgb && rgb.Count == 3)
                    {
                        try
                        {
                            mat.Color = new Color(
                                Convert.ToByte(rgb[0]),
                                Convert.ToByte(rgb[1]),
                                Convert.ToByte(rgb[2]));
                        }
                        catch { }
                    }

                    if (matDef.TryGetValue("transparency", out var trObj) && trObj != null)
                    {
                        try
                        {
                            int tr = Math.Max(0, Math.Min(100, Convert.ToInt32(trObj)));
                            mat.Transparency = tr;
                        }
                        catch { }
                    }

                    b.MaterialsByName[name] = mat;
                    return true;
                }
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "pass0_materials",
                    ["severity"] = "warning",
                    ["message"] = $"Failed creating material '{name}': {ex.Message}"
                });
            }

            return false;
        }

        private static CompoundSystemTypeSnapshot ReadCompoundSystemTypeSnapshot(
            Document doc,
            string kind,
            HostObjAttributes existingType)
        {
            var snap = new CompoundSystemTypeSnapshot
            {
                Kind = kind,
                TypeName = existingType.Name
            };
            if (existingType is WallType wt && wt.Kind != WallKind.Basic)
            {
                snap.IsIncompatibleWallKind = true;
                return snap;
            }

            var cs = existingType.GetCompoundStructure();
            if (cs != null)
            {
                snap.TotalThicknessMm = cs.GetWidth() * 304.8;
                snap.LayerCount = cs.LayerCount;
                var layers = cs.GetLayers();
                if (layers != null)
                {
                    foreach (var layer in layers)
                    {
                        snap.LayerThicknessesMm.Add(layer.Width * 304.8);
                        string matName = null;
                        try
                        {
                            if (layer.MaterialId != null && layer.MaterialId != ElementId.InvalidElementId)
                                matName = (doc.GetElement(layer.MaterialId) as Material)?.Name;
                        }
                        catch { }
                        snap.LayerMaterials.Add(matName);
                    }
                }
            }
            else if (existingType is WallType basicWt && basicWt.Width > 1e-6)
            {
                snap.TotalThicknessMm = basicWt.Width * 304.8;
            }

            return snap;
        }

        private static List<Dictionary<string, object>> ExtractDesiredCompoundLayers(Dictionary<string, object> sysDef)
        {
            var layersList = new List<Dictionary<string, object>>();
            if (sysDef.TryGetValue("layers", out var lObj) && lObj is IList<object> rawLayers)
            {
                foreach (var item in rawLayers)
                {
                    if (item is Dictionary<string, object> ld)
                        layersList.Add(ld);
                }
            }

            if (layersList.Count == 0 && sysDef.TryGetValue("thickness_mm", out var thObj) && thObj != null)
            {
                double thMm = Convert.ToDouble(thObj);
                if (thMm > 0.1)
                {
                    var singleLayer = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["function"] = "structure",
                        ["thickness_mm"] = thMm,
                        ["is_core"] = true
                    };
                    string matName = JsonCodec.GetString(sysDef, "material");
                    if (!string.IsNullOrWhiteSpace(matName))
                        singleLayer["material"] = matName.Trim();
                    layersList.Add(singleLayer);
                }
            }

            return layersList;
        }

        private static SystemTypeEnsureOutcome EnsureSystemFamilyType(
            BimBuildContext b,
            Dictionary<string, object> sysDef,
            Dictionary<string, double> irPanelThicknessByName,
            out List<string> updatedChanges)
        {
            updatedChanges = null;
            string kind = (JsonCodec.GetString(sysDef, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            string name = JsonCodec.GetString(sysDef, "name")?.Trim();
            if (string.IsNullOrEmpty(kind) || string.IsNullOrEmpty(name))
                return SystemTypeEnsureOutcome.Unchanged;

            if (kind == "mullion")
                return EnsureMullionType(b, sysDef, name, out updatedChanges);
            if (kind == "curtain_panel")
                return EnsureCurtainPanelType(b, sysDef, name, out updatedChanges);
            if (kind == "railing")
                return EnsureRailingSystemType(b, sysDef, name)
                    ? SystemTypeEnsureOutcome.Created
                    : SystemTypeEnsureOutcome.Unchanged;
            if (kind == "wall" && JsonCodec.FindObject(sysDef, "curtain") is Dictionary<string, object> curtainDef)
                return EnsureCurtainWallType(b, curtainDef, name, irPanelThicknessByName, out updatedChanges);

            HostObjAttributes existingType = null;
            HostObjAttributes baseType = null;
            if (kind == "wall")
            {
                existingType = b.WallTypes.FirstOrDefault(t => string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase));
                baseType = b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic);
            }
            else if (kind == "floor")
            {
                existingType = b.FloorTypes.FirstOrDefault(t => string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase));
                baseType = b.FloorTypes.FirstOrDefault(t => t.GetCompoundStructure() != null);
            }
            else if (kind == "roof")
            {
                existingType = b.RoofTypes.FirstOrDefault(t => string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase));
                baseType = b.RoofTypes.FirstOrDefault(t => t.GetCompoundStructure() != null);
            }
            else if (kind == "ceiling")
            {
                existingType = b.CeilingTypes.FirstOrDefault(t => string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase));
                baseType = b.CeilingTypes.FirstOrDefault(t => t.GetCompoundStructure() != null);
            }
            else if (kind == "toposolid")
            {
                existingType = b.ToposolidTypes.FirstOrDefault(t => string.Equals(t.Name, name, StringComparison.OrdinalIgnoreCase));
                baseType = b.ToposolidTypes.FirstOrDefault(t => t.GetCompoundStructure() != null);
            }
            else
            {
                return SystemTypeEnsureOutcome.Unchanged;
            }

            if (existingType != null)
            {
                bool isOwned = IsBimmuxOwnedElementType(existingType);
                var actual = ReadCompoundSystemTypeSnapshot(b.Doc, kind, existingType);
                var eval = CurtainTypeDiffHelper.EvaluateCompoundSystemType(kind, name, actual, sysDef, isOwned);
                if (eval.Action == ExistingTypeAction.WarnUnownedDiffers && eval.Warning != null)
                {
                    b.Warnings.Add(eval.Warning);
                    return SystemTypeEnsureOutcome.Unchanged;
                }
                if (eval.Action == ExistingTypeAction.UpdateOwnedInPlace)
                {
                    var desiredLayers = ExtractDesiredCompoundLayers(sysDef);
                    if (desiredLayers.Count > 0 && ApplyCompoundStructureLayers(b, existingType, desiredLayers, name))
                    {
                        updatedChanges = eval.Differences;
                        return SystemTypeEnsureOutcome.Updated;
                    }
                }
                return SystemTypeEnsureOutcome.Unchanged;
            }

            if (baseType == null)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "pass0_system_types",
                    ["severity"] = "warning",
                    ["message"] = $"No compound base {kind} type found in template to duplicate '{name}'."
                });
                return SystemTypeEnsureOutcome.Unchanged;
            }

            try
            {
                var dupElem = baseType.Duplicate(name) as HostObjAttributes;
                if (dupElem == null)
                    return SystemTypeEnsureOutcome.Unchanged;

                var layersList = ExtractDesiredCompoundLayers(sysDef);
                if (layersList.Count > 0)
                    ApplyCompoundStructureLayers(b, dupElem, layersList, name);

                MarkBimmuxOwnedElementType(dupElem);

                if (dupElem is WallType wt) b.WallTypes.Add(wt);
                else if (dupElem is FloorType ft) b.FloorTypes.Add(ft);
                else if (dupElem is RoofType rt) b.RoofTypes.Add(rt);
                else if (dupElem is CeilingType ct) b.CeilingTypes.Add(ct);
                else if (dupElem is ToposolidType tt) b.ToposolidTypes.Add(tt);

                return SystemTypeEnsureOutcome.Created;
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "pass0_system_types",
                    ["severity"] = "warning",
                    ["message"] = $"Failed creating {kind} system type '{name}': {ex.Message}"
                });
                return SystemTypeEnsureOutcome.Unchanged;
            }
        }

        /// <summary>
        /// Pure-managed fallback picker for a variable layer index when a toposolid compound structure
        /// needs a variable layer and none was explicitly marked. Prefers the last non-membrane core layer,
        /// falling back to the last non-membrane layer.
        /// </summary>
        internal static int PickFallbackVariableLayerIndex(IReadOnlyList<Dictionary<string, object>> layers)
        {
            if (layers == null || layers.Count == 0)
                return -1;

            ComputeCompoundShellCounts(layers, out int extShell, out int intShell);
            int firstCore = extShell;
            int lastCore = layers.Count - 1 - intShell;

            bool IsNonMembrane(int idx)
            {
                string fn = MapLayerFunctionName(JsonCodec.GetString(layers[idx], "function", "structure"), idx < extShell);
                return !string.Equals(fn, "Membrane", StringComparison.Ordinal);
            }

            for (int i = Math.Min(lastCore, layers.Count - 1); i >= Math.Max(0, firstCore); i--)
            {
                if (IsNonMembrane(i))
                    return i;
            }

            for (int i = layers.Count - 1; i >= 0; i--)
            {
                if (IsNonMembrane(i))
                    return i;
            }

            return -1;
        }

        private static bool ApplyCompoundStructureLayers(
            BimBuildContext b,
            HostObjAttributes hostType,
            List<Dictionary<string, object>> layersList,
            string typeName,
            string syncKey = null)
        {
            var cs = hostType.GetCompoundStructure();
            if (cs == null)
                return false;

            ComputeCompoundShellCounts(layersList, out int extShell, out int intShell);

            var revitLayers = new List<CompoundStructureLayer>(layersList.Count);
            int variableIdx = -1;

            for (int i = 0; i < layersList.Count; i++)
            {
                var l = layersList[i];
                bool isExteriorSide = i < extShell;
                string fnName = MapLayerFunctionName(JsonCodec.GetString(l, "function", "structure"), isExteriorSide);
                var fnEnum = MaterialFunctionAssignment.Structure;
                if (fnName == "Substrate") fnEnum = MaterialFunctionAssignment.Substrate;
                else if (fnName == "ThermalAir") fnEnum = MaterialFunctionAssignment.Insulation;
                else if (fnName == "Membrane") fnEnum = MaterialFunctionAssignment.Membrane;
                else if (fnName == "Finish1") fnEnum = MaterialFunctionAssignment.Finish1;
                else if (fnName == "Finish2") fnEnum = MaterialFunctionAssignment.Finish2;

                double thickMm = GetDouble(l, "thickness_mm", 0.0);
                double widthFt = fnEnum == MaterialFunctionAssignment.Membrane
                    ? 0.0
                    : Math.Max(thickMm / 304.8, 0.001 / 304.8);

                string matName = JsonCodec.GetString(l, "material");
                ElementId matId = ElementId.InvalidElementId;
                if (!string.IsNullOrWhiteSpace(matName) && b.MaterialsByName.TryGetValue(matName.Trim(), out var foundMat))
                    matId = foundMat.Id;

                revitLayers.Add(new CompoundStructureLayer(widthFt, fnEnum, matId));

                if (JsonCodec.GetBool(l, "variable", false) && variableIdx < 0)
                    variableIdx = i;
            }

            cs.SetLayers(revitLayers);
            if (extShell + intShell < revitLayers.Count)
            {
                if (extShell > 0)
                    cs.SetNumberOfShellLayers(ShellLayerType.Exterior, extShell);
                if (intShell > 0)
                    cs.SetNumberOfShellLayers(ShellLayerType.Interior, intShell);
            }
            if (variableIdx >= 0 && !(hostType is WallType) && cs.CanLayerBeVariable(variableIdx))
            {
                try { cs.VariableLayerIndex = variableIdx; } catch { }
            }

            bool valid = cs.IsValid(b.Doc, out var errMap, out _);
            if (!valid && hostType is ToposolidType && variableIdx < 0)
            {
                int fallbackVar = PickFallbackVariableLayerIndex(layersList);
                if (fallbackVar >= 0 && cs.CanLayerBeVariable(fallbackVar))
                {
                    try
                    {
                        cs.VariableLayerIndex = fallbackVar;
                        valid = cs.IsValid(b.Doc, out errMap, out _);
                    }
                    catch { }
                }
            }

            if (valid)
            {
                try
                {
                    hostType.SetCompoundStructure(cs);
                    return true;
                }
                catch (Exception ex)
                {
                    var warn = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = string.IsNullOrEmpty(syncKey) ? "pass0_system_types" : "own_types",
                        ["severity"] = "warning",
                        ["message"] = $"Revit rejected CompoundStructure for '{typeName}' ({ex.Message}); keeping base layers."
                    };
                    if (!string.IsNullOrEmpty(syncKey))
                        warn["sync_key"] = syncKey;
                    b.Warnings.Add(warn);
                    return false;
                }
            }

            string errDetail = (errMap != null && errMap.Count > 0)
                ? string.Join(", ", errMap.Select(kv => $"layer {kv.Key}: {kv.Value}"))
                : "0 issues";
            var valWarn = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = string.IsNullOrEmpty(syncKey) ? "pass0_system_types" : "own_types",
                ["severity"] = "warning",
                ["message"] = $"CompoundStructure validation failed for '{typeName}' ({errDetail}); keeping base layers."
            };
            if (!string.IsNullOrEmpty(syncKey))
                valWarn["sync_key"] = syncKey;
            b.Warnings.Add(valWarn);
            return false;
        }

        // ------------------------------------------------------------------
        // Live Revit Pass 0b: Family Definitions (Tier 1 Library + Tier 3 .rfa)
        // ------------------------------------------------------------------

        private static Dictionary<string, object> ApplyFamilyDefinition(
            BimBuildContext b,
            Dictionary<string, object> def,
            string sourceId,
            Dictionary<string, PrecompiledFamilyInfo> precompiled = null)
        {
            string key = JsonCodec.GetString(def, "key", string.Empty) ?? string.Empty;
            string rawName = JsonCodec.GetString(def, "name") ?? key;
            string famName = SanitizeFamilyName(rawName);
            string category = JsonCodec.GetString(def, "category", "OST_GenericModel") ?? "OST_GenericModel";
            string hosting = JsonCodec.GetString(def, "hosting", "level") ?? "level";
            bool overwriteTypeParams = JsonCodec.GetBool(def, "overwrite_type_params", false);
            var resolve = JsonCodec.GetObject(def, "resolve");
            string targetFamily = JsonCodec.GetString(resolve, "target_family");
            string libraryPath = ResolveLibraryFilePath(JsonCodec.GetString(resolve, "library_path"), b.BaseDir);

            string defHash = ComputeFamilyDefinitionHash(def);
            string revitVer = b.Doc?.Application?.VersionNumber ?? "2024";
            string cachePath = ResolveRfaCachePath(revitVer, defHash);

            string lookupFamName = !string.IsNullOrWhiteSpace(targetFamily) ? targetFamily.Trim() : famName;
            Family existingFam = FindLoadedFamilyByName(b.Doc, lookupFamName);
            bool hasLibraryFile = !string.IsNullOrEmpty(libraryPath) && File.Exists(libraryPath);
            bool hasCache = File.Exists(cachePath);

            string tier = PlanFamilyResolutionTier(def, existingFam != null && !string.IsNullOrWhiteSpace(targetFamily), hasLibraryFile, hasCache);

            try
            {
                Family activeFamily = null;
                string action = "noop";

                // TIER 1 (loaded): Library / ADSK Catalog Bind already loaded via explicit resolve.target_family
                if (tier == "library_loaded" && existingFam != null)
                {
                    activeFamily = existingFam;
                    action = "bound_library";
                    b.RegisterFamilySymbols(activeFamily);
                    EnsureLibraryFamilyTypesAndRegister(b, key, activeFamily, def, resolve, overwriteTypeParams);
                    return new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = key,
                        ["family_name"] = activeFamily.Name,
                        ["tier"] = "tier1_library",
                        ["action"] = action,
                        ["hash"] = defHash
                    };
                }

                // Native Family Protection (ARC-241): evaluate existing loaded family BEFORE any library_file load
                // or Tier-2/Tier-3 compile/reload, checking raw name, sanitized name, target_family, and library .rfa stem.
                // Unowned native families are never overwritten by default even when incoming family_definition is parametric.
                var candidateNames = NativeFamilyPolicyHelper.CollectCandidateFamilyNames(rawName, famName, targetFamily, libraryPath);
                Family existingGenerated = FindExistingLoadedFamily(b.Doc, candidateNames);
                if (existingGenerated != null)
                {
                    var trackedFam = ElementTracker.TryRead(existingGenerated);
                    string storedHash = trackedFam?.ContentHash;
                    bool isOwned = IsBimmuxOwnedFamily(b.Doc, existingGenerated);
                    var policyDecision = NativeFamilyPolicyHelper.EvaluateFamilyPolicy(
                        b.FamilyPolicy,
                        existingFamilyLoaded: true,
                        existingIsBimmuxOwned: isOwned,
                        def: def,
                        existingTrackedHash: storedHash);

                    if (policyDecision.Action == NativeFamilyPolicyHelper.ActionBlockedNative)
                    {
                        var allBlockedNames = new List<string>(candidateNames) { existingGenerated.Name };
                        b.RecordBlockedFamily(key, allBlockedNames);
                        b.Warnings.Add(NativeFamilyPolicyHelper.BuildNativeCollisionWarning(key, existingGenerated.Name));
                        return new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["key"] = key,
                            ["family_name"] = existingGenerated.Name,
                            ["tier"] = "native_blocked",
                            ["action"] = NativeFamilyPolicyHelper.ActionBlockedNative,
                            ["hash"] = defHash
                        };
                    }

                    if (policyDecision.Action == NativeFamilyPolicyHelper.ActionReuseNative)
                    {
                        if (string.Equals(policyDecision.WarningCode, NativeFamilyPolicyHelper.CodeProvenanceGuardPreserved, StringComparison.Ordinal))
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "provenance_guard",
                                ["severity"] = "warning",
                                ["code"] = NativeFamilyPolicyHelper.CodeProvenanceGuardPreserved,
                                ["sync_key"] = key,
                                ["message"] = $"{policyDecision.Reason} Preserving loaded native Revit family '{existingGenerated.Name}'."
                            });
                        }

                        double docUnitsToMm = b.Ctx.ToFeet(1.0) * 304.8;
                        string firstTypeName = ExtractFirstIrFamilyTypeName(def);
                        var existingBounds = TryReadRevitFamilyBoundsMm(b.Doc, existingGenerated, firstTypeName);
                        var incomingBounds = NativeFamilyPolicyHelper.TryExtractIncomingFamilyBoundsMm(def, docUnitsToMm);
                        var diff = NativeFamilyPolicyHelper.CompareFamilyBounds(existingBounds, incomingBounds);
                        if (diff != null && diff.ExceedsTolerance)
                        {
                            b.Warnings.Add(NativeFamilyPolicyHelper.BuildGeometryDiffWarning(key, existingGenerated.Name, diff));
                        }

                        b.RegisterFamilySymbols(existingGenerated);
                        RegisterFamilyTypesByDef(b, key, existingGenerated, def);
                        var reuseRes = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["key"] = key,
                            ["family_name"] = existingGenerated.Name,
                            ["tier"] = "native_reused",
                            ["action"] = NativeFamilyPolicyHelper.ActionReuseNative,
                            ["hash"] = defHash
                        };
                        if (diff != null)
                            reuseRes["bbox_diff_mm"] = diff.ToDictionary();
                        return reuseRes;
                    }

                    if (policyDecision.WarnOnReplace)
                    {
                        b.Warnings.Add(NativeFamilyPolicyHelper.BuildNativeReplaceWarning(key, existingGenerated.Name, isPlan: false));
                    }
                    else if (trackedFam != null && DoesTrackedFamilyHashMatch(storedHash, defHash))
                    {
                        b.RegisterFamilySymbols(existingGenerated);
                        RegisterFamilyTypesByDef(b, key, existingGenerated, def);
                        return new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["key"] = key,
                            ["family_name"] = existingGenerated.Name,
                            ["tier"] = HasAdaptiveSpec(def) ? "tier2_adaptive_cached_doc" : (HasParametricForms(def) ? "tier2_cached_doc" : "tier3_cached_doc"),
                            ["action"] = "noop",
                            ["hash"] = defHash
                        };
                    }
                }

                // TIER 1 (disk file): load studio library .rfa from disk when no unowned native family blocked it
                if (tier == "library_file" && hasLibraryFile)
                {
                    b.Doc.LoadFamily(libraryPath, new BimmuxFamilyLoadOptions(overwriteTypeParams), out activeFamily);
                    if (activeFamily == null)
                        activeFamily = FindLoadedFamilyByName(b.Doc, Path.GetFileNameWithoutExtension(libraryPath));
                    if (activeFamily != null)
                    {
                        b.RegisterFamilySymbols(activeFamily);
                        EnsureLibraryFamilyTypesAndRegister(b, key, activeFamily, def, resolve, overwriteTypeParams);
                        return new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["key"] = key,
                            ["family_name"] = activeFamily.Name,
                            ["tier"] = "tier1_library",
                            ["action"] = "loaded_library",
                            ["hash"] = defHash
                        };
                    }
                }

                string rfaToLoad = null;
                string resolvedTier = "tier3_baked";
                Dictionary<string, object> tier2Report = null;

                if (precompiled != null && precompiled.TryGetValue(key, out var preInfo) &&
                    !string.IsNullOrEmpty(preInfo.CachePath) && File.Exists(preInfo.CachePath))
                {
                    rfaToLoad = preInfo.CachePath;
                    action = preInfo.Action;
                    resolvedTier = preInfo.ResolvedTier;
                    tier2Report = preInfo.Tier2Report;
                }
                else if (hasCache)
                {
                    rfaToLoad = cachePath;
                    action = "loaded_cache";
                    resolvedTier = HasParametricForms(def) ? "tier2_cached_disk" : "tier3_cached_disk";
                }
                else if (precompiled != null && precompiled.TryGetValue(key, out var failedInfo))
                {
                    // Already tried outside the transaction and failed: report it, do not compile the same family twice.
                    tier2Report = failedInfo.Tier2Report;
                }
                else
                {
                    // Fallback safety: if called directly without precompilation, pause active host transaction before NewFamilyDocument
                    void CompilePaused()
                    {
                        if (tier == "compile_tier2")
                        {
                            rfaToLoad = CompileTier2FamilyRfa(b, def, famName, category, hosting, cachePath, out tier2Report);
                            if (!string.IsNullOrEmpty(rfaToLoad) && File.Exists(rfaToLoad))
                            {
                                action = "compiled_tier2";
                                resolvedTier = "tier2_parametric";
                            }
                            else
                            {
                                string failReason = DescribeFamilyFailure(tier2Report);
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier2_flex_gate",
                                    ["severity"] = "warning",
                                    ["sync_key"] = key,
                                    ["message"] = $"Tier-2 parametric compilation/flex failed for '{famName}' ({failReason}); falling back to Tier-3 baked .rfa."
                                });
                                rfaToLoad = CompileTier3FamilyRfa(b, def, famName, category, hosting, cachePath);
                                action = "compiled_tier3_fallback";
                                resolvedTier = "tier3_fallback_from_tier2";
                            }
                        }
                        else
                        {
                            rfaToLoad = CompileTier3FamilyRfa(b, def, famName, category, hosting, cachePath);
                            action = "compiled_tier3";
                            resolvedTier = "tier3_baked";
                        }
                    }

                    if (b.TxContext != null)
                        b.TxContext.RunOutsideTransaction(() => { CompilePaused(); return true; });
                    else
                        CompilePaused();
                }

                if (string.IsNullOrEmpty(rfaToLoad) || !File.Exists(rfaToLoad))
                {
                    string failReason = JsonCodec.GetString(tier2Report, "reason");
                    string msg = string.IsNullOrWhiteSpace(failReason)
                        ? $"Failed compiling family '{famName}' ({key}) — zero solids produced or no .rft template found for category '{category}' / hosting '{hosting}'."
                        : $"Failed compiling family '{famName}' ({key}): {failReason}.";
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "pass0_families",
                        ["severity"] = "error",
                        ["code"] = "FAMILY_BUILD_FAILED",
                        ["sync_key"] = key,
                        ["message"] = msg
                    });
                    var failRes = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["key"] = key,
                        ["family_name"] = famName,
                        ["tier"] = "failed",
                        ["action"] = "failed",
                        ["message"] = msg
                    };
                    if (tier2Report != null)
                        failRes["tier2"] = tier2Report;
                    return failRes;
                }

                // Load with sanitized family name by copying cache entry to temp <famName>.rfa so Revit uses famName
                string loadTempDir = Path.Combine(Path.GetTempPath(), "bimmux_load_" + Guid.NewGuid().ToString("N"));
                Directory.CreateDirectory(loadTempDir);
                string namedRfaPath = Path.Combine(loadTempDir, famName + ".rfa");
                try
                {
                    File.Copy(rfaToLoad, namedRfaPath, overwrite: true);
                    b.Doc.LoadFamily(namedRfaPath, new BimmuxFamilyLoadOptions(overwriteTypeParams), out activeFamily);
                }
                finally
                {
                    try { Directory.Delete(loadTempDir, recursive: true); } catch { }
                }

                if (activeFamily == null)
                    activeFamily = FindLoadedFamilyByName(b.Doc, famName);

                if (activeFamily == null)
                    throw new InvalidOperationException($"Revit failed loading compiled family '{famName}'.");

                // Two-phase lossless reload: LoadFamily(..., overwriteParameterValues=false) preserved coordinator
                // parameters (Type Comments, Fire Rating, Keynote, Cost); now selectively sync IR-owned type params.
                SyncIrOwnedTypeParametersOnLoadedFamily(b, activeFamily, def, key);

                // Tag hash with tier prefix and record explicit bimmux ownership provenance (BimmuxOwnershipSchema)
                string hashPrefix = (resolvedTier != null && resolvedTier.StartsWith("tier3", StringComparison.OrdinalIgnoreCase))
                    ? "tier3:"
                    : "tier2:";
                ElementTracker.Write(activeFamily, FamilyTrackKeyPrefix + key, sourceId, hashPrefix + defHash, ElementTracker.OriginOwnerBimmuxCreated);
                MarkBimmuxOwnedFamilySymbols(b.Doc, activeFamily);
                b.RegisterFamilySymbols(activeFamily);
                RegisterFamilyTypesByDef(b, key, activeFamily, def);

                var res = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["key"] = key,
                    ["family_name"] = activeFamily.Name,
                    ["tier"] = resolvedTier,
                    ["action"] = action,
                    ["hash"] = defHash
                };
                if (tier2Report != null)
                    res["tier2"] = tier2Report;
                return res;
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "pass0_families",
                    ["severity"] = "error",
                    ["sync_key"] = key,
                    ["message"] = $"Failed syncing family_definition '{key}': {ex.Message}"
                });
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["key"] = key,
                    ["family_name"] = famName,
                    ["tier"] = "error",
                    ["action"] = "failed",
                    ["error"] = ex.Message
                };
            }
        }

        internal static bool IsBimmuxOwnedFamily(Document doc, Family family)
        {
            if (family == null || !family.IsValidObject)
                return false;

            string familyOwner = null;
            string trackedSyncKey = null;
            try { familyOwner = ElementTracker.TryReadOriginOwner(family); } catch { }
            try { trackedSyncKey = ElementTracker.TryRead(family)?.SyncKey; } catch { }

            var symbolOwners = new List<string>();
            var symbolComments = new List<string>();
            if (doc != null)
            {
                try
                {
                    foreach (var sid in family.GetFamilySymbolIds())
                    {
                        if (doc.GetElement(sid) is FamilySymbol sym && sym.IsValidObject)
                        {
                            try
                            {
                                string so = ElementTracker.TryReadOriginOwner(sym);
                                if (!string.IsNullOrWhiteSpace(so))
                                    symbolOwners.Add(so);
                            }
                            catch { }
                            try
                            {
                                string tc = sym.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.AsString();
                                if (!string.IsNullOrWhiteSpace(tc))
                                    symbolComments.Add(tc);
                            }
                            catch { }
                        }
                    }
                }
                catch { }
            }

            return NativeFamilyPolicyHelper.IsBimmuxOwnedFamily(familyOwner, symbolOwners, symbolComments, trackedSyncKey);
        }

        internal static void MarkBimmuxOwnedFamilySymbols(Document doc, Family family)
        {
            if (doc == null || family == null || !family.IsValidObject)
                return;
            try
            {
                foreach (var sid in family.GetFamilySymbolIds())
                {
                    if (doc.GetElement(sid) is FamilySymbol sym && sym.IsValidObject)
                        MarkBimmuxOwnedElementType(sym);
                }
            }
            catch { }
        }

        internal static Family FindExistingLoadedFamily(Document doc, IEnumerable<string> candidateNames)
        {
            if (doc == null || candidateNames == null)
                return null;
            var wanted = candidateNames
                .Where(n => !string.IsNullOrWhiteSpace(n))
                .Select(n => n.Trim())
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .ToList();
            if (wanted.Count == 0)
                return null;

            var byName = new Dictionary<string, Family>(StringComparer.OrdinalIgnoreCase);
            foreach (var f in new FilteredElementCollector(doc).OfClass(typeof(Family)).Cast<Family>())
            {
                if (!string.IsNullOrEmpty(f.Name) && !byName.ContainsKey(f.Name))
                    byName[f.Name] = f;
            }
            foreach (var name in wanted)
            {
                if (byName.TryGetValue(name, out var found))
                    return found;
            }
            return null;
        }

        internal static string ExtractFirstIrFamilyTypeName(Dictionary<string, object> def)
        {
            if (def != null && def.TryGetValue("types", out var tObj) && tObj is IList<object> tList)
            {
                foreach (var item in tList.OfType<Dictionary<string, object>>())
                {
                    string n = JsonCodec.GetString(item, "name")?.Trim();
                    if (!string.IsNullOrEmpty(n))
                        return n;
                }
            }
            return null;
        }

        internal static FamilyBoundsMm TryReadRevitFamilyBoundsMm(Document doc, Family family, string preferredTypeName = null)
        {
            if (doc == null || family == null || !family.IsValidObject)
                return null;
            try
            {
                var symbols = family.GetFamilySymbolIds()
                    .Select(id => doc.GetElement(id) as FamilySymbol)
                    .Where(s => s != null && s.IsValidObject)
                    .ToList();
                if (symbols.Count == 0)
                    return null;

                FamilySymbol targetSym = !string.IsNullOrWhiteSpace(preferredTypeName)
                    ? (symbols.FirstOrDefault(s => string.Equals(s.Name, preferredTypeName.Trim(), StringComparison.OrdinalIgnoreCase)) ?? symbols[0])
                    : symbols[0];

                var opt = new Options { DetailLevel = ViewDetailLevel.Fine, IncludeNonVisibleObjects = false };
                var geom = targetSym.get_Geometry(opt);
                var bounds = ExtractBoundsMmFromGeometry(geom, Transform.Identity);
                if (bounds != null)
                    return bounds;

                // Fallback: inspect an existing placed instance of this symbol transformed back to family local coordinates
                var placed = new FilteredElementCollector(doc)
                    .OfClass(typeof(FamilyInstance))
                    .Cast<FamilyInstance>()
                    .FirstOrDefault(fi => fi.Symbol != null && fi.Symbol.Id == targetSym.Id);
                if (placed != null)
                {
                    var inv = placed.GetTransform().Inverse;
                    var instGeom = placed.get_Geometry(opt);
                    return ExtractBoundsMmFromGeometry(instGeom, inv);
                }
            }
            catch { }
            return null;
        }

        private static FamilyBoundsMm ExtractBoundsMmFromGeometry(GeometryElement geom, Transform toLocal)
        {
            if (geom == null)
                return null;

            double minX = double.MaxValue, minY = double.MaxValue, minZ = double.MaxValue;
            double maxX = double.MinValue, maxY = double.MinValue, maxZ = double.MinValue;
            bool hasAny = false;

            void AddPoint(XYZ pt)
            {
                if (pt == null) return;
                var lp = toLocal != null ? toLocal.OfPoint(pt) : pt;
                double x = lp.X * 304.8;
                double y = lp.Y * 304.8;
                double z = lp.Z * 304.8;
                if (x < minX) minX = x;
                if (y < minY) minY = y;
                if (z < minZ) minZ = z;
                if (x > maxX) maxX = x;
                if (y > maxY) maxY = y;
                if (z > maxZ) maxZ = z;
                hasAny = true;
            }

            void VisitGeometry(GeometryElement ge, Transform currentTx)
            {
                if (ge == null) return;
                foreach (GeometryObject obj in ge)
                {
                    if (obj is Solid solid && solid.Volume > 1e-9)
                    {
                        foreach (Edge edge in solid.Edges)
                        {
                            foreach (XYZ p in edge.Tessellate())
                                AddPoint(currentTx.OfPoint(p));
                        }
                    }
                    else if (obj is Mesh mesh && mesh.Vertices != null && mesh.Vertices.Count > 0)
                    {
                        foreach (XYZ p in mesh.Vertices)
                            AddPoint(currentTx.OfPoint(p));
                    }
                    else if (obj is GeometryInstance gi)
                    {
                        var subGeom = gi.GetSymbolGeometry();
                        var nextTx = currentTx.Multiply(gi.Transform);
                        VisitGeometry(subGeom, nextTx);
                    }
                }
            }

            VisitGeometry(geom, Transform.Identity);
            return hasAny ? new FamilyBoundsMm(minX, minY, minZ, maxX, maxY, maxZ) : null;
        }

        private static Family FindLoadedFamilyByName(Document doc, string name)
        {
            if (doc == null || string.IsNullOrWhiteSpace(name))
                return null;
            return new FilteredElementCollector(doc)
                .OfClass(typeof(Family))
                .Cast<Family>()
                .FirstOrDefault(f => string.Equals(f.Name, name.Trim(), StringComparison.OrdinalIgnoreCase));
        }

        private static string ResolveLibraryFilePath(string rawPath, string baseDir)
        {
            if (string.IsNullOrWhiteSpace(rawPath))
                return null;
            string trimmed = Environment.ExpandEnvironmentVariables(rawPath.Trim());
            if (Path.IsPathRooted(trimmed))
                return trimmed;
            if (!string.IsNullOrWhiteSpace(baseDir))
                return Path.GetFullPath(Path.Combine(baseDir, trimmed));
            return trimmed;
        }

        /// <summary>
        /// Pure-managed decision table for Tier 1 library <c>resolve.type_policy</c>:
        /// <list type="bullet">
        /// <item><c>match_only</c>: never duplicate missing types and never overwrite existing type parameters.</item>
        /// <item><c>duplicate_missing</c> (default): duplicate missing types and populate params; only update existing types if <paramref name="overwriteTypeParams"/> is true.</item>
        /// <item><c>sync_params</c>: duplicate missing types and always sync mapped parameters on both new and existing types.</item>
        /// </list>
        /// </summary>
        internal static (bool shouldDuplicate, bool shouldWriteParams) ResolveLibraryTypePolicy(
            string typePolicy,
            bool typeExists,
            bool overwriteTypeParams)
        {
            string norm = (typePolicy ?? "duplicate_missing").Trim().ToLowerInvariant();
            switch (norm)
            {
                case "match_only":
                    return (false, false);
                case "sync_params":
                    return (!typeExists, true);
                default:
                    return (!typeExists, !typeExists || overwriteTypeParams);
            }
        }

        private static void EnsureLibraryFamilyTypesAndRegister(
            BimBuildContext b,
            string defKey,
            Family family,
            Dictionary<string, object> def,
            Dictionary<string, object> resolve,
            bool overwriteTypeParams)
        {
            var symbols = family.GetFamilySymbolIds()
                .Select(id => b.Doc.GetElement(id) as FamilySymbol)
                .Where(s => s != null && s.IsValidObject)
                .ToList();
            if (symbols.Count == 0)
                return;

            string defaultTargetType = JsonCodec.GetString(resolve, "target_type");
            string typePolicy = JsonCodec.GetString(resolve, "type_policy", "duplicate_missing");
            FamilySymbol baseSym = !string.IsNullOrWhiteSpace(defaultTargetType)
                ? (symbols.FirstOrDefault(s => string.Equals(s.Name, defaultTargetType.Trim(), StringComparison.OrdinalIgnoreCase)) ?? symbols[0])
                : symbols[0];

            b.ResolvedFamilySymbols[MakeFamilySymbolLookupKey(defKey, null)] = baseSym;

            var paramMap = JsonCodec.GetObject(resolve, "param_map");
            if (!def.TryGetValue("types", out var tObj) || !(tObj is IList<object> typesList))
                return;

            foreach (var item in typesList)
            {
                if (!(item is Dictionary<string, object> tDef))
                    continue;

                string typeName = JsonCodec.GetString(tDef, "name")?.Trim();
                string typeKey = JsonCodec.GetString(tDef, "key")?.Trim() ?? typeName;
                if (string.IsNullOrEmpty(typeName))
                    continue;

                var sym = symbols.FirstOrDefault(s => string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
                bool typeExists = sym != null;
                var (shouldDuplicate, shouldWriteParams) = ResolveLibraryTypePolicy(typePolicy, typeExists, overwriteTypeParams);
                bool duplicated = false;

                if (!typeExists)
                {
                    if (shouldDuplicate)
                    {
                        try
                        {
                            sym = baseSym.Duplicate(typeName) as FamilySymbol;
                            if (sym != null)
                            {
                                symbols.Add(sym);
                                b.FamilySymbols.Add(sym);
                                duplicated = true;
                            }
                        }
                        catch (Exception ex)
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier1_library",
                                ["severity"] = "warning",
                                ["sync_key"] = defKey,
                                ["message"] = $"Failed duplicating library type '{family.Name}:{typeName}': {ex.Message}"
                            });
                            sym = baseSym;
                        }
                    }
                    else
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "tier1_library",
                            ["severity"] = "warning",
                            ["sync_key"] = defKey,
                            ["message"] = $"type_policy={typePolicy}: type '{typeName}' not found on library family '{family.Name}', using '{baseSym.Name}' without duplication."
                        });
                        sym = baseSym;
                    }
                }

                if (sym != null && (duplicated || (typeExists && shouldWriteParams)))
                {
                    var vals = JsonCodec.GetObject(tDef, "values");
                    if (vals != null)
                    {
                        foreach (var kv in vals)
                        {
                            string targetParamName = kv.Key;
                            if (paramMap != null && paramMap.TryGetValue(kv.Key, out var mapped) && mapped != null)
                                targetParamName = Convert.ToString(mapped);
                            TrySetParameter(b, sym, targetParamName, kv.Value, $"{defKey}:{typeKey}");
                        }
                    }
                }

                if (sym != null)
                {
                    b.ResolvedFamilySymbols[MakeFamilySymbolLookupKey(defKey, typeKey)] = sym;
                    b.ResolvedFamilySymbols[MakeFamilySymbolLookupKey(defKey, typeName)] = sym;
                }
            }
        }

        private static void RegisterFamilyTypesByDef(
            BimBuildContext b,
            string defKey,
            Family family,
            Dictionary<string, object> def)
        {
            var symbols = family.GetFamilySymbolIds()
                .Select(id => b.Doc.GetElement(id) as FamilySymbol)
                .Where(s => s != null && s.IsValidObject)
                .ToList();
            if (symbols.Count == 0)
                return;

            b.ResolvedFamilySymbols[MakeFamilySymbolLookupKey(defKey, null)] = symbols[0];
            foreach (var sym in symbols)
                b.ResolvedFamilySymbols[MakeFamilySymbolLookupKey(defKey, sym.Name)] = sym;

            if (def.TryGetValue("types", out var tObj) && tObj is IList<object> typesList)
            {
                foreach (var item in typesList)
                {
                    if (!(item is Dictionary<string, object> tDef)) continue;
                    string tName = JsonCodec.GetString(tDef, "name")?.Trim();
                    string tKey = JsonCodec.GetString(tDef, "key")?.Trim();
                    var sym = symbols.FirstOrDefault(s => string.Equals(s.Name, tName, StringComparison.OrdinalIgnoreCase)) ?? symbols[0];
                    if (!string.IsNullOrEmpty(tKey))
                        b.ResolvedFamilySymbols[MakeFamilySymbolLookupKey(defKey, tKey)] = sym;
                }
            }
        }

        private static string ResolveFamilyTemplatePathForDef(BimBuildContext b, Dictionary<string, object> def, string category, string hosting)
        {
            string custom = JsonCodec.GetString(def, "template_path", string.Empty);
            if (!string.IsNullOrWhiteSpace(custom) && custom.EndsWith(".rft", StringComparison.OrdinalIgnoreCase) && File.Exists(custom))
                return Path.GetFullPath(custom);

            string revitVer = b.Doc?.Application?.VersionNumber ?? "2024";
            string envOverride = Environment.GetEnvironmentVariable("BIMMUX_FAMILY_TEMPLATES_DIR");
            string appPath = null;
            try { appPath = b.Doc?.Application?.FamilyTemplatePath; } catch { }
            string commonData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);

            var candidates = FindFamilyTemplateCandidatesForCategory(category, hosting, revitVer, appPath, envOverride, commonData);
            foreach (var c in candidates)
            {
                if (File.Exists(c))
                    return c;
            }

            // Last-resort generic fallback only for non-wall-opening categories
            if (!category.Equals("OST_Doors", StringComparison.OrdinalIgnoreCase) &&
                !category.Equals("OST_Windows", StringComparison.OrdinalIgnoreCase) &&
                !hosting.Equals("wall_opening", StringComparison.OrdinalIgnoreCase))
            {
                return ResolveFamilyTemplatePath(custom, b.Doc);
            }

            return null;
        }

        /// <summary>
        /// Opens a family template from a unique temporary copy of <paramref name="rftPath"/> so Revit 2026's
        /// internal ISL/PostLoadDocument cache never collides across sequential compilations of the same .rft.
        /// </summary>
        private static Document OpenFreshFamilyDocument(
            Autodesk.Revit.ApplicationServices.Application app,
            string rftPath,
            out string tempRftCopy)
        {
            tempRftCopy = null;
            string openPath = rftPath;
            try
            {
                string tmpDir = Path.Combine(Path.GetTempPath(), "bimmux_rft_" + Guid.NewGuid().ToString("N"));
                Directory.CreateDirectory(tmpDir);
                tempRftCopy = Path.Combine(tmpDir, Path.GetFileName(rftPath));
                File.Copy(rftPath, tempRftCopy, overwrite: true);
                openPath = tempRftCopy;
            }
            catch
            {
                tempRftCopy = null;
                openPath = rftPath;
            }
            return app.NewFamilyDocument(openPath);
        }

        /// <summary>
        /// Closes a temporary family document safely on Revit 2024-2026.
        /// In Revit 2026.4, closing a modified unsaved NewFamilyDocument without SaveAs before opening the next
        /// template can trigger PostLoadDocument/UndoMgr 0xc0000005; flushing dirty discarded docs to a throwaway
        /// temp .rfa before Close(false) prevents that crash path cleanly.
        /// </summary>
        private static void CloseFamilyDocumentSafe(Document famDoc, bool didSaveAs, string tempRftCopy)
        {
            string discardRfa = null;
            try
            {
                if (famDoc != null && famDoc.IsValidObject)
                {
                    if (!didSaveAs && famDoc.IsModified)
                    {
                        try
                        {
                            discardRfa = Path.Combine(Path.GetTempPath(), "bimmux_discard_" + Guid.NewGuid().ToString("N") + ".rfa");
                            famDoc.SaveAs(discardRfa, new SaveAsOptions { OverwriteExistingFile = true });
                        }
                        catch { }
                    }
                    famDoc.Close(false);
                }
            }
            catch { }
            finally
            {
                if (!string.IsNullOrEmpty(discardRfa))
                {
                    try { File.Delete(discardRfa); } catch { }
                }
                if (!string.IsNullOrEmpty(tempRftCopy))
                {
                    try
                    {
                        string dir = Path.GetDirectoryName(tempRftCopy);
                        if (!string.IsNullOrEmpty(dir) && Directory.Exists(dir))
                            Directory.Delete(dir, recursive: true);
                    }
                    catch { }
                }
            }
        }

        private static string CompileTier3FamilyRfa(
            BimBuildContext b,
            Dictionary<string, object> def,
            string famName,
            string category,
            string hosting,
            string cachePath)
        {
            string key = JsonCodec.GetString(def, "key", famName) ?? famName;
            string rftPath = ResolveFamilyTemplatePathForDef(b, def, category, hosting);
            if (string.IsNullOrEmpty(rftPath) || !File.Exists(rftPath))
                return null;

            string cacheDir = Path.GetDirectoryName(cachePath);
            if (!string.IsNullOrEmpty(cacheDir))
                Directory.CreateDirectory(cacheDir);

            // Scan SharedParameterElements in host document once to preserve exact studio/AGR GUIDs
            var docSharedGuids = new Dictionary<Guid, string>();
            var docSharedNames = new Dictionary<string, Guid>(StringComparer.OrdinalIgnoreCase);
            foreach (SharedParameterElement spe in new FilteredElementCollector(b.Doc).OfClass(typeof(SharedParameterElement)))
            {
                try
                {
                    var guid = spe.GuidValue;
                    var pName = spe.GetDefinition()?.Name;
                    if (guid != Guid.Empty && !string.IsNullOrWhiteSpace(pName))
                    {
                        docSharedGuids[guid] = pName;
                        if (!docSharedNames.ContainsKey(pName))
                            docSharedNames[pName] = guid;
                    }
                }
                catch { }
            }

            var famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out string tempRftCopy);
            bool didSaveAs = false;
            try
            {
                using (var ftx = new Transaction(famDoc, "bimmux: compile Tier 3 family " + famName))
                {
                    var famPrep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                    var famOpts = ftx.GetFailureHandlingOptions();
                    famOpts.SetFailuresPreprocessor(famPrep);
                    famOpts.SetClearAfterRollback(true);
                    ftx.SetFailureHandlingOptions(famOpts);

                    ftx.Start();

                    // Set category only if template isn't already dedicated (never recategorize Generic Model to Door/Window)
                    if (Enum.TryParse<BuiltInCategory>(category, true, out var bic) &&
                        bic != BuiltInCategory.OST_GenericModel &&
                        bic != BuiltInCategory.OST_Doors &&
                        bic != BuiltInCategory.OST_Windows)
                    {
                        try
                        {
                            var targetCat = famDoc.Settings.Categories.get_Item(bic);
                            if (targetCat != null && famDoc.OwnerFamily != null && famDoc.OwnerFamily.FamilyCategory?.Id != targetCat.Id)
                                famDoc.OwnerFamily.FamilyCategory = targetCat;
                        }
                        catch { }
                    }

                    ApplyFamilyOptionsFlags(famDoc, def, hosting);

                    // 1. Bind Family Parameters (Shared Parameter GUIDs via safe try/finally SPF + local FamilyManager params)
                    var famMgr = famDoc.FamilyManager;
                    var paramDefs = new List<Dictionary<string, object>>();
                    if (def.TryGetValue("parameters", out var pObj) && pObj is IList<object> pList)
                        paramDefs.AddRange(pList.OfType<Dictionary<string, object>>());

                    var addedParams = BindFamilyParametersSafe(b, famDoc, famMgr, paramDefs, docSharedNames, key);

                    // 2. Create Types (FamilyManager requires at least one current type before Set())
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

                    var createdTypes = new List<(string TypeKey, string TypeName, FamilyType FamType, Dictionary<string, object> Values)>();
                    foreach (var td in typeDefs)
                    {
                        string tName = JsonCodec.GetString(td, "name")?.Trim();
                        string tKey = JsonCodec.GetString(td, "key")?.Trim() ?? tName;
                        if (string.IsNullOrEmpty(tName)) continue;

                        FamilyType ft = null;
                        foreach (FamilyType existingFt in famMgr.Types)
                        {
                            if (string.Equals(existingFt.Name, tName, StringComparison.OrdinalIgnoreCase))
                            {
                                ft = existingFt;
                                break;
                            }
                        }
                        if (ft == null)
                            ft = famMgr.NewType(tName);

                        famMgr.CurrentType = ft;

                        // Apply defaults first, then per-type overrides
                        foreach (var pd in paramDefs)
                        {
                            string pName = JsonCodec.GetString(pd, "name")?.Trim();
                            if (!string.IsNullOrEmpty(pName) && pd.TryGetValue("default", out var defVal) && defVal != null &&
                                addedParams.TryGetValue(pName, out var fp))
                            {
                                TrySetFamilyManagerValue(famMgr, fp, defVal, b.Ctx);
                            }
                        }

                        var vals = JsonCodec.GetObject(td, "values");
                        if (vals != null)
                        {
                            foreach (var kv in vals)
                            {
                                if (addedParams.TryGetValue(kv.Key, out var fp))
                                    TrySetFamilyManagerValue(famMgr, fp, kv.Value, b.Ctx);
                            }
                        }

                        createdTypes.Add((tKey, tName, ft, vals));
                    }

                    // 3. Emit 2D GOST Symbolic Curves on Ref. Level (if present)
                    bool has2DSymbols = EmitSymbolicCurves2D(b, famDoc, def, key, famMgr, addedParams);

                    // 4. Emit Tier-3 FreeFormElement Solids (shared or per-type visibility switched)
                    var bakedStats = EmitTier3BakedGeometry(b, famDoc, famMgr, def, createdTypes, addedParams, paramDefs, has2DSymbols, key);

                    // 5. Emit MEP Connectors on Tier-3 families if declared
                    int connectorsCompiled = CompileFamilyConnectors(b, famDoc, def, key, famName, new List<string>(), new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase));

                    famDoc.Regenerate();

                    var (actSolids, actVolM3, actMatSolids) = MeasureFamilySolidsAndMaterials(famDoc, famMgr, null);
                    var (isEmptyErr, auditWarns) = EvaluateCompiledFamilyAudit(
                        key,
                        bakedStats.ExpectedSolids,
                        actSolids,
                        bakedStats.ExpectedVolumeM3 > 1e-9 ? (double?)bakedStats.ExpectedVolumeM3 : null,
                        actVolM3,
                        bakedStats.ExpectedMaterialized,
                        actMatSolids,
                        compiledNested: 0,
                        compiledConnectors: connectorsCompiled);

                    if (isEmptyErr)
                    {
                        ftx.RollBack();
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "tier3_baked",
                            ["severity"] = "error",
                            ["code"] = "FAMILY_BUILD_EMPTY",
                            ["sync_key"] = key,
                            ["message"] = $"Tier-3 baked family '{famName}' ({key}) produced zero solids; aborted .rfa build."
                        });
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

                    ftx.Commit();
                    if (famPrep.CapturedWarnings.Count > 0)
                        b.Warnings.AddRange(famPrep.CapturedWarnings);
                }

                famDoc.SaveAs(cachePath, new SaveAsOptions { OverwriteExistingFile = true });
                didSaveAs = true;
                return cachePath;
            }
            finally
            {
                CloseFamilyDocumentSafe(famDoc, didSaveAs, tempRftCopy);
            }
        }

        private static Dictionary<string, FamilyParameter> BindFamilyParametersSafe(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            List<Dictionary<string, object>> paramDefs,
            Dictionary<string, Guid> docSharedNames,
            string defKey)
        {
            var map = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);
            foreach (FamilyParameter existing in famMgr.Parameters)
            {
                string n = existing?.Definition?.Name;
                if (!string.IsNullOrEmpty(n) && !map.ContainsKey(n))
                    map[n] = existing;
            }

            if (paramDefs == null || paramDefs.Count == 0)
                return map;

            // Collect parameters needing Shared Parameter ExternalDefinition binding
            var sharedEntries = new List<(Dictionary<string, object> Def, Guid Guid, string Name, ForgeTypeId Spec, ForgeTypeId Group, bool IsInstance)>();
            var localEntries = new List<(Dictionary<string, object> Def, string Name, ForgeTypeId Spec, ForgeTypeId Group, bool IsInstance)>();

            foreach (var pd in paramDefs)
            {
                string pName = JsonCodec.GetString(pd, "name")?.Trim();
                if (string.IsNullOrEmpty(pName) || map.ContainsKey(pName))
                    continue;
                string rawSpec = (JsonCodec.GetString(pd, "spec", "length") ?? "length").Trim().ToLowerInvariant();
                if (rawSpec == "family_type" || rawSpec == "familytype")
                    continue; // Bound separately via Category overload in BindFamilyTypeParameters

                bool isInstance = string.Equals(JsonCodec.GetString(pd, "scope", "type"), "instance", StringComparison.OrdinalIgnoreCase);
                ForgeTypeId spec = MapSpecTypeId(JsonCodec.GetString(pd, "spec", "length"));
                ForgeTypeId grp = MapGroupTypeId(JsonCodec.GetString(pd, "group", "dimensions"));

                Guid resolvedGuid = Guid.Empty;
                var rawGuid = JsonCodec.GetString(pd, "guid");
                if (!string.IsNullOrWhiteSpace(rawGuid) && Guid.TryParse(rawGuid.Trim(), out var parsedGuid))
                    resolvedGuid = parsedGuid;
                else if (docSharedNames.TryGetValue(pName, out var docGuid))
                    resolvedGuid = docGuid;

                if (resolvedGuid != Guid.Empty)
                    sharedEntries.Add((pd, resolvedGuid, pName, spec, grp, isInstance));
                else
                    localEntries.Add((pd, pName, spec, grp, isInstance));
            }

            // Bind Shared Parameters using a temporary SPF with ironclad try/finally restoration of Revit.ini SharedParametersFilename
            if (sharedEntries.Count > 0)
            {
                var app = famDoc.Application;
                string prevSpf = app.SharedParametersFilename;
                string tempSpf = Path.Combine(Path.GetTempPath(), "bimmux_spf_" + Guid.NewGuid().ToString("N") + ".txt");
                try
                {
                    File.WriteAllText(tempSpf, string.Empty, Encoding.UTF8);
                    app.SharedParametersFilename = tempSpf;
                    var defFile = app.OpenSharedParameterFile();
                    var defGroup = defFile?.Groups.Create("BIMMUX_SHARED");
                    if (defGroup != null)
                    {
                        foreach (var se in sharedEntries)
                        {
                            try
                            {
                                var opts = new ExternalDefinitionCreationOptions(se.Name, se.Spec)
                                {
                                    GUID = se.Guid,
                                    Visible = true
                                };
                                if (defGroup.Definitions.Create(opts) is ExternalDefinition extDef)
                                {
                                    var added = famMgr.AddParameter(extDef, se.Group, se.IsInstance);
                                    if (added != null)
                                        map[se.Name] = added;
                                }
                            }
                            catch (Exception ex)
                            {
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "tier3_shared_params",
                                    ["severity"] = "warning",
                                    ["sync_key"] = defKey,
                                    ["message"] = $"Failed binding shared parameter '{se.Name}' ({se.Guid}): {ex.Message}"
                                });
                            }
                        }
                    }
                }
                finally
                {
                    try { app.SharedParametersFilename = prevSpf ?? string.Empty; } catch { }
                    try { if (File.Exists(tempSpf)) File.Delete(tempSpf); } catch { }
                }
            }

            // Bind remaining local family parameters
            foreach (var le in localEntries)
            {
                if (map.ContainsKey(le.Name))
                    continue;
                try
                {
                    var added = famMgr.AddParameter(le.Name, le.Group, le.Spec, le.IsInstance);
                    if (added != null)
                        map[le.Name] = added;
                }
                catch { }
            }

            return map;
        }

        private static ForgeTypeId MapSpecTypeId(string spec)
        {
            switch ((spec ?? string.Empty).Trim().ToLowerInvariant())
            {
                case "length": return SpecTypeId.Length;
                case "area": return SpecTypeId.Area;
                case "volume": return SpecTypeId.Volume;
                case "angle": return SpecTypeId.Angle;
                case "integer":
                case "int": return SpecTypeId.Int.Integer;
                case "number":
                case "real": return SpecTypeId.Number;
                case "yesno":
                case "yes_no":
                case "bool": return SpecTypeId.Boolean.YesNo;
                case "material": return SpecTypeId.Reference.Material;
                case "text":
                case "string": return SpecTypeId.String.Text;
                default: return SpecTypeId.String.Text;
            }
        }

        private static ForgeTypeId MapGroupTypeId(string group)
        {
            switch ((group ?? string.Empty).Trim().ToLowerInvariant())
            {
                case "dimensions": return GroupTypeId.Geometry;
                case "materials": return GroupTypeId.Materials;
                case "identity":
                case "identity_data": return GroupTypeId.IdentityData;
                case "constraints": return GroupTypeId.Constraints;
                case "visibility": return GroupTypeId.Visibility;
                default: return GroupTypeId.Data;
            }
        }

        private static void TrySetFamilyManagerValue(FamilyManager famMgr, FamilyParameter fp, object rawVal, CoordContext ctx)
        {
            if (fp == null || rawVal == null || fp.IsReadOnly)
                return;

            object effective = rawVal;
            string explicitUnit = null;
            if (rawVal is Dictionary<string, object> dict && dict.TryGetValue("value", out var inner))
            {
                effective = inner;
                explicitUnit = JsonCodec.GetString(dict, "unit", string.Empty);
            }
            if (effective == null)
                return;

            try
            {
                switch (fp.StorageType)
                {
                    case StorageType.String:
                        famMgr.Set(fp, Convert.ToString(effective) ?? string.Empty);
                        break;
                    case StorageType.Integer:
                        famMgr.Set(fp, effective is bool bv ? (bv ? 1 : 0) : Convert.ToInt32(effective));
                        break;
                    case StorageType.Double:
                        double num = Convert.ToDouble(effective);
                        if (!string.IsNullOrWhiteSpace(explicitUnit))
                        {
                            TryConvertUnitToRevitInternal(num, explicitUnit, out num);
                        }
                        else
                        {
                            ForgeTypeId dt = null;
                            try { dt = fp.Definition?.GetDataType(); } catch { }
                            if (dt == SpecTypeId.Length)
                                num = ctx.ToFeet(num);
                        }
                        famMgr.Set(fp, num);
                        break;
                }
            }
            catch { }
        }

        private static bool EmitSymbolicCurves2D(
            BimBuildContext b,
            Document famDoc,
            Dictionary<string, object> def,
            string defKey,
            FamilyManager famMgr = null,
            Dictionary<string, FamilyParameter> addedParams = null)
        {
            if (!def.TryGetValue("symbols_2d", out var symObj) || !(symObj is IList<object> symList) || symList.Count == 0)
                return false;

            SketchPlane planSketch = null;
            foreach (var sp in new FilteredElementCollector(famDoc).OfClass(typeof(SketchPlane)).Cast<SketchPlane>())
            {
                try
                {
                    if (Math.Abs(sp.GetPlane().Normal.DotProduct(XYZ.BasisZ)) > 0.99)
                    {
                        planSketch = sp;
                        break;
                    }
                }
                catch (Exception spEx)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "tier3_symbols_2d",
                        ["severity"] = "warning",
                        ["sync_key"] = defKey,
                        ["message"] = $"Skipped unreadable SketchPlane while locating plan plane: {spEx.Message}"
                    });
                }
            }
            if (planSketch == null)
            {
                planSketch = SketchPlane.Create(famDoc, Plane.CreateByNormalAndOrigin(XYZ.BasisZ, XYZ.Zero));
            }

            double shortTol = famDoc.Application.ShortCurveTolerance;
            int emitted = 0;

            foreach (var item in symList)
            {
                if (!(item is Dictionary<string, object> sc)) continue;
                string kind = (JsonCodec.GetString(sc, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                try
                {
                    var visPlan = ParametricFormulaEngine.PlanSymbolVisibility(sc, addedParams?.Keys);
                    if (visPlan.IsStaticallyHidden)
                        continue;

                    FamilyParameter symVisFp = null;
                    if (visPlan.HasVisibilityControl)
                    {
                        if (!string.IsNullOrWhiteSpace(visPlan.DirectParameterName) &&
                            addedParams != null &&
                            addedParams.TryGetValue(visPlan.DirectParameterName, out var directFp) &&
                            directFp?.Definition?.GetDataType() == SpecTypeId.Boolean.YesNo)
                        {
                            symVisFp = directFp;
                        }
                        else
                        {
                            string visDesc = !string.IsNullOrWhiteSpace(visPlan.DirectParameterName)
                                ? $"Visibility parameter '{visPlan.DirectParameterName}' for Tier-3 2D symbol ({kind}) was not found as a Yes/No family parameter."
                                : $"Tier-3 2D symbol ({kind}) visibility expression '{visPlan.FormulaExpression}' requires a direct Yes/No family parameter.";
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "tier3_symbols_2d",
                                ["severity"] = "warning",
                                ["sync_key"] = defKey,
                                ["message"] = visDesc
                            });
                        }
                    }

                    string symSubcatName = (JsonCodec.GetString(sc, "subcategory", string.Empty) ?? string.Empty).Trim();
                    if (string.IsNullOrEmpty(symSubcatName))
                        symSubcatName = (JsonCodec.GetString(sc, "style", string.Empty) ?? string.Empty).Trim();
                    GraphicsStyle gs = null;
                    if (!string.IsNullOrEmpty(symSubcatName) && famDoc.OwnerFamily?.FamilyCategory != null)
                    {
                        Category famCat = famDoc.OwnerFamily.FamilyCategory;
                        Category targetSub = null;
                        foreach (Category catSc in famCat.SubCategories)
                        {
                            if (string.Equals(catSc.Name, symSubcatName, StringComparison.OrdinalIgnoreCase))
                            {
                                targetSub = catSc;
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
                                    ["source"] = "tier3_symbols_2d",
                                    ["severity"] = "warning",
                                    ["sync_key"] = defKey,
                                    ["message"] = $"Could not create subcategory '{symSubcatName}' for Tier-3 2D symbol: {subEx.Message}"
                                });
                            }
                        }
                        gs = targetSub?.GetGraphicsStyle(GraphicsStyleType.Projection);
                    }

                    if (!ParametricFormulaEngine.TryPlanSymbolicCurves2DFeet(
                            sc, isParametricSymbol: false, b.Ctx.Units, null, null, shortTol,
                            out var plannedCurvesFt, out string planErr))
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "tier3_symbols_2d",
                            ["severity"] = "warning",
                            ["sync_key"] = defKey,
                            ["message"] = $"Skipped 2D symbolic curve ({kind}): {planErr}"
                        });
                        continue;
                    }

                    foreach (var pc in plannedCurvesFt)
                    {
                        Curve curve = null;
                        var p0 = new XYZ(pc.StartX, pc.StartY, 0.0);
                        var p1 = new XYZ(pc.EndX, pc.EndY, 0.0);
                        if (pc.Kind == "line")
                        {
                            if (p0.DistanceTo(p1) > shortTol)
                                curve = Line.CreateBound(p0, p1);
                        }
                        else if (pc.Kind == "arc")
                        {
                            var pMid = new XYZ(pc.MidX, pc.MidY, 0.0);
                            if (p0.DistanceTo(p1) > shortTol && p0.DistanceTo(pMid) > shortTol)
                                curve = Arc.Create(p0, p1, pMid);
                        }

                        if (curve != null)
                        {
                            var symCurve = famDoc.FamilyCreate.NewSymbolicCurve(curve, planSketch);
                            if (gs != null) symCurve.Subcategory = gs;
                            if (symVisFp != null && famMgr != null)
                            {
                                var ivp = symCurve.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                if (ivp != null && famMgr.CanElementParameterBeAssociated(ivp))
                                {
                                    famMgr.AssociateElementParameterToFamilyParameter(ivp, symVisFp);
                                }
                                else
                                {
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "tier3_symbols_2d",
                                        ["severity"] = "warning",
                                        ["sync_key"] = defKey,
                                        ["message"] = $"Could not associate IS_VISIBLE_PARAM on Tier-3 2D symbol ({kind}) with '{symVisFp.Definition?.Name}'."
                                    });
                                }
                            }
                            emitted++;
                        }
                    }
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "tier3_symbols_2d",
                        ["severity"] = "warning",
                        ["sync_key"] = defKey,
                        ["message"] = $"Skipped 2D symbolic curve ({kind}): {ex.Message}"
                    });
                }
            }

            return emitted > 0;
        }

        internal static string ResolveTier3FallbackMaterialName(
            Dictionary<string, object> def,
            Dictionary<string, object> geomEl,
            Dictionary<string, object> typeValues,
            List<Dictionary<string, object>> paramDefs,
            out string matParamName)
        {
            matParamName = null;
            if (geomEl != null)
            {
                string direct = JsonCodec.GetString(geomEl, "material");
                if (!string.IsNullOrWhiteSpace(direct))
                    return direct.Trim();
                if (geomEl.TryGetValue("mesh", out var mObj) && mObj is Dictionary<string, object> mDict)
                {
                    string meshMat = JsonCodec.GetString(mDict, "material");
                    if (!string.IsNullOrWhiteSpace(meshMat))
                        return meshMat.Trim();
                }
            }

            // Fallback: inspect parametric.forms[] for material / material_param declared in the family definition
            if (def != null &&
                def.TryGetValue("parametric", out var pObj) && pObj is Dictionary<string, object> pDict &&
                pDict.TryGetValue("forms", out var fObj) && fObj is IList<object> fList)
            {
                foreach (var item in fList)
                {
                    if (!(item is Dictionary<string, object> fd)) continue;
                    if (JsonCodec.GetBool(fd, "is_void", false)) continue;
                    string resolved = ResolveFormMaterialName(fd, null, typeValues, paramDefs, out string mp);
                    if (!string.IsNullOrWhiteSpace(resolved) || !string.IsNullOrWhiteSpace(mp))
                    {
                        matParamName = mp;
                        return resolved;
                    }
                }
            }

            return null;
        }

        private static (int ExpectedSolids, double ExpectedVolumeM3, int ExpectedMaterialized) EmitTier3BakedGeometry(
            BimBuildContext b,
            Document famDoc,
            FamilyManager famMgr,
            Dictionary<string, object> def,
            List<(string TypeKey, string TypeName, FamilyType FamType, Dictionary<string, object> Values)> createdTypes,
            Dictionary<string, FamilyParameter> addedParams,
            List<Dictionary<string, object>> paramDefs,
            bool has2DSymbols,
            string defKey)
        {
            var bakedMap = JsonCodec.GetObject(def, "baked");
            if (bakedMap == null || bakedMap.Count == 0)
                return (0, 0.0, 0);

            int expectedSolids = 0;
            double expectedVolumeM3 = 0.0;
            int expectedMaterialized = 0;

            var localCtx = b.Ctx.CreateLocalZeroOrigin();
            bool multiVariant = bakedMap.Count > 1 && createdTypes.Count > 1;
            var variantVisParams = new Dictionary<string, FamilyParameter>(StringComparer.OrdinalIgnoreCase);

            if (multiVariant)
            {
                int vi = 0;
                foreach (var kv in bakedMap)
                {
                    vi++;
                    string visName = "_bp_vis_" + vi;
                    var visParam = famMgr.AddParameter(visName, GroupTypeId.Visibility, SpecTypeId.Boolean.YesNo, isInstance: false);
                    variantVisParams[kv.Key] = visParam;
                }

                foreach (var ct in createdTypes)
                {
                    famMgr.CurrentType = ct.FamType;
                    string activeKey = bakedMap.ContainsKey(ct.TypeKey)
                        ? ct.TypeKey
                        : (bakedMap.ContainsKey(ct.TypeName) ? ct.TypeName : (bakedMap.ContainsKey("default") ? "default" : bakedMap.Keys.First()));
                    foreach (var vkv in variantVisParams)
                    {
                        famMgr.Set(vkv.Value, string.Equals(vkv.Key, activeKey, StringComparison.OrdinalIgnoreCase) ? 1 : 0);
                    }
                }
            }

            foreach (var kv in bakedMap)
            {
                var payloadList = new List<Dictionary<string, object>>();
                if (kv.Value is Dictionary<string, object> singleObj)
                    payloadList.Add(singleObj);
                else if (kv.Value is IList<object> listObj)
                    payloadList.AddRange(listObj.OfType<Dictionary<string, object>>());

                var matchingTypeVals = createdTypes
                    .FirstOrDefault(ct =>
                        string.Equals(ct.TypeKey, kv.Key, StringComparison.OrdinalIgnoreCase) ||
                        string.Equals(ct.TypeName, kv.Key, StringComparison.OrdinalIgnoreCase))
                    .Values ?? createdTypes.FirstOrDefault().Values;

                foreach (var geomEl in payloadList)
                {
                    expectedSolids++;
                    if (geomEl.TryGetValue("mesh", out var rawMesh) && rawMesh is Dictionary<string, object> meshDict)
                        expectedVolumeM3 += ComputeMeshVolumeM3(meshDict, 0.001);

                    string matName = ResolveTier3FallbackMaterialName(def, geomEl, matchingTypeVals, paramDefs, out string matParamName);
                    if (!string.IsNullOrWhiteSpace(matName) || !string.IsNullOrWhiteSpace(matParamName))
                        expectedMaterialized++;

                    ElementId famMatId = ResolveOrCreateFamilyMaterial(b, famDoc, matName, defKey);
                    var geomObjs = GeometryConverter.BuildDirectShapeGeometry(famDoc, geomEl, localCtx, b.BaseDir, b.Warnings, out _, famMatId);

                    int emittedForPayload = 0;
                    int nonSolids = 0;
                    foreach (var g in geomObjs)
                    {
                        if (g is Solid solid && solid.Volume > 1e-9)
                        {
                            var ffe = FreeFormElement.Create(famDoc, solid);
                            if (ffe != null)
                            {
                                emittedForPayload++;
                                var mp = ffe.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                                if (mp != null)
                                {
                                    if (!string.IsNullOrWhiteSpace(matParamName) &&
                                        addedParams != null &&
                                        addedParams.TryGetValue(matParamName, out var matFp))
                                    {
                                        try { famMgr.AssociateElementParameterToFamilyParameter(mp, matFp); }
                                        catch
                                        {
                                            if (!mp.IsReadOnly && famMatId != null && famMatId != ElementId.InvalidElementId)
                                                mp.Set(famMatId);
                                        }
                                    }
                                    else if (!mp.IsReadOnly && famMatId != null && famMatId != ElementId.InvalidElementId)
                                    {
                                        mp.Set(famMatId);
                                    }
                                }

                                if (has2DSymbols)
                                {
                                    try
                                    {
                                        var fev = new FamilyElementVisibility(FamilyElementVisibilityType.Model)
                                        {
                                            IsShownInPlanRCPCut = false,
                                            IsShownInFrontBack = true,
                                            IsShownInLeftRight = true,
                                            IsShownInCoarse = false,
                                            IsShownInMedium = true,
                                            IsShownInFine = true
                                        };
                                        ffe.SetVisibility(fev);
                                    }
                                    catch { }
                                }

                                if (multiVariant && variantVisParams.TryGetValue(kv.Key, out var visFp))
                                {
                                    try
                                    {
                                        var elemVisParam = ffe.get_Parameter(BuiltInParameter.IS_VISIBLE_PARAM);
                                        if (elemVisParam != null)
                                            famMgr.AssociateElementParameterToFamilyParameter(elemVisParam, visFp);
                                    }
                                    catch { }
                                }
                            }
                        }
                        else
                        {
                            nonSolids++;
                        }
                    }

                    if (emittedForPayload == 0)
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "tier3_baked",
                            ["severity"] = "warning",
                            ["code"] = "FAMILY_FORM_FAILED",
                            ["sync_key"] = defKey,
                            ["variant"] = kv.Key,
                            ["message"] = nonSolids > 0
                                ? $"Tier-3 baked variant '{kv.Key}' in family '{defKey}' yielded {nonSolids} non-Solid mesh object(s); FreeFormElement skipped."
                                : $"Tier-3 baked variant '{kv.Key}' in family '{defKey}' yielded zero geometry objects."
                        });
                    }
                }
            }

            return (expectedSolids, expectedVolumeM3, expectedMaterialized);
        }
    }
}
