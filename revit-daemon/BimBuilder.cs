using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;
using Microsoft.Win32;

namespace Bimpipe.RevitDaemon
{
    internal sealed class BimApplyItemResult
    {
        public Element Element { get; set; }
        public string Action { get; set; } // created, updated_in_place, recreated
        public bool UsedMeshFallback { get; set; }
    }

    /// <summary>
    /// Manages a single Revit TransactionGroup with a pauseable/resumable inner Transaction
    /// so SketchEditScope can run outside an active Transaction while keeping the entire
    /// apply batch assimilated into one atomic Revit Undo operation.
    /// </summary>
    internal sealed class BatchTransactionContext : IDisposable
    {
        private readonly Document _doc;
        private readonly string _groupName;
        private readonly List<Dictionary<string, object>> _warnings;
        private readonly bool _autoResolveErrors;
        private TransactionGroup _group;
        private Transaction _tx;
        private BimpipeFailuresPreprocessor _preprocessor;
        private int _txIndex;
        private bool _completed;

        public BatchTransactionContext(
            Document doc,
            string groupName,
            List<Dictionary<string, object>> warnings,
            bool autoResolveErrors = false)
        {
            _doc = doc;
            _groupName = groupName;
            _warnings = warnings;
            _autoResolveErrors = autoResolveErrors;
        }

        public void Start()
        {
            _group = new TransactionGroup(_doc, _groupName);
            _group.Start();
            EnsureTransactionStarted();
        }

        public bool RunOutsideTransaction(Func<bool> scopeAction)
        {
            CommitActiveTransaction();
            try
            {
                return scopeAction();
            }
            finally
            {
                EnsureTransactionStarted();
            }
        }

        public void Complete()
        {
            CommitActiveTransaction();
            if (_group != null && _group.HasStarted() && !_group.HasEnded())
                _group.Assimilate();
            _completed = true;
        }

        private void EnsureTransactionStarted()
        {
            if (_tx != null && _tx.HasStarted() && !_tx.HasEnded())
                return;

            _txIndex++;
            string txName = _txIndex == 1 ? _groupName : $"{_groupName} (part {_txIndex})";
            _tx = new Transaction(_doc, txName);
            _preprocessor = new BimpipeFailuresPreprocessor(_autoResolveErrors);
            var opts = _tx.GetFailureHandlingOptions();
            opts.SetFailuresPreprocessor(_preprocessor);
            opts.SetClearAfterRollback(true);
            _tx.SetFailureHandlingOptions(opts);
            _tx.Start();
        }

        private void CommitActiveTransaction()
        {
            if (_tx == null) return;

            TransactionStatus status = TransactionStatus.Uninitialized;
            try
            {
                if (_tx.HasStarted() && !_tx.HasEnded())
                {
                    status = _tx.Commit();
                    if (_preprocessor != null && _preprocessor.CapturedWarnings.Count > 0)
                        _warnings.AddRange(_preprocessor.CapturedWarnings);
                }
                else
                {
                    status = TransactionStatus.Committed;
                }
            }
            finally
            {
                _tx.Dispose();
                _tx = null;
                _preprocessor = null;
            }

            if (status != TransactionStatus.Committed)
                throw new InvalidOperationException("Revit transaction finished with status: " + status);
        }

        public void Dispose()
        {
            if (!_completed)
            {
                if (_tx != null)
                {
                    try
                    {
                        if (_tx.HasStarted() && !_tx.HasEnded())
                            _tx.RollBack();
                    }
                    catch { }
                    try { _tx.Dispose(); } catch { }
                    _tx = null;
                }

                if (_group != null)
                {
                    try
                    {
                        if (_group.HasStarted() && !_group.HasEnded())
                            _group.RollBack();
                    }
                    catch { }
                    try { _group.Dispose(); } catch { }
                    _group = null;
                }
            }
            else
            {
                try { _tx?.Dispose(); } catch { }
                try { _group?.Dispose(); } catch { }
                _tx = null;
                _group = null;
            }
        }
    }

    /// <summary>
    /// Per-apply document caches and state passed to <see cref="BimBuilder"/> static methods.
    /// Kept separate from <see cref="BimBuilder"/> so pure-managed helpers on <see cref="BimBuilder"/>
    /// can execute in headless unit tests without loading RevitAPI.dll.
    /// </summary>
    internal sealed class BimBuildContext
    {
        public Document Doc { get; }
        public CoordContext Ctx { get; }
        public bool FallbackTypes { get; }
        public string BaseDir { get; }
        public List<Dictionary<string, object>> Warnings { get; }
        public BatchTransactionContext TxContext { get; }
        public double ShortCurveTol { get; }

        public Dictionary<string, Level> LevelsByName { get; } = new Dictionary<string, Level>(StringComparer.OrdinalIgnoreCase);
        public Dictionary<string, Level> LevelsBySyncKey { get; } = new Dictionary<string, Level>(StringComparer.Ordinal);
        public Dictionary<string, Element> ElementsBySyncKey { get; } = new Dictionary<string, Element>(StringComparer.Ordinal);

        public List<WallType> WallTypes { get; }
        public List<FloorType> FloorTypes { get; }
        public List<CeilingType> CeilingTypes { get; }
        public List<RoofType> RoofTypes { get; }
        public List<ToposolidType> ToposolidTypes { get; }
        public List<FamilySymbol> FamilySymbols { get; }
        public Dictionary<string, Material> MaterialsByName { get; }
        public Dictionary<string, Workset> WorksetsByName { get; }
        public Dictionary<string, Phase> PhasesByName { get; }

        private List<PipingSystemType> _pipingSystemTypes;
        private List<PipeType> _pipeTypes;
        private List<PipeInsulationType> _pipeInsulationTypes;
        private List<MechanicalSystemType> _mechanicalSystemTypes;
        private List<DuctType> _ductTypes;
        private List<DuctInsulationType> _ductInsulationTypes;
        private List<CableTrayType> _cableTrayTypes;
        private List<ConduitType> _conduitTypes;

        public List<PipingSystemType> PipingSystemTypes =>
            _pipingSystemTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(PipingSystemType)).Cast<PipingSystemType>().ToList();

        public List<PipeType> PipeTypes =>
            _pipeTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(PipeType)).Cast<PipeType>().ToList();

        public List<PipeInsulationType> PipeInsulationTypes =>
            _pipeInsulationTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(PipeInsulationType)).Cast<PipeInsulationType>().ToList();

        public List<MechanicalSystemType> MechanicalSystemTypes =>
            _mechanicalSystemTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(MechanicalSystemType)).Cast<MechanicalSystemType>().ToList();

        public List<DuctType> DuctTypes =>
            _ductTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(DuctType)).Cast<DuctType>().ToList();

        public List<DuctInsulationType> DuctInsulationTypes =>
            _ductInsulationTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(DuctInsulationType)).Cast<DuctInsulationType>().ToList();

        public List<CableTrayType> CableTrayTypes =>
            _cableTrayTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(CableTrayType)).Cast<CableTrayType>().ToList();

        public List<ConduitType> ConduitTypes =>
            _conduitTypes ??= new FilteredElementCollector(Doc).OfClass(typeof(ConduitType)).Cast<ConduitType>().ToList();

        public BimBuildContext(
            Document doc,
            CoordContext ctx,
            bool fallbackTypes,
            string baseDir,
            Dictionary<string, TrackRecord> existingTracked,
            List<Dictionary<string, object>> warnings,
            BatchTransactionContext txContext = null)
        {
            Doc = doc;
            Ctx = ctx;
            FallbackTypes = fallbackTypes;
            BaseDir = baseDir;
            Warnings = warnings;
            TxContext = txContext;
            ShortCurveTol = doc.Application.ShortCurveTolerance;

            foreach (Level lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)))
            {
                if (!string.IsNullOrEmpty(lvl.Name) && !LevelsByName.ContainsKey(lvl.Name))
                    LevelsByName[lvl.Name] = lvl;
            }

            if (existingTracked != null)
            {
                foreach (var kv in existingTracked)
                {
                    ElementsBySyncKey[kv.Key] = kv.Value.Element;
                    if (kv.Value.Element is Level trackedLvl)
                        LevelsBySyncKey[kv.Key] = trackedLvl;
                }
            }

            WallTypes = new FilteredElementCollector(doc).OfClass(typeof(WallType)).Cast<WallType>().ToList();
            FloorTypes = new FilteredElementCollector(doc).OfClass(typeof(FloorType)).Cast<FloorType>().ToList();
            CeilingTypes = new FilteredElementCollector(doc).OfClass(typeof(CeilingType)).Cast<CeilingType>().ToList();
            RoofTypes = new FilteredElementCollector(doc).OfClass(typeof(RoofType)).Cast<RoofType>().ToList();
            ToposolidTypes = new FilteredElementCollector(doc).OfClass(typeof(ToposolidType)).Cast<ToposolidType>().ToList();
            FamilySymbols = new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();

            MaterialsByName = new Dictionary<string, Material>(StringComparer.OrdinalIgnoreCase);
            foreach (Material m in new FilteredElementCollector(doc).OfClass(typeof(Material)))
            {
                if (!string.IsNullOrEmpty(m.Name) && !MaterialsByName.ContainsKey(m.Name))
                    MaterialsByName[m.Name] = m;
            }

            WorksetsByName = new Dictionary<string, Workset>(StringComparer.OrdinalIgnoreCase);
            if (doc.IsWorkshared)
            {
                foreach (Workset ws in new FilteredWorksetCollector(doc).OfKind(WorksetKind.UserWorkset))
                {
                    if (!string.IsNullOrEmpty(ws.Name) && !WorksetsByName.ContainsKey(ws.Name))
                        WorksetsByName[ws.Name] = ws;
                }
            }

            PhasesByName = new Dictionary<string, Phase>(StringComparer.OrdinalIgnoreCase);
            if (doc.Phases != null)
            {
                foreach (Phase ph in doc.Phases)
                {
                    if (!string.IsNullOrEmpty(ph.Name) && !PhasesByName.ContainsKey(ph.Name))
                        PhasesByName[ph.Name] = ph;
                }
            }
        }
    }

    /// <summary>
    /// Creates and updates BIM &amp; MEP elements from Scene/BIM IR v0.1 / v0.2 objects.
    /// Split across partial files:
    /// - BimBuilder.cs (core dispatch, type/level/material resolution, parameters, family template resolution)
    /// - BimBuilder.Architecture.cs (levels, grids, walls, slabs, toposolids, openings, rooms/areas)
    /// - BimBuilder.Structure.cs (columns, beams, family instances, direct shapes, component families)
    /// - BimBuilder.Mep.cs (pipes, ducts, cable trays, conduits, MEP equipment, automatic fitting connection)
    /// </summary>
    internal static partial class BimBuilder
    {
        private static readonly string[] GenericModelTemplateRelativePaths =
        {
            "Metric Generic Model.rft",
            "Метрическая система, типовая модель.rft",
            "Generic Model.rft",
            Path.Combine("English", "Metric Generic Model.rft"),
            Path.Combine("Russian", "Метрическая система, типовая модель.rft"),
            Path.Combine("English-Imperial", "Generic Model.rft"),
            Path.Combine("English_I", "Generic Model.rft")
        };

        public static BimApplyItemResult Upsert(
            BimBuildContext b,
            Dictionary<string, object> el,
            TrackRecord existing,
            bool applyAnnotations,
            bool applyColors)
        {
            var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            BimApplyItemResult res;
            switch (kind)
            {
                case "level": res = UpsertLevel(b, el, existing); break;
                case "grid": res = UpsertGrid(b, el, existing); break;
                case "wall": res = UpsertWall(b, el, existing); break;
                case "floor": res = UpsertFloor(b, el, existing); break;
                case "ceiling": res = UpsertCeiling(b, el, existing); break;
                case "roof": res = UpsertRoof(b, el, existing); break;
                case "column": res = UpsertColumn(b, el, existing); break;
                case "beam": res = UpsertBeam(b, el, existing); break;
                case "opening": res = UpsertOpening(b, el, existing); break;
                case "family_instance": res = UpsertFamilyInstance(b, el, existing); break;
                case "component_family": res = UpsertComponentFamily(b, el, existing); break;
                case "direct_shape": res = UpsertDirectShape(b, el, existing); break;
                case "toposolid": res = UpsertToposolid(b, el, existing); break;
                case "room": res = UpsertRoom(b, el, existing); break;
                case "area": res = UpsertArea(b, el, existing); break;
                case "pipe": res = UpsertPipe(b, el, existing); break;
                case "duct": res = UpsertDuct(b, el, existing); break;
                case "cable_tray": res = UpsertCableTray(b, el, existing); break;
                case "conduit": res = UpsertConduit(b, el, existing); break;
                case "mep_equipment": res = UpsertMepEquipment(b, el, existing); break;
                default:
                    throw new NotSupportedException($"Apply for IR kind '{kind}' is not implemented in daemon v0.2.");
            }

            if (res.Element != null)
            {
                b.ElementsBySyncKey[syncKey] = res.Element;
                if (res.Element is Level lvl)
                {
                    b.LevelsBySyncKey[syncKey] = lvl;
                    if (!string.IsNullOrEmpty(lvl.Name))
                        b.LevelsByName[lvl.Name] = lvl;
                }

                ApplyParametersAndAnnotations(b, res.Element, el, applyAnnotations, applyColors);
            }

            return res;
        }

        /// <summary>
        /// Pure-managed candidate path builder for Generic Model .rft family templates.
        /// Priority order:
        /// 1. <paramref name="envOverride"/> (BIMPIPE_FAMILY_TEMPLATES_DIR)
        /// 2. <paramref name="appTemplatePath"/> (live Revit doc.Application.FamilyTemplatePath)
        /// 3. <paramref name="commonAppData"/> + Autodesk\RVT &lt;ver&gt;\Family Templates
        /// </summary>
        internal static List<string> FindFamilyTemplateCandidates(
            string revitVersion,
            string appTemplatePath,
            string envOverride,
            string commonAppData)
        {
            var results = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddCandidate(string candidatePath)
            {
                if (string.IsNullOrWhiteSpace(candidatePath))
                    return;
                string normalized = candidatePath.Trim();
                if (seen.Add(normalized))
                    results.Add(normalized);
            }

            void ExpandRoot(string rootPath)
            {
                if (string.IsNullOrWhiteSpace(rootPath))
                    return;
                string trimmed = rootPath.Trim();
                if (trimmed.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    AddCandidate(trimmed);
                    return;
                }

                foreach (var rel in GenericModelTemplateRelativePaths)
                    AddCandidate(Path.Combine(trimmed, rel));
            }

            // Priority 1: explicit environment variable override (BIMPIPE_FAMILY_TEMPLATES_DIR)
            ExpandRoot(envOverride);

            // Priority 2: live Revit Application.FamilyTemplatePath
            ExpandRoot(appTemplatePath);

            // Priority 3: CommonApplicationData\Autodesk\RVT <ver>\Family Templates
            if (!string.IsNullOrWhiteSpace(commonAppData))
            {
                var ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
                string fallbackRoot = Path.Combine(commonAppData.Trim(), "Autodesk", $"RVT {ver}", "Family Templates");
                ExpandRoot(fallbackRoot);
            }

            return results;
        }

        /// <summary>
        /// Resolves a Generic Model .rft family template path in strict priority order:
        /// 1. Explicit template_path from IR element (validated)
        /// 2. BIMPIPE_FAMILY_TEMPLATES_DIR environment variable
        /// 3. Live Revit doc.Application.FamilyTemplatePath
        /// 4. Windows Registry (HKLM\SOFTWARE\Autodesk\Revit\&lt;ver&gt; and HKCU\SOFTWARE\Autodesk\Revit\...)
        /// 5. Environment.SpecialFolder.CommonApplicationData + Autodesk\RVT &lt;ver&gt;\Family Templates
        /// </summary>
        internal static string ResolveFamilyTemplatePath(string customPath, Document doc)
        {
            // 1. Explicit IR template_path (validated)
            if (!string.IsNullOrWhiteSpace(customPath))
            {
                string trimmedCustom = customPath.Trim();
                if (trimmedCustom.EndsWith(".rft", StringComparison.OrdinalIgnoreCase) && File.Exists(trimmedCustom))
                    return Path.GetFullPath(trimmedCustom);
            }

            string revitVersion = doc?.Application?.VersionNumber;
            string ver = string.IsNullOrWhiteSpace(revitVersion) ? "2024" : revitVersion.Trim();
            string envOverride = Environment.GetEnvironmentVariable("BIMPIPE_FAMILY_TEMPLATES_DIR");
            string appTemplatePath = null;
            try { appTemplatePath = doc?.Application?.FamilyTemplatePath; } catch { }
            string commonAppData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);

            // Build ordered search roots preserving exact priority:
            // env -> live Revit Application.FamilyTemplatePath -> Windows Registry -> CommonApplicationData
            var orderedRoots = new List<string>();
            if (!string.IsNullOrWhiteSpace(envOverride))
                orderedRoots.Add(envOverride.Trim());
            if (!string.IsNullOrWhiteSpace(appTemplatePath))
                orderedRoots.Add(appTemplatePath.Trim());
            foreach (var regDir in DiscoverRegistryFamilyTemplateDirs(ver))
                orderedRoots.Add(regDir);
            if (!string.IsNullOrWhiteSpace(commonAppData))
                orderedRoots.Add(Path.Combine(commonAppData, "Autodesk", $"RVT {ver}", "Family Templates"));

            // Check each priority tier: direct candidates first, then safe recursive search within that tier
            foreach (var root in orderedRoots)
            {
                if (string.IsNullOrWhiteSpace(root))
                    continue;

                if (root.EndsWith(".rft", StringComparison.OrdinalIgnoreCase))
                {
                    if (File.Exists(root))
                        return Path.GetFullPath(root);
                    continue;
                }

                foreach (var rel in GenericModelTemplateRelativePaths)
                {
                    string candidate = Path.Combine(root, rel);
                    if (File.Exists(candidate))
                        return candidate;
                }

                if (Directory.Exists(root))
                {
                    try
                    {
                        var found = Directory.GetFiles(root, "*Generic Model.rft", SearchOption.AllDirectories).FirstOrDefault()
                            ?? Directory.GetFiles(root, "*типовая модель.rft", SearchOption.AllDirectories).FirstOrDefault();
                        if (!string.IsNullOrEmpty(found))
                            return found;
                    }
                    catch
                    {
                        // Ignore inaccessible directories and continue to lower-priority fallback
                    }
                }
            }

            // Final check over FindFamilyTemplateCandidates in case a custom path format matched directly
            foreach (var candidate in FindFamilyTemplateCandidates(ver, appTemplatePath, envOverride, commonAppData))
            {
                if (File.Exists(candidate))
                    return candidate;
            }

            return null;
        }

        private static List<string> DiscoverRegistryFamilyTemplateDirs(string revitVersion)
        {
            var dirs = new List<string>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            void AddDir(string raw)
            {
                if (string.IsNullOrWhiteSpace(raw)) return;
                string cleaned = Environment.ExpandEnvironmentVariables(raw.Trim());
                if (!string.IsNullOrWhiteSpace(cleaned) && seen.Add(cleaned))
                    dirs.Add(cleaned);
            }

            void InspectKey(RegistryKey rootKey, string subKeyPath)
            {
                try
                {
                    using (var key = rootKey.OpenSubKey(subKeyPath))
                    {
                        if (key == null) return;
                        AddDir(key.GetValue("FamilyTemplatePath") as string);
                        var dataLoc = key.GetValue("DataLocation") as string;
                        if (!string.IsNullOrWhiteSpace(dataLoc))
                            AddDir(Path.Combine(Environment.ExpandEnvironmentVariables(dataLoc.Trim()), "Family Templates"));

                        foreach (var childName in key.GetSubKeyNames())
                        {
                            try
                            {
                                using (var child = key.OpenSubKey(childName))
                                {
                                    if (child == null) continue;
                                    AddDir(child.GetValue("FamilyTemplatePath") as string);
                                    var childData = child.GetValue("DataLocation") as string;
                                    if (!string.IsNullOrWhiteSpace(childData))
                                        AddDir(Path.Combine(Environment.ExpandEnvironmentVariables(childData.Trim()), "Family Templates"));
                                }
                            }
                            catch { }
                        }
                    }
                }
                catch { }
            }

            InspectKey(Registry.LocalMachine, $@"SOFTWARE\Autodesk\Revit\{revitVersion}");
            InspectKey(Registry.CurrentUser, $@"SOFTWARE\Autodesk\Revit\Autodesk Revit {revitVersion}\Directories");
            InspectKey(Registry.CurrentUser, $@"SOFTWARE\Autodesk\Revit\{revitVersion}\Directories");
            InspectKey(Registry.CurrentUser, $@"SOFTWARE\Autodesk\Revit\{revitVersion}");

            return dirs;
        }

        internal static void ApplyParametersAndAnnotations(
            BimBuildContext b,
            Element elem,
            Dictionary<string, object> el,
            bool applyAnnotations,
            bool applyColors)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            if (el.TryGetValue("revit", out var revitObj) && revitObj is Dictionary<string, object> revitMap)
            {
                var worksetName = JsonCodec.GetString(revitMap, "workset");
                if (!string.IsNullOrWhiteSpace(worksetName))
                {
                    if (b.Doc.IsWorkshared)
                    {
                        if (b.WorksetsByName.TryGetValue(worksetName.Trim(), out var ws))
                        {
                            var wsParam = elem.get_Parameter(BuiltInParameter.ELEM_PARTITION_PARAM);
                            if (wsParam != null && !wsParam.IsReadOnly)
                            {
                                try { wsParam.Set(ws.Id.IntegerValue); }
                                catch (Exception ex)
                                {
                                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                    {
                                        ["source"] = "workset_applier",
                                        ["severity"] = "warning",
                                        ["sync_key"] = syncKey,
                                        ["message"] = $"Failed setting workset '{worksetName}': {ex.Message}"
                                    });
                                }
                            }
                        }
                        else
                        {
                            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "workset_applier",
                                ["severity"] = "warning",
                                ["sync_key"] = syncKey,
                                ["message"] = $"User workset '{worksetName}' not found in workshared document."
                            });
                        }
                    }
                    else
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "workset_applier",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Workset '{worksetName}' requested, but document is not workshared."
                        });
                    }
                }

                var phaseName = JsonCodec.GetString(revitMap, "phase");
                if (!string.IsNullOrWhiteSpace(phaseName))
                {
                    if (b.PhasesByName.TryGetValue(phaseName.Trim(), out var phase))
                    {
                        var phParam = elem.get_Parameter(BuiltInParameter.PHASE_CREATED);
                        if (phParam != null && !phParam.IsReadOnly)
                        {
                            try { phParam.Set(phase.Id); }
                            catch (Exception ex)
                            {
                                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["source"] = "phase_applier",
                                    ["severity"] = "warning",
                                    ["sync_key"] = syncKey,
                                    ["message"] = $"Failed setting phase '{phaseName}': {ex.Message}"
                                });
                            }
                        }
                    }
                    else
                    {
                        b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "phase_applier",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"Phase '{phaseName}' not found in document."
                        });
                    }
                }
            }

            if (el.TryGetValue("type_parameters", out var tpObj) && tpObj is Dictionary<string, object> typeParamMap && typeParamMap.Count > 0)
            {
                var typeId = elem.GetTypeId();
                var typeElem = (typeId != null && typeId != ElementId.InvalidElementId) ? b.Doc.GetElement(typeId) : null;
                if (typeElem != null)
                {
                    foreach (var kv in typeParamMap)
                        TrySetParameter(b, typeElem, kv.Key, kv.Value, syncKey);
                }
                else
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "parameter_applier",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Element {elem.Id.Value} has no ElementType; skipped type_parameters."
                    });
                }
            }

            if (el.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> paramMap)
            {
                foreach (var kv in paramMap)
                    TrySetParameter(b, elem, kv.Key, kv.Value, syncKey);
            }

            if ((applyAnnotations || applyColors) && el.TryGetValue("annotations", out var aObj) && aObj is IList<object> annList)
            {
                foreach (var item in annList)
                {
                    if (!(item is Dictionary<string, object> ann)) continue;

                    if (applyAnnotations && ann.TryGetValue("write_parameters", out var wpObj) && wpObj is Dictionary<string, object> wpMap)
                    {
                        foreach (var kv in wpMap)
                            TrySetParameter(b, elem, kv.Key, kv.Value, syncKey);
                    }

                    if (applyColors && b.Doc.ActiveView != null && ann.TryGetValue("color_rgb", out var cObj) && cObj is IList<object> rgb && rgb.Count == 3)
                    {
                        try
                        {
                            var color = new Color(
                                Convert.ToByte(rgb[0]),
                                Convert.ToByte(rgb[1]),
                                Convert.ToByte(rgb[2]));
                            var ogs = new OverrideGraphicSettings();
                            ogs.SetProjectionLineColor(color);
                            ogs.SetSurfaceForegroundPatternColor(color);
                            b.Doc.ActiveView.SetElementOverrides(elem.Id, ogs);
                        }
                        catch
                        {
                            // View may not support graphic overrides (e.g. schedule/sheet).
                        }
                    }
                }
            }
        }

        private static void TrySetParameter(BimBuildContext b, Element elem, string name, object value, string syncKey)
        {
            if (value == null) return;
            var param = elem.LookupParameter(name);
            if (param == null)
            {
                // BuiltIn fallback for common English keys on Russian Revit UI templates
                if (name.Equals("Mark", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_MARK);
                else if (name.Equals("Comments", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS);
                else if (name.Equals("Type Mark", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_MARK);
                else if (name.Equals("Type Comments", StringComparison.OrdinalIgnoreCase))
                    param = elem.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS);
            }

            if (param == null || param.IsReadOnly)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "parameter_applier",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Parameter '{name}' not found or read-only on element {elem.Id.Value}."
                });
                return;
            }

            try
            {
                switch (param.StorageType)
                {
                    case StorageType.String:
                        param.Set(Convert.ToString(value) ?? string.Empty);
                        break;
                    case StorageType.Integer:
                        param.Set(value is bool bv ? (bv ? 1 : 0) : Convert.ToInt32(value));
                        break;
                    case StorageType.Double:
                        if (value is Dictionary<string, object> unitVal && unitVal.TryGetValue("value", out var rawV))
                        {
                            double num = Convert.ToDouble(rawV);
                            var unit = (JsonCodec.GetString(unitVal, "unit", string.Empty) ?? string.Empty).ToLowerInvariant();
                            if (unit == "mm") num = UnitUtils.ConvertToInternalUnits(num, UnitTypeId.Millimeters);
                            else if (unit == "m") num = UnitUtils.ConvertToInternalUnits(num, UnitTypeId.Meters);
                            else if (unit == "deg") num = num * Math.PI / 180.0;
                            param.Set(num);
                        }
                        else
                        {
                            param.Set(Convert.ToDouble(value));
                        }
                        break;
                    case StorageType.ElementId:
                        param.Set(new ElementId(Convert.ToInt64(value)));
                        break;
                }
            }
            catch (Exception ex)
            {
                b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "parameter_applier",
                    ["severity"] = "warning",
                    ["sync_key"] = syncKey,
                    ["message"] = $"Failed setting parameter '{name}': {ex.Message}"
                });
            }
        }

        private static Level ResolveLevel(BimBuildContext b, string nameOrKey, string syncKey)
        {
            if (!string.IsNullOrEmpty(nameOrKey))
            {
                if (b.LevelsBySyncKey.TryGetValue(nameOrKey, out var byKey)) return byKey;
                if (b.LevelsByName.TryGetValue(nameOrKey, out var byName)) return byName;
            }
            if (b.FallbackTypes && b.LevelsByName.Count > 0)
            {
                var fb = b.LevelsByName.Values.OrderBy(l => l.Elevation).First();
                AddFallbackWarning(b, syncKey, "Level", nameOrKey, fb.Name);
                return fb;
            }
            var availLvls = b.LevelsByName.Keys.OrderBy(x => x, StringComparer.OrdinalIgnoreCase).Take(15).Cast<object>().ToList();
            throw new BimpipeException(
                "MISSING_LEVEL",
                $"Level '{nameOrKey}' not found in document.",
                hint: "Use an existing level name from context.available, define this level earlier in IR elements[], or pass --fallback-types.",
                retryable: false,
                syncKey: syncKey,
                field: "level",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["requested"] = nameOrKey ?? string.Empty,
                    ["available"] = availLvls
                });
        }

        private static WallType ResolveWallType(BimBuildContext b, string typeName, string syncKey, bool preferCurtain = false)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.WallTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            WallType fallback = preferCurtain
                ? (b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Curtain) ?? b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic))
                : (b.WallTypes.FirstOrDefault(t => t.Kind == WallKind.Basic) ?? b.WallTypes.FirstOrDefault());

            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fallback != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "WallType", typeName, fallback.Name);
                return fallback;
            }
            throw MissingTypeEx("WallType", typeName, syncKey, b.WallTypes.Select(t => t.Name));
        }

        private static ToposolidType ResolveToposolidType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.ToposolidTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.ToposolidTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "ToposolidType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("ToposolidType", typeName, syncKey, b.ToposolidTypes.Select(t => t.Name));
        }

        private static FloorType ResolveFloorType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.FloorTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.FloorTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "FloorType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("FloorType", typeName, syncKey, b.FloorTypes.Select(t => t.Name));
        }

        private static CeilingType ResolveCeilingType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.CeilingTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.CeilingTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "CeilingType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("CeilingType", typeName, syncKey, b.CeilingTypes.Select(t => t.Name));
        }

        private static RoofType ResolveRoofType(BimBuildContext b, string typeName, string syncKey)
        {
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = b.RoofTypes.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = b.RoofTypes.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "RoofType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("RoofType", typeName, syncKey, b.RoofTypes.Select(t => t.Name));
        }

        private static FamilySymbol ResolveFamilySymbol(
            BimBuildContext b,
            string familyName,
            string typeName,
            BuiltInCategory? preferredCategory,
            string syncKey,
            BuiltInCategory? altCategory = null)
        {
            IEnumerable<FamilySymbol> candidates = b.FamilySymbols;
            if (preferredCategory.HasValue)
            {
                var catMatches = b.FamilySymbols.Where(s =>
                    s.Category != null &&
                    (s.Category.Id.Value == (long)preferredCategory.Value ||
                     (altCategory.HasValue && s.Category.Id.Value == (long)altCategory.Value))).ToList();
                if (catMatches.Count > 0)
                    candidates = catMatches;
            }

            if (!string.IsNullOrEmpty(familyName) && !string.IsNullOrEmpty(typeName))
            {
                var exact = candidates.FirstOrDefault(s =>
                    string.Equals(s.FamilyName, familyName, StringComparison.OrdinalIgnoreCase) &&
                    string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }

            if (!string.IsNullOrEmpty(typeName))
            {
                var byType = candidates.FirstOrDefault(s => string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (byType != null) return byType;
            }

            if (!string.IsNullOrEmpty(familyName))
            {
                var byFam = candidates.FirstOrDefault(s => string.Equals(s.FamilyName, familyName, StringComparison.OrdinalIgnoreCase));
                if (byFam != null) return byFam;
            }

            var fb = candidates.FirstOrDefault();
            if ((b.FallbackTypes || (string.IsNullOrEmpty(familyName) && string.IsNullOrEmpty(typeName))) && fb != null)
            {
                if (!string.IsNullOrEmpty(familyName) || !string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "FamilySymbol", $"{familyName}:{typeName}", $"{fb.FamilyName}:{fb.Name}");
                return fb;
            }

            throw MissingTypeEx(
                "FamilySymbol",
                $"{familyName}:{typeName}",
                syncKey,
                candidates.Select(s => $"{s.FamilyName}:{s.Name}"));
        }

        private static ElementId ResolveMaterialId(BimBuildContext b, string matName, string syncKey)
        {
            if (string.IsNullOrWhiteSpace(matName))
                return ElementId.InvalidElementId;

            if (b.MaterialsByName.TryGetValue(matName.Trim(), out var mat))
                return mat.Id;

            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "material_resolver",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = $"Material '{matName}' not found in document; using default material."
            });
            return ElementId.InvalidElementId;
        }

        private static BimpipeException MissingTypeEx(string typeKind, string requested, string syncKey, IEnumerable<string> available)
        {
            var sample = available
                .Where(n => !string.IsNullOrWhiteSpace(n))
                .Distinct(StringComparer.OrdinalIgnoreCase)
                .OrderBy(n => n, StringComparer.OrdinalIgnoreCase)
                .Take(15)
                .Cast<object>()
                .ToList();

            return new BimpipeException(
                "MISSING_TYPE",
                $"{typeKind} '{requested}' not found in document.",
                hint: $"Pick an exact {typeKind} from context.available (or 'bimpipe pull --catalog'), or re-run with --fallback-types.",
                retryable: false,
                syncKey: syncKey,
                field: "type_name",
                context: new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type_kind"] = typeKind,
                    ["requested"] = requested ?? string.Empty,
                    ["available"] = sample
                });
        }

        private static void AddFallbackWarning(BimBuildContext b, string syncKey, string kind, string requested, string chosen)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "type_resolver",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = $"{kind} '{requested}' not found; fell back to '{chosen}'."
            });
        }

        private static double? TryGetOptionalDouble(Dictionary<string, object> dict, string key)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return null;
            try { return Convert.ToDouble(val); }
            catch { return null; }
        }

        private static double GetDouble(Dictionary<string, object> dict, string key, double fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToDouble(val); }
            catch { return fallback; }
        }
    }
}
