using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
#if !NET8_0_OR_GREATER
using System.Security.AccessControl;
using System.Security.Principal;
#endif
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;
using Autodesk.Revit.UI;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Asynchronous newline-delimited JSON-RPC server over Windows Named Pipe (\\.\pipe\bimmux-revit-<pid>).
    /// </summary>
    internal sealed class PipeServer : IDisposable
    {
        private readonly InstanceRegistry _registry;
        private readonly RevitExecutor _executor;
        private readonly CancellationTokenSource _cts = new CancellationTokenSource();
        private Task _acceptTask;
#if !NET8_0_OR_GREATER
        private bool _loggedAclFallback;
#endif

        public PipeServer(InstanceRegistry registry, RevitExecutor executor)
        {
            _registry = registry;
            _executor = executor;
        }

        public void Start()
        {
            _acceptTask = Task.Run(() => AcceptLoopAsync(_cts.Token));
            _registry.Log("PipeServer started on \\\\.\\pipe\\" + _registry.PipeName);
        }

        private NamedPipeServerStream CreateServerStream()
        {
#if NET8_0_OR_GREATER
            return new NamedPipeServerStream(
                _registry.PipeName,
                PipeDirection.InOut,
                NamedPipeServerStream.MaxAllowedServerInstances,
                PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
#else
            PipeSecurity pipeSecurity = null;
            try
            {
                using (var identity = WindowsIdentity.GetCurrent())
                {
                    if (identity?.User != null)
                    {
                        pipeSecurity = new PipeSecurity();
                        pipeSecurity.AddAccessRule(new PipeAccessRule(
                            identity.User,
                            PipeAccessRights.FullControl,
                            AccessControlType.Allow));
                    }
                    else if (!_loggedAclFallback)
                    {
                        _loggedAclFallback = true;
                        _registry.Log("WARN PipeServer could not resolve current WindowsIdentity user; falling back to default pipe ACL.");
                    }
                }
            }
            catch (Exception ex)
            {
                pipeSecurity = null;
                if (!_loggedAclFallback)
                {
                    _loggedAclFallback = true;
                    _registry.Log("WARN PipeServer PipeSecurity setup failed (" + ex.Message + "); falling back to default pipe ACL.");
                }
            }

            if (pipeSecurity != null)
            {
                return new NamedPipeServerStream(
                    _registry.PipeName,
                    PipeDirection.InOut,
                    NamedPipeServerStream.MaxAllowedServerInstances,
                    PipeTransmissionMode.Byte,
                    PipeOptions.Asynchronous,
                    65536,
                    65536,
                    pipeSecurity);
            }

            return new NamedPipeServerStream(
                _registry.PipeName,
                PipeDirection.InOut,
                NamedPipeServerStream.MaxAllowedServerInstances,
                PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous);
#endif
        }

        private async Task AcceptLoopAsync(CancellationToken ct)
        {
            while (!ct.IsCancellationRequested)
            {
                NamedPipeServerStream server = null;
                try
                {
                    server = CreateServerStream();

                    await server.WaitForConnectionAsync(ct).ConfigureAwait(false);
                    var connected = server;
                    server = null;
                    _ = Task.Run(() => HandleClientAsync(connected, ct), ct);
                }
                catch (OperationCanceledException)
                {
                    server?.Dispose();
                    break;
                }
                catch (Exception ex)
                {
                    server?.Dispose();
                    _registry.Log("WARN PipeServer accept error: " + ex.Message);
                    try { await Task.Delay(250, ct).ConfigureAwait(false); }
                    catch (OperationCanceledException) { break; }
                }
            }
        }

        private async Task HandleClientAsync(NamedPipeServerStream pipe, CancellationToken ct)
        {
            using (pipe)
            using (var reader = new StreamReader(pipe, new UTF8Encoding(false), false, 65536, leaveOpen: true))
            using (var writer = new StreamWriter(pipe, new UTF8Encoding(false), 65536, leaveOpen: true) { AutoFlush = true, NewLine = "\n" })
            {
                while (!ct.IsCancellationRequested && pipe.IsConnected)
                {
                    string line;
                    try
                    {
                        line = await reader.ReadLineAsync().ConfigureAwait(false);
                    }
                    catch
                    {
                        break;
                    }

                    if (line == null)
                        break;

                    if (string.IsNullOrWhiteSpace(line))
                        continue;

                    var response = await ProcessRequestLineAsync(line).ConfigureAwait(false);
                    try
                    {
                        await writer.WriteLineAsync(JsonCodec.Serialize(response)).ConfigureAwait(false);
                    }
                    catch
                    {
                        break;
                    }
                }
            }
        }

        private async Task<Dictionary<string, object>> ProcessRequestLineAsync(string line)
        {
            var sw = Stopwatch.StartNew();
            string reqId = null;
            string method = string.Empty;
            Dictionary<string, object> response = null;

            try
            {
                var req = JsonCodec.DeserializeObject(line);
                reqId = JsonCodec.GetString(req, "id", "0");
                method = (JsonCodec.GetString(req, "method", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                var paramObj = JsonCodec.GetObject(req, "params");

                switch (method)
                {
                    case "ping":
                        response = OkResponse(reqId, BuildPingResult(_registry), null, sw);
                        break;

                    case "info":
                        response = await HandleInfoAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "catalog":
                        response = await HandleCatalogAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "pull":
                        response = await HandlePullAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "plan":
                        response = await HandlePlanAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "apply":
                        response = await HandleApplyAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "new_document":
                        response = await HandleNewDocumentAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "open_document":
                        response = await HandleOpenDocumentAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "save_document":
                        response = await HandleSaveDocumentAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "capture_views":
                        response = await HandleCaptureViewsAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "export_catalog":
                        response = await HandleExportCatalogAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "batch_export":
                        response = await HandleBatchExportAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "pull_clash_geometry":
                        response = await HandlePullClashGeometryAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    case "drawing_qa":
                        response = await HandleDrawingQaAsync(reqId, paramObj, sw).ConfigureAwait(false);
                        break;

                    default:
                        response = ErrorResponse(
                            reqId,
                            "METHOD_NOT_FOUND",
                            $"Unknown RPC method '{method}'. Supported: ping, info, catalog, pull, plan, apply, capture_views, drawing_qa, export_catalog, batch_export, pull_clash_geometry, new_document, open_document, save_document.",
                            null,
                            sw,
                            hint: "Update Bimmux.RevitDaemon.dll via revit-daemon/install.ps1 if CLI and daemon versions differ.");
                        break;
                }
            }
            catch (Exception ex)
            {
                response = ErrorResponse(reqId ?? "0", "INVALID_REQUEST", ex.Message, null, sw, hint: "Ensure request is valid single-line JSON with 'id', 'method', and 'params'.");
            }

            bool isOk = response.TryGetValue("ok", out var okVal) && okVal is bool b && b;
            if (method != "ping" || !isOk)
                RecordRpcAudit(reqId ?? "0", method, response);

            return response;
        }

        private void RecordRpcAudit(string reqId, string method, Dictionary<string, object> resp)
        {
            bool ok = resp.TryGetValue("ok", out var okV) && okV is bool b && b;
            var evt = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["req_id"] = reqId,
                ["method"] = string.IsNullOrEmpty(method) ? "unknown" : method,
                ["ok"] = ok,
                ["latency_ms"] = resp.TryGetValue("latency_ms", out var lat) ? lat : 0.0
            };

            if (resp.TryGetValue("warnings", out var wObj) && wObj is IList<Dictionary<string, object>> wList)
            {
                evt["warnings_count"] = wList.Count;
                if (wList.Count > 0)
                {
                    var sample = new List<string>();
                    for (int i = 0; i < Math.Min(3, wList.Count); i++)
                        sample.Add(JsonCodec.GetString(wList[i], "message", string.Empty));
                    evt["warnings_sample"] = sample;
                }
            }

            if (!ok && resp.TryGetValue("error", out var errObj) && errObj is Dictionary<string, object> errMap)
            {
                evt["error_code"] = JsonCodec.GetString(errMap, "code", "REVIT_API_ERROR");
                evt["error_message"] = JsonCodec.GetString(errMap, "message", string.Empty);
                evt["retryable"] = JsonCodec.GetBool(errMap, "retryable", false);
                var hint = JsonCodec.GetString(errMap, "hint");
                if (!string.IsNullOrEmpty(hint)) evt["hint"] = hint;
            }
            else if (ok && resp.TryGetValue("result", out var resObj) && resObj is Dictionary<string, object> resMap)
            {
                var docTitle = JsonCodec.GetString(resMap, "document");
                if (!string.IsNullOrEmpty(docTitle)) evt["doc"] = docTitle;
                if (resMap.TryGetValue("summary", out var sumObj) && sumObj is Dictionary<string, object> sumMap)
                    evt["summary"] = sumMap;
                else if (method == "batch_export")
                {
                    evt["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["dry_run"] = JsonCodec.GetBool(resMap, "dry_run", false),
                        ["selected"] = JsonCodec.GetInt(resMap, "selected_count", 0),
                        ["planned"] = JsonCodec.GetInt(resMap, "planned_count", 0),
                        ["exported"] = JsonCodec.GetInt(resMap, "exported_count", 0)
                    };
                }
                else if (method == "capture_views")
                {
                    evt["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["view_name"] = JsonCodec.GetString(resMap, "view_name", string.Empty),
                        ["bytes"] = resMap.TryGetValue("file_size_bytes", out var fsb) ? fsb : 0L
                    };
                }

                // Capture failed sync_keys on partial apply
                if (resMap.TryGetValue("results", out var rListObj) && rListObj is IList<object> rList)
                {
                    var failedKeys = new List<string>();
                    foreach (var item in rList)
                    {
                        if (item is Dictionary<string, object> rd &&
                            string.Equals(JsonCodec.GetString(rd, "action"), "failed", StringComparison.OrdinalIgnoreCase))
                        {
                            failedKeys.Add(JsonCodec.GetString(rd, "sync_key", string.Empty));
                        }
                    }
                    if (failedKeys.Count > 0)
                        evt["failed_keys"] = failedKeys;
                }
            }

            _registry.LogEvent(evt);
        }

        internal static Dictionary<string, object> ReadProjectBasePointInfo(Document doc)
        {
            if (doc == null || doc.IsFamilyDocument)
                return null;
            try
            {
                var pbp = BasePoint.GetProjectBasePoint(doc);
                if (pbp == null)
                    return null;
                var pos = pbp.Position;
                double angleDeg = 0.0;
                try
                {
                    var ap = pbp.get_Parameter(BuiltInParameter.BASEPOINT_ANGLETON_PARAM);
                    if (ap != null && ap.HasValue)
                        angleDeg = Math.Round(ap.AsDouble() * 180.0 / Math.PI, 4);
                }
                catch { }
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["x_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(pos.X, UnitTypeId.Millimeters), 2),
                    ["y_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(pos.Y, UnitTypeId.Millimeters), 2),
                    ["z_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(pos.Z, UnitTypeId.Millimeters), 2),
                    ["angle_deg"] = angleDeg
                };
            }
            catch
            {
                return null;
            }
        }

        private async Task<Dictionary<string, object>> HandleInfoAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 3000);
            bool strictUi = JsonCodec.GetBool(paramObj, "strict_ui", false);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                _registry.SetInitialized(true);
                var app = uiapp.Application;
                var activeUiDoc = uiapp.ActiveUIDocument;
                var activeDoc = activeUiDoc?.Document;

                var docs = new List<object>();
                var docNames = new List<string>();
                foreach (Document d in app.Documents)
                {
                    if (d == null) continue;
                    if (!d.IsLinked)
                        docNames.Add(d.Title ?? string.Empty);
                    docs.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["title"] = d.Title ?? string.Empty,
                        ["path"] = d.PathName ?? string.Empty,
                        ["is_family"] = d.IsFamilyDocument,
                        ["is_linked"] = d.IsLinked,
                        ["is_workshared"] = d.IsWorkshared,
                        ["is_modified"] = d.IsModified,
                        ["is_active"] = activeDoc != null && d.Equals(activeDoc)
                    });
                }

                _registry.UpdateDocuments(activeDoc?.Title, docNames);

                Dictionary<string, object> activeDocInfo = null;
                if (activeDoc != null)
                {
                    var activeView = activeUiDoc.ActiveView;
                    bool guarded = GuardPolicy.IsProtected(activeDoc, Process.GetCurrentProcess().Id, app.VersionNumber, out var guardReason);
                    var basePointInfo = ReadProjectBasePointInfo(activeDoc);
                    activeDocInfo = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["title"] = activeDoc.Title ?? string.Empty,
                        ["path"] = activeDoc.PathName ?? string.Empty,
                        ["is_family"] = activeDoc.IsFamilyDocument,
                        ["is_workshared"] = activeDoc.IsWorkshared,
                        ["is_modified"] = activeDoc.IsModified,
                        ["is_read_only"] = activeDoc.IsReadOnly,
                        ["read_only_guarded"] = guarded,
                        ["read_only_reason"] = guardReason,
                        ["project_base_point"] = basePointInfo,
                        ["active_view"] = activeView != null
                            ? new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["id"] = activeView.Id.Value,
                                ["name"] = activeView.Name ?? string.Empty,
                                ["type"] = activeView.ViewType.ToString()
                            }
                            : null
                    };
                }

                var snap = _registry.BuildSnapshot(includeUptime: true);
                snap["ui_thread_dispatched"] = true;
                snap["active_document_info"] = activeDocInfo;
                snap["documents"] = docs;
                return snap;
            }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

            if (outcome.Ok)
                return OkResponse(reqId, outcome.Result, outcome.Warnings, sw);

            // Graceful fallback when Revit sits on Home Screen (0 open documents) where ExternalEvent may defer.
            if (!strictUi && outcome.ErrorCode == "REVIT_UI_TIMEOUT")
            {
                var fallback = _registry.BuildSnapshot(includeUptime: true);
                fallback["ui_thread_dispatched"] = false;
                fallback["home_screen_likely"] = Convert.ToInt32(fallback["open_documents_count"]) == 0;
                var warnings = new List<Dictionary<string, object>>
                {
                    new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "bimmux_daemon",
                        ["severity"] = "warning",
                        ["message"] = "Revit UI thread did not pump ExternalEvent within timeout (likely Home Screen with 0 open documents or active modal dialog); returned cached registry state."
                    }
                };
                return OkResponse(reqId, fallback, warnings, sw);
            }

            return ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleCatalogAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 10000);
            int limit = JsonCodec.GetInt(paramObj, "limit", 100);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                if (doc == null)
                    throw new InvalidOperationException("No active Revit document is open.");
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);

                var levels = new List<object>();
                foreach (Level lvl in new FilteredElementCollector(doc).OfClass(typeof(Level)))
                {
                    levels.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = lvl.Id.Value,
                        ["name"] = lvl.Name,
                        ["elevation_mm"] = Math.Round(UnitUtils.ConvertFromInternalUnits(lvl.ProjectElevation, UnitTypeId.Millimeters), 2)
                    });
                }

                var wallTypes = new List<object>();
                foreach (WallType wt in new FilteredElementCollector(doc).OfClass(typeof(WallType)))
                {
                    if (wallTypes.Count >= limit) break;
                    wallTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = wt.Id.Value,
                        ["family"] = wt.FamilyName ?? string.Empty,
                        ["name"] = wt.Name ?? string.Empty
                    });
                }

                var floorTypes = new List<object>();
                foreach (FloorType ft in new FilteredElementCollector(doc).OfClass(typeof(FloorType)))
                {
                    if (floorTypes.Count >= limit) break;
                    floorTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = ft.Id.Value,
                        ["family"] = ft.FamilyName ?? string.Empty,
                        ["name"] = ft.Name ?? string.Empty
                    });
                }

                var stairsTypes = new List<object>();
                foreach (StairsType st in new FilteredElementCollector(doc).OfClass(typeof(StairsType)))
                {
                    if (stairsTypes.Count >= limit) break;
                    stairsTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = st.Id.Value,
                        ["family"] = st.FamilyName ?? string.Empty,
                        ["name"] = st.Name ?? string.Empty
                    });
                }

                var railingTypes = new List<object>();
                foreach (RailingType rt in new FilteredElementCollector(doc).OfClass(typeof(RailingType)))
                {
                    if (railingTypes.Count >= limit) break;
                    railingTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = rt.Id.Value,
                        ["family"] = rt.FamilyName ?? string.Empty,
                        ["name"] = rt.Name ?? string.Empty
                    });
                }

                var familySymbols = new List<object>();
                foreach (FamilySymbol fs in new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)))
                {
                    if (familySymbols.Count >= limit) break;
                    familySymbols.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = fs.Id.Value,
                        ["category"] = fs.Category?.Name ?? string.Empty,
                        ["family"] = fs.FamilyName ?? string.Empty,
                        ["name"] = fs.Name ?? string.Empty
                    });
                }

                // Group loadable families with types & representative type/instance parameters (including Shared Parameter GUIDs)
                // so `bimmux map init` and `bimmux map check` can inspect any BIM department's Revit template or project.
                var repInstanceByFamilyId = new Dictionary<long, FamilyInstance>();
                foreach (FamilyInstance fi in new FilteredElementCollector(doc).OfClass(typeof(FamilyInstance)))
                {
                    var fId = fi.Symbol?.Family?.Id?.Value ?? 0;
                    if (fId != 0 && !repInstanceByFamilyId.ContainsKey(fId))
                        repInstanceByFamilyId[fId] = fi;
                }

                var families = new List<object>();
                foreach (Family fam in new FilteredElementCollector(doc).OfClass(typeof(Family)))
                {
                    if (families.Count >= limit) break;
                    if (fam == null || !fam.IsValidObject || fam.IsInPlace) continue;

                    var symIds = fam.GetFamilySymbolIds();
                    if (symIds == null || symIds.Count == 0) continue;

                    var typeNames = new List<string>();
                    FamilySymbol repSym = null;
                    foreach (var sid in symIds)
                    {
                        if (doc.GetElement(sid) is FamilySymbol fs && fs.IsValidObject)
                        {
                            if (repSym == null) repSym = fs;
                            if (typeNames.Count < 64 && !string.IsNullOrWhiteSpace(fs.Name))
                                typeNames.Add(fs.Name);
                        }
                    }
                    if (repSym == null) continue;

                    string bicName = string.Empty;
                    if (fam.FamilyCategory != null)
                    {
                        var bic = (BuiltInCategory)fam.FamilyCategory.Id.Value;
                        if (Enum.IsDefined(typeof(BuiltInCategory), bic))
                            bicName = bic.ToString();
                    }

                    bool isShared = false;
                    try
                    {
                        var sp = fam.get_Parameter(BuiltInParameter.FAMILY_SHARED);
                        isShared = sp != null && sp.AsInteger() == 1;
                    }
                    catch { }

                    var typeParams = ExtractCatalogParameters(repSym.Parameters);
                    var instParams = repInstanceByFamilyId.TryGetValue(fam.Id.Value, out var repInst)
                        ? ExtractCatalogParameters(repInst.Parameters)
                        : new List<object>();

                    families.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["id"] = fam.Id.Value,
                        ["name"] = fam.Name ?? string.Empty,
                        ["category"] = fam.FamilyCategory?.Name ?? string.Empty,
                        ["built_in_category"] = bicName,
                        ["placement_type"] = fam.FamilyPlacementType.ToString(),
                        ["is_shared"] = isShared,
                        ["types"] = typeNames,
                        ["type_params"] = typeParams,
                        ["instance_params"] = instParams
                    });
                }

                Dictionary<string, object> basePoint = ReadProjectBasePointInfo(doc);

                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["document"] = doc.Title ?? string.Empty,
                    ["project_base_point"] = basePoint,
                    ["levels_count"] = levels.Count,
                    ["levels"] = levels,
                    ["wall_types_count"] = wallTypes.Count,
                    ["wall_types"] = wallTypes,
                    ["floor_types_count"] = floorTypes.Count,
                    ["floor_types"] = floorTypes,
                    ["stairs_types_count"] = stairsTypes.Count,
                    ["stairs_types"] = stairsTypes,
                    ["railing_types_count"] = railingTypes.Count,
                    ["railing_types"] = railingTypes,
                    ["family_symbols_count"] = familySymbols.Count,
                    ["family_symbols"] = familySymbols,
                    ["families_count"] = families.Count,
                    ["families"] = families
                };
            }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

            if (outcome.Ok)
                return OkResponse(reqId, outcome.Result, outcome.Warnings, sw);

            return ErrorResponse(reqId, outcome, sw);
        }

        private static List<object> ExtractCatalogParameters(ParameterSet paramSet)
        {
            var result = new List<object>();
            if (paramSet == null)
                return result;

            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var ordered = new List<Dictionary<string, object>>();
            foreach (Parameter p in paramSet)
            {
                if (p == null || p.Definition == null)
                    continue;
                string name = p.Definition.Name;
                if (string.IsNullOrWhiteSpace(name))
                    continue;
                string guidStr = string.Empty;
                if (p.IsShared)
                {
                    try { guidStr = p.GUID.ToString(); } catch { }
                }
                string dedupeKey = name + "|" + guidStr;
                if (!seen.Add(dedupeKey))
                    continue;

                var entry = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["name"] = name,
                    ["storage"] = p.StorageType.ToString(),
                    ["is_shared"] = p.IsShared,
                    ["read_only"] = p.IsReadOnly
                };
                if (!string.IsNullOrEmpty(guidStr))
                    entry["guid"] = guidStr;
                ordered.Add(entry);
            }

            ordered.Sort((a, b) => string.Compare(
                Convert.ToString(a["name"]),
                Convert.ToString(b["name"]),
                StringComparison.OrdinalIgnoreCase));

            foreach (var item in ordered)
                result.Add(item);
            return result;
        }

        private async Task<Dictionary<string, object>> HandlePullAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 30000);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);
            bool includeDrawings = JsonCodec.GetBool(paramObj, "include_drawings", false);
            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                if (doc == null)
                    throw new InvalidOperationException("No active Revit document is open.");
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                return SyncEngine.Pull(doc, paramObj, includeDrawings);
            }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private static Dictionary<string, object> ResolveIrPayload(
            Dictionary<string, object> paramObj,
            out string tempFileToCleanup)
        {
            tempFileToCleanup = null;
            string irPath = JsonCodec.GetString(paramObj, "ir_path", string.Empty);
            if (string.IsNullOrWhiteSpace(irPath))
                return JsonCodec.GetObject(paramObj, "ir");

            irPath = irPath.Trim();
            if (!File.Exists(irPath))
                throw new FileNotFoundException($"Out-of-band IR file not found: '{irPath}'.", irPath);

            if (JsonCodec.GetBool(paramObj, "delete_after_read", false))
                tempFileToCleanup = irPath;

            string raw = File.ReadAllText(irPath, Encoding.UTF8);
            return ParseIrOrNdjson(raw);
        }

        private static Dictionary<string, object> ParseIrOrNdjson(string raw)
        {
            string text = (raw ?? string.Empty).TrimStart('\uFEFF').Trim();
            if (string.IsNullOrEmpty(text))
                throw new FormatException("Out-of-band Scene/BIM IR payload is empty.");

            Exception firstEx;
            try
            {
                var single = JsonCodec.DeserializeObject(text);
                if (single.ContainsKey("schema_version") && !single.ContainsKey("elements"))
                    single["elements"] = new List<object>();
                return single;
            }
            catch (Exception ex)
            {
                firstEx = ex;
            }

            using (var sr = new StringReader(text))
            {
                Dictionary<string, object> header = null;
                List<object> elements = null;
                int lineNo = 0;
                int nonEmptyCount = 0;
                string line;

                while ((line = sr.ReadLine()) != null)
                {
                    lineNo++;
                    string trimmed = line.Trim();
                    if (trimmed.Length == 0)
                        continue;
                    nonEmptyCount++;

                    if (header == null)
                    {
                        try
                        {
                            header = JsonCodec.DeserializeObject(trimmed);
                        }
                        catch
                        {
                            throw new FormatException("Invalid Scene/BIM IR JSON: " + firstEx.Message, firstEx);
                        }

                        if (!header.ContainsKey("schema_version"))
                            throw new FormatException("Invalid Scene/BIM IR JSON: " + firstEx.Message, firstEx);

                        elements = new List<object>();
                        if (header.TryGetValue("elements", out var existingObj) && existingObj is IList<object> existingList)
                        {
                            foreach (var item in existingList)
                                elements.Add(item);
                        }
                    }
                    else
                    {
                        try
                        {
                            var el = JsonCodec.DeserializeObject(trimmed);
                            elements.Add(el);
                        }
                        catch (Exception ex)
                        {
                            throw new FormatException($"Invalid NDJSON element at line {lineNo}: {ex.Message}", ex);
                        }
                    }
                }

                if (header == null || nonEmptyCount < 2)
                    throw new FormatException("Invalid Scene/BIM IR JSON: " + firstEx.Message, firstEx);

                header["elements"] = elements;
                return header;
            }
        }

        private static void TryDeleteTempFile(string path)
        {
            if (string.IsNullOrWhiteSpace(path))
                return;
            try
            {
                if (File.Exists(path))
                    File.Delete(path);
            }
            catch
            {
                // Best-effort cleanup of out-of-band temp file
            }
        }

        private static List<string> ExtractStringListParam(Dictionary<string, object> paramObj, string key)
        {
            if (paramObj == null || !paramObj.TryGetValue(key, out var raw) || !(raw is IList<object> list) || list.Count == 0)
                return null;
            var res = new List<string>();
            foreach (var item in list)
            {
                var s = Convert.ToString(item)?.Trim();
                if (!string.IsNullOrEmpty(s))
                    res.Add(s);
            }
            return res.Count > 0 ? res : null;
        }

        private static Dictionary<string, object> ResolveBaselinePayload(
            Dictionary<string, object> paramObj,
            out string tempFileToCleanup)
        {
            tempFileToCleanup = null;
            if (paramObj == null)
                return null;

            string baselinePath = JsonCodec.GetString(paramObj, "baseline_path", string.Empty);
            if (!string.IsNullOrWhiteSpace(baselinePath))
            {
                baselinePath = baselinePath.Trim();
                if (!File.Exists(baselinePath))
                    throw new FileNotFoundException($"Out-of-band baseline IR file not found: '{baselinePath}'.", baselinePath);

                if (JsonCodec.GetBool(paramObj, "baseline_delete_after_read", false))
                    tempFileToCleanup = baselinePath;

                string raw = File.ReadAllText(baselinePath, Encoding.UTF8);
                return ParseIrOrNdjson(raw);
            }

            var baselineIr = JsonCodec.FindObject(paramObj, "baseline_ir");
            if (baselineIr != null)
                return baselineIr;

            if (paramObj.TryGetValue("baseline_elements", out var elObj) && elObj is IList<object> elList)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["schema_version"] = "0.3",
                    ["units"] = JsonCodec.GetString(paramObj, "baseline_units", "mm") ?? "mm",
                    ["elements"] = elList
                };
            }

            return null;
        }

        private async Task<Dictionary<string, object>> HandlePlanAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 30000);
            bool prune = JsonCodec.GetBool(paramObj, "prune", false);
            bool fallbackTypes = JsonCodec.GetBool(paramObj, "fallback_types", false);
            bool applyAnnotations = JsonCodec.GetBool(paramObj, "apply_annotations", true);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);
            string sharedParamsPath = JsonCodec.GetString(paramObj, "shared_params", string.Empty);
            string familyPolicy = JsonCodec.GetString(paramObj, "family_policy", NativeFamilyPolicyHelper.PolicyExisting);
            bool keepExistingLevels = JsonCodec.GetBool(paramObj, "keep_existing_levels", false);
            var onlyPatterns = ExtractStringListParam(paramObj, "only_patterns");
            var unmatchedIrOnlyPatterns = ExtractStringListParam(paramObj, "unmatched_ir_only_patterns");
            var explicitDeleteKeys = ExtractStringListParam(paramObj, "explicit_delete_keys");

            string tempFileToCleanup = null;
            string baselineTempToCleanup = null;
            try
            {
                Dictionary<string, object> ir;
                Dictionary<string, object> baselineIr;
                try
                {
                    ir = ResolveIrPayload(paramObj, out tempFileToCleanup);
                    baselineIr = ResolveBaselinePayload(paramObj, out baselineTempToCleanup);
                }
                catch (Exception ex)
                {
                    return ErrorResponse(
                        reqId,
                        "INVALID_PARAMS",
                        ex.Message,
                        null,
                        sw,
                        hint: "Ensure 'ir' and optional 'baseline_ir'/'baseline_path' are valid Scene/BIM IR payloads.");
                }

                var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
                {
                    var doc = uiapp.ActiveUIDocument?.Document;
                    if (doc == null)
                        throw new InvalidOperationException("No active Revit document is open.");
                    GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                    return SyncEngine.Plan(doc, ir, prune, fallbackTypes, applyAnnotations, onlyPatterns, unmatchedIrOnlyPatterns, sharedParamsPath, familyPolicy, baselineIr, explicitDeleteKeys, keepExistingLevels);
                }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

                return outcome.Ok
                    ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                    : ErrorResponse(reqId, outcome, sw);
            }
            finally
            {
                TryDeleteTempFile(tempFileToCleanup);
                TryDeleteTempFile(baselineTempToCleanup);
            }
        }

        private async Task<Dictionary<string, object>> HandleApplyAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 120000);
            bool prune = JsonCodec.GetBool(paramObj, "prune", false);
            bool fallbackTypes = JsonCodec.GetBool(paramObj, "fallback_types", false);
            bool applyAnnotations = JsonCodec.GetBool(paramObj, "apply_annotations", true);
            bool applyColors = JsonCodec.GetBool(paramObj, "apply_colors", false);
            string baseDir = JsonCodec.GetString(paramObj, "base_dir", string.Empty);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);
            string sharedParamsPath = JsonCodec.GetString(paramObj, "shared_params", string.Empty);
            string familyPolicy = JsonCodec.GetString(paramObj, "family_policy", NativeFamilyPolicyHelper.PolicyExisting);
            bool allowLossy = JsonCodec.GetBool(paramObj, "allow_lossy", false);
            bool bisectOnRollback = JsonCodec.GetBool(paramObj, "bisect_on_rollback", false);
            bool keepExistingLevels = JsonCodec.GetBool(paramObj, "keep_existing_levels", false);
            bool keepGoing = JsonCodec.GetBool(paramObj, "keep_going", false);
            var onlyPatterns = ExtractStringListParam(paramObj, "only_patterns");
            var unmatchedIrOnlyPatterns = ExtractStringListParam(paramObj, "unmatched_ir_only_patterns");
            var explicitDeleteKeys = ExtractStringListParam(paramObj, "explicit_delete_keys");

            string tempFileToCleanup = null;
            string baselineTempToCleanup = null;
            try
            {
                Dictionary<string, object> ir;
                Dictionary<string, object> baselineIr;
                try
                {
                    ir = ResolveIrPayload(paramObj, out tempFileToCleanup);
                    baselineIr = ResolveBaselinePayload(paramObj, out baselineTempToCleanup);
                }
                catch (Exception ex)
                {
                    return ErrorResponse(
                        reqId,
                        "INVALID_PARAMS",
                        ex.Message,
                        null,
                        sw,
                        hint: "Ensure 'ir' and optional 'baseline_ir'/'baseline_path' are valid Scene/BIM IR payloads.");
                }

                int clampedTimeoutMs = Math.Max(1000, timeoutMs);
                var progress = new ApplyProgressTracker();
                var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
                {
                    var doc = uiapp.ActiveUIDocument?.Document;
                    if (doc == null)
                        throw new InvalidOperationException("No active Revit document is open.");
                    GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                    GuardPolicy.AssertWritable(doc, Process.GetCurrentProcess().Id, uiapp.Application.VersionNumber);
                    return SyncEngine.Apply(doc, ir, prune, fallbackTypes, applyAnnotations, applyColors, baseDir, warnings, progress, ApplyBatch.FromParams(paramObj), onlyPatterns, unmatchedIrOnlyPatterns, sharedParamsPath, bisectOnRollback, familyPolicy, allowLossy, baselineIr, explicitDeleteKeys, keepExistingLevels, keepGoing);
                }, timeoutMs: clampedTimeoutMs, suppressDialogs: true, progress: progress).ConfigureAwait(false);

                return outcome.Ok
                    ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                    : ErrorResponse(reqId, outcome, sw);
            }
            finally
            {
                TryDeleteTempFile(tempFileToCleanup);
                TryDeleteTempFile(baselineTempToCleanup);
            }
        }

        private async Task<Dictionary<string, object>> HandleNewDocumentAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 60000);
            string templatePath = JsonCodec.GetString(paramObj, "template", string.Empty);
            string savePath = JsonCodec.GetString(paramObj, "save_path", string.Empty);

            if (string.IsNullOrWhiteSpace(savePath))
                return ErrorResponse(reqId, "INVALID_PARAMS", "'save_path' is required for new_document.", null, sw);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var dir = Path.GetDirectoryName(savePath);
                if (!string.IsNullOrEmpty(dir))
                    Directory.CreateDirectory(dir);

                Document created;
                if (!string.IsNullOrWhiteSpace(templatePath) && File.Exists(templatePath))
                    created = uiapp.Application.NewProjectDocument(templatePath);
                else
                    created = uiapp.Application.NewProjectDocument(UnitSystem.Metric);

                var saveOpts = new SaveAsOptions { OverwriteExistingFile = true };
                created.SaveAs(savePath, saveOpts);
                created.Close(false);

                var active = uiapp.OpenAndActivateDocument(savePath);
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["title"] = active?.Document?.Title ?? string.Empty,
                    ["path"] = active?.Document?.PathName ?? savePath
                };
            }, timeoutMs: timeoutMs, suppressDialogs: true).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleOpenDocumentAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 60000);
            string path = JsonCodec.GetString(paramObj, "path", string.Empty);
            if (string.IsNullOrWhiteSpace(path) || !File.Exists(path))
                return ErrorResponse(reqId, "INVALID_PARAMS", $"Document path not found: '{path}'.", null, sw);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var active = uiapp.OpenAndActivateDocument(path);
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["title"] = active?.Document?.Title ?? string.Empty,
                    ["path"] = active?.Document?.PathName ?? path
                };
            }, timeoutMs: timeoutMs, suppressDialogs: true).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleSaveDocumentAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 60000);
            string path = JsonCodec.GetString(paramObj, "path", string.Empty);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                if (doc == null)
                    throw new InvalidOperationException("No active Revit document is open.");
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                GuardPolicy.AssertWritable(doc, Process.GetCurrentProcess().Id, uiapp.Application.VersionNumber);

                if (!string.IsNullOrWhiteSpace(path))
                {
                    var dir = Path.GetDirectoryName(path);
                    if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
                    doc.SaveAs(path, new SaveAsOptions { OverwriteExistingFile = true });
                }
                else
                {
                    doc.Save();
                }

                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["title"] = doc.Title ?? string.Empty,
                    ["path"] = doc.PathName ?? path
                };
            }, timeoutMs: timeoutMs, suppressDialogs: true).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleCaptureViewsAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 60000);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);
            string viewMode = (JsonCodec.GetString(paramObj, "view_mode", "iso3d") ?? "iso3d").Trim().ToLowerInvariant();
            bool mutatesView = viewMode != "active" && viewMode != "named";

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                if (mutatesView)
                    GuardPolicy.AssertWritable(doc, Process.GetCurrentProcess().Id, uiapp.Application.VersionNumber);
                return ViewCapturer.Capture(uiapp, paramObj, warnings);
            }, timeoutMs: timeoutMs, suppressDialogs: true).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleExportCatalogAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 20000);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                return BatchExporter.BuildCatalog(doc, paramObj);
            }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleBatchExportAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            // Large multi-sheet PDF/DWG/IFC batches can take minutes; default 10 min timeout
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 600000);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                return BatchExporter.Execute(doc, paramObj, warnings);
            }, timeoutMs: timeoutMs, suppressDialogs: true).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandlePullClashGeometryAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 120000);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                return ClashGeometryExtractor.ExtractToFile(doc, paramObj);
            }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        private async Task<Dictionary<string, object>> HandleDrawingQaAsync(
            string reqId,
            Dictionary<string, object> paramObj,
            Stopwatch sw)
        {
            int timeoutMs = JsonCodec.GetInt(paramObj, "timeout_ms", 30000);
            string expectedDoc = JsonCodec.GetString(paramObj, "expected_doc", string.Empty);

            var outcome = await _executor.ExecuteAsync((uiapp, warnings) =>
            {
                var doc = uiapp.ActiveUIDocument?.Document;
                if (doc == null)
                    throw new InvalidOperationException("No active Revit document is open.");
                GuardPolicy.AssertExpectedDocument(doc, expectedDoc);
                return DrawingQa.RunAll(doc, paramObj);
            }, timeoutMs: timeoutMs, suppressDialogs: false).ConfigureAwait(false);

            return outcome.Ok
                ? OkResponse(reqId, outcome.Result, outcome.Warnings, sw)
                : ErrorResponse(reqId, outcome, sw);
        }

        internal static Dictionary<string, object> BuildPingResult(InstanceRegistry registry)
        {
            var snap = registry.BuildSnapshot(includeUptime: true);
            if (!snap.ContainsKey("protocol_version"))
                snap["protocol_version"] = InstanceRegistry.ProtocolVersion;
            return snap;
        }

        private static Dictionary<string, object> OkResponse(
            string id,
            Dictionary<string, object> result,
            List<Dictionary<string, object>> warnings,
            Stopwatch sw)
        {
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = id,
                ["ok"] = true,
                ["result"] = result,
                ["warnings"] = warnings ?? new List<Dictionary<string, object>>(),
                ["latency_ms"] = Math.Round(sw.Elapsed.TotalMilliseconds, 2)
            };
        }

        private static Dictionary<string, object> ErrorResponse(
            string id,
            ExecutionOutcome outcome,
            Stopwatch sw)
        {
            return ErrorResponse(
                id,
                outcome.ErrorCode,
                outcome.ErrorMessage,
                outcome.Warnings,
                sw,
                hint: outcome.ErrorHint,
                retryable: outcome.Retryable,
                context: outcome.ErrorContext);
        }

        private static Dictionary<string, object> ErrorResponse(
            string id,
            string code,
            string message,
            List<Dictionary<string, object>> warnings,
            Stopwatch sw,
            string hint = null,
            bool retryable = false,
            Dictionary<string, object> context = null)
        {
            var errDict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["code"] = code ?? "REVIT_API_ERROR",
                ["message"] = message ?? string.Empty,
                ["retryable"] = retryable
            };
            if (!string.IsNullOrWhiteSpace(hint))
                errDict["hint"] = hint;
            if (context != null && context.Count > 0)
                errDict["context"] = context;

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["id"] = id,
                ["ok"] = false,
                ["error"] = errDict,
                ["warnings"] = warnings ?? new List<Dictionary<string, object>>(),
                ["latency_ms"] = Math.Round(sw.Elapsed.TotalMilliseconds, 2)
            };
        }

        public void Dispose()
        {
            try { _cts.Cancel(); } catch { }
            try { _acceptTask?.Wait(500); } catch { }
            _cts.Dispose();
        }
    }
}
