using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Read-only world-space triangulated mesh + topology extractor for the Rust
    /// `bimmux clash` engine (parry3d-f64 + rstar + rayon).
    /// Streams meshes directly to a local temp JSON file so large models never hit
    /// Named Pipe or .NET 4.8 JavaScriptSerializer size limits.
    /// </summary>
    internal static class ClashGeometryExtractor
    {
        private const double FeetToMm = 304.8;
        private const double CuFeetToMm3 = 304.8 * 304.8 * 304.8;

        private static readonly BuiltInCategory[] DefaultCategories = new[]
        {
            BuiltInCategory.OST_Walls,
            BuiltInCategory.OST_Floors,
            BuiltInCategory.OST_Roofs,
            BuiltInCategory.OST_Ceilings,
            BuiltInCategory.OST_Columns,
            BuiltInCategory.OST_StructuralColumns,
            BuiltInCategory.OST_StructuralFraming,
            BuiltInCategory.OST_StructuralFoundation,
            BuiltInCategory.OST_Doors,
            BuiltInCategory.OST_Windows,
            BuiltInCategory.OST_Stairs,
            BuiltInCategory.OST_Ramps,
            BuiltInCategory.OST_StairsRailing,
            BuiltInCategory.OST_GenericModel,
            BuiltInCategory.OST_Mass,
            BuiltInCategory.OST_Furniture,
            BuiltInCategory.OST_Site,
            BuiltInCategory.OST_DuctCurves,
            BuiltInCategory.OST_DuctFitting,
            BuiltInCategory.OST_DuctAccessory,
            BuiltInCategory.OST_PipeCurves,
            BuiltInCategory.OST_PipeFitting,
            BuiltInCategory.OST_PipeAccessory,
            BuiltInCategory.OST_CableTray,
            BuiltInCategory.OST_Conduit,
            BuiltInCategory.OST_MechanicalEquipment,
            BuiltInCategory.OST_PlumbingFixtures,
            BuiltInCategory.OST_ElectricalEquipment,
            BuiltInCategory.OST_Toposolid
        };

        public static Dictionary<string, object> ExtractToFile(
            Document hostDoc,
            Dictionary<string, object> paramObj)
        {
            if (hostDoc == null)
                throw new BimmuxException("NO_ACTIVE_DOCUMENT", "No active Revit document is open.", "Open a Revit project before running `bimmux clash --revit`.");

            string outPath = JsonCodec.GetString(paramObj, "out_path", string.Empty);
            if (string.IsNullOrWhiteSpace(outPath))
                outPath = Path.Combine(Path.GetTempPath(), $"bimmux_clash_{Guid.NewGuid():N}.json");

            bool includeLinks = JsonCodec.GetBool(paramObj, "include_links", true);
            bool trackedOnly = JsonCodec.GetBool(paramObj, "tracked_only", false);
            bool verifyMode = JsonCodec.GetBool(paramObj, "verify_mode", false);
            double tessLevel = GetDoubleParam(paramObj, "tessellation_lod", 0.5);
            if (tessLevel < 0.05) tessLevel = 0.05;
            if (tessLevel > 1.0) tessLevel = 1.0;

            var catFilter = ParseCategoryFilter(paramObj);
            var syncKeyFilter = ParseStringSet(paramObj, "sync_keys");

            string dir = Path.GetDirectoryName(outPath);
            if (!string.IsNullOrEmpty(dir))
                Directory.CreateDirectory(dir);

            var geomOpts = new Options
            {
                DetailLevel = verifyMode ? ViewDetailLevel.Fine : ViewDetailLevel.Medium,
                ComputeReferences = false,
                IncludeNonVisibleObjects = false
            };

            int exportedCount = 0;
            long trianglesTotal = 0;
            int linksScanned = 0;

            // Pre-load bimmux track map for host doc
            var trackById = new Dictionary<long, string>();
            var trackedRecords = new Dictionary<string, TrackRecord>(StringComparer.Ordinal);
            try
            {
                trackedRecords = ElementTracker.ScanTrackedElements(hostDoc);
                foreach (var kv in trackedRecords)
                {
                    if (kv.Value != null)
                        trackById[kv.Value.ElementId] = kv.Key;
                }
            }
            catch { }

            using (var sw = new StreamWriter(outPath, false, new UTF8Encoding(false)))
            {
                sw.Write("{\"document\":");
                WriteJsonString(sw, hostDoc.Title ?? string.Empty);
                sw.Write(",\"units\":\"mm\"");
                WriteBasePointsJson(sw, hostDoc);
                sw.Write(",\"elements\":[");

                if (verifyMode)
                {
                    ExtractTrackedElementsForVerify(
                        hostDoc,
                        trackedRecords,
                        trackById,
                        syncKeyFilter,
                        geomOpts,
                        tessLevel,
                        sw,
                        ref exportedCount,
                        ref trianglesTotal);
                }
                else
                {
                    // 1. Host document elements
                    ExtractDocument(
                        hostDoc,
                        Transform.Identity,
                        string.Empty,
                        catFilter,
                        trackedOnly,
                        syncKeyFilter,
                        trackById,
                        geomOpts,
                        tessLevel,
                        sw,
                        ref exportedCount,
                        ref trianglesTotal);

                    // 2. Linked Revit models (RevitLinkInstance)
                    if (includeLinks && !trackedOnly)
                    {
                        var links = new FilteredElementCollector(hostDoc)
                            .OfClass(typeof(RevitLinkInstance))
                            .Cast<RevitLinkInstance>();

                        foreach (var link in links)
                        {
                            Document linkDoc = null;
                            try { linkDoc = link.GetLinkDocument(); } catch { }
                            if (linkDoc == null) continue;

                            linksScanned++;
                            Transform xf = Transform.Identity;
                            try { xf = link.GetTotalTransform(); } catch { }
                            string linkName = linkDoc.Title ?? link.Name ?? $"link_{IdToLong(link.Id)}";

                            ExtractDocument(
                                linkDoc,
                                xf,
                                linkName,
                                catFilter,
                                trackedOnly: false,
                                syncKeyFilter: null,
                                trackById: null,
                                geomOpts: geomOpts,
                                tessLevel: tessLevel,
                                sw: sw,
                                exportedCount: ref exportedCount,
                                trianglesTotal: ref trianglesTotal);
                        }
                    }
                }

                sw.Write("]}");
            }

            long fileSize = new FileInfo(outPath).Length;
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = hostDoc.Title ?? string.Empty,
                ["path"] = outPath,
                ["elements_exported"] = exportedCount,
                ["triangles_total"] = trianglesTotal,
                ["links_scanned"] = linksScanned,
                ["file_size_bytes"] = fileSize
            };
        }

        private static void WriteBasePointsJson(StreamWriter sw, Document doc)
        {
            if (doc == null || doc.IsFamilyDocument)
                return;
            try
            {
                var pbp = BasePoint.GetProjectBasePoint(doc);
                if (pbp != null)
                {
                    var pos = pbp.Position;
                    double angleDeg = 0.0;
                    try
                    {
                        var ap = pbp.get_Parameter(BuiltInParameter.BASEPOINT_ANGLETON_PARAM);
                        if (ap != null && ap.HasValue)
                            angleDeg = Math.Round(ap.AsDouble() * 180.0 / Math.PI, 4);
                    }
                    catch { }
                    sw.Write(",\"project_base_point\":{\"x_mm\":");
                    sw.Write(Math.Round(pos.X * FeetToMm, 3).ToString(CultureInfo.InvariantCulture));
                    sw.Write(",\"y_mm\":");
                    sw.Write(Math.Round(pos.Y * FeetToMm, 3).ToString(CultureInfo.InvariantCulture));
                    sw.Write(",\"z_mm\":");
                    sw.Write(Math.Round(pos.Z * FeetToMm, 3).ToString(CultureInfo.InvariantCulture));
                    sw.Write(",\"angle_deg\":");
                    sw.Write(angleDeg.ToString(CultureInfo.InvariantCulture));
                    sw.Write('}');
                }
            }
            catch { }

            try
            {
                var sp = BasePoint.GetSurveyPoint(doc);
                if (sp != null)
                {
                    var pos = sp.Position;
                    sw.Write(",\"survey_point\":{\"x_mm\":");
                    sw.Write(Math.Round(pos.X * FeetToMm, 3).ToString(CultureInfo.InvariantCulture));
                    sw.Write(",\"y_mm\":");
                    sw.Write(Math.Round(pos.Y * FeetToMm, 3).ToString(CultureInfo.InvariantCulture));
                    sw.Write(",\"z_mm\":");
                    sw.Write(Math.Round(pos.Z * FeetToMm, 3).ToString(CultureInfo.InvariantCulture));
                    sw.Write('}');
                }
            }
            catch { }
        }

        private static void ExtractTrackedElementsForVerify(
            Document doc,
            Dictionary<string, TrackRecord> trackedRecords,
            Dictionary<long, string> trackById,
            HashSet<string> syncKeyFilter,
            Options geomOpts,
            double tessLevel,
            StreamWriter sw,
            ref int exportedCount,
            ref long trianglesTotal)
        {
            foreach (var kv in trackedRecords.OrderBy(k => k.Key, StringComparer.Ordinal))
            {
                string syncKey = kv.Key;
                if (syncKeyFilter != null && syncKeyFilter.Count > 0 && !syncKeyFilter.Contains(syncKey))
                    continue;

                Element elem = kv.Value?.Element;
                if (elem == null || !elem.IsValidObject)
                    continue;

                long eid = IdToLong(elem.Id);
                var verts = new List<double>();
                var indices = new List<int>();
                double solidVolCuFt = 0.0;
                var materialNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                bool isCurtainWall = false;

                if (elem is Wall cw && cw.CurtainGrid != null)
                {
                    isCurtainWall = true;
                    CollectCurtainWallGeometryForVerify(
                        doc, cw, syncKey, trackById, geomOpts, tessLevel,
                        verts, indices, ref solidVolCuFt, materialNames);
                }
                else
                {
                    try
                    {
                        GeometryElement ge = elem.get_Geometry(geomOpts);
                        if (ge != null)
                            CollectGeometryWithVerifyInfo(doc, ge, Transform.Identity, tessLevel, verts, indices, ref solidVolCuFt, materialNames);
                    }
                    catch { }
                    CollectElementMaterialNames(doc, elem, materialNames);
                }

                bool hasGeom = verts.Count >= 9 && indices.Count >= 3;
                double solidVolMm3 = solidVolCuFt * CuFeetToMm3;
                double? computedVolMm3 = TryGetComputedVolumeMm3(elem);
                bool? roomBounding = RoomBoundingHelper.TryReadFromElement(elem);

                string bicName = GetBuiltInCategoryName(elem.Category);
                string kind = MapKind(elem, bicName);
                string levelName = ResolveLevelName(doc, elem);
                string elemName = !string.IsNullOrWhiteSpace(syncKey)
                    ? syncKey
                    : (!string.IsNullOrWhiteSpace(elem.Name) ? $"{elem.Name} [{eid}]" : $"{kind}_{eid}");
                string uid = elem.UniqueId ?? string.Empty;
                string ifcGuid = SafeIfcGuid(doc, elem.Id);
                string bodyId = $"host:{eid}";

                string hostId = null;
                if (elem is FamilyInstance fi && fi.Host != null)
                    hostId = $"host:{IdToLong(fi.Host.Id)}";

                var joinedIds = new List<string>();
                try
                {
                    var joined = JoinGeometryUtils.GetJoinedElements(doc, elem);
                    if (joined != null)
                    {
                        foreach (var jid in joined)
                            joinedIds.Add($"host:{IdToLong(jid)}");
                    }
                }
                catch { }

                string familyName = string.Empty;
                string typeName = string.Empty;
                try
                {
                    ElementId typeId = elem.GetTypeId();
                    if (typeId != null && typeId != ElementId.InvalidElementId && doc.GetElement(typeId) is ElementType et)
                    {
                        familyName = et.FamilyName ?? string.Empty;
                        typeName = et.Name ?? string.Empty;
                    }
                }
                catch { }

                var sortedMats = materialNames.OrderBy(m => m, StringComparer.OrdinalIgnoreCase).ToList();

                if (exportedCount > 0) sw.Write(',');
                sw.Write("{\"id\":");
                WriteJsonString(sw, bodyId);
                sw.Write(",\"sync_key\":");
                WriteJsonString(sw, syncKey);
                sw.Write(",\"element_id\":");
                sw.Write(eid.ToString(CultureInfo.InvariantCulture));
                sw.Write(",\"unique_id\":");
                WriteJsonString(sw, uid);
                sw.Write(",\"ifc_guid\":");
                WriteJsonString(sw, ifcGuid);
                sw.Write(",\"name\":");
                WriteJsonString(sw, elemName);
                sw.Write(",\"kind\":");
                WriteJsonString(sw, kind);
                sw.Write(",\"category\":");
                WriteJsonString(sw, bicName);
                sw.Write(",\"family_name\":");
                WriteJsonString(sw, familyName);
                sw.Write(",\"type_name\":");
                WriteJsonString(sw, typeName);
                sw.Write(",\"level\":");
                WriteJsonString(sw, levelName);
                sw.Write(",\"link_name\":\"\"");
                sw.Write(",\"has_geometry\":");
                sw.Write(hasGeom ? "true" : "false");
                sw.Write(",\"is_curtain_wall\":");
                sw.Write(isCurtainWall ? "true" : "false");
                if (roomBounding.HasValue)
                {
                    sw.Write(",\"room_bounding\":");
                    sw.Write(roomBounding.Value ? "true" : "false");
                }
                if (isCurtainWall && elem is Wall curtainWallElem)
                {
                    WriteCurtainTypeInfoJson(sw, doc, curtainWallElem, syncKey, trackById);
                }
                sw.Write(",\"solid_volume_mm3\":");
                sw.Write(Math.Round(solidVolMm3, 2).ToString(CultureInfo.InvariantCulture));
                if (computedVolMm3.HasValue)
                {
                    sw.Write(",\"computed_volume_mm3\":");
                    sw.Write(Math.Round(computedVolMm3.Value, 2).ToString(CultureInfo.InvariantCulture));
                }
                sw.Write(",\"materials\":[");
                for (int mi = 0; mi < sortedMats.Count; mi++)
                {
                    if (mi > 0) sw.Write(',');
                    WriteJsonString(sw, sortedMats[mi]);
                }
                sw.Write(']');
                if (hostId != null)
                {
                    sw.Write(",\"host_id\":");
                    WriteJsonString(sw, hostId);
                }
                if (joinedIds.Count > 0)
                {
                    sw.Write(",\"joined_ids\":[");
                    for (int ji = 0; ji < joinedIds.Count; ji++)
                    {
                        if (ji > 0) sw.Write(',');
                        WriteJsonString(sw, joinedIds[ji]);
                    }
                    sw.Write(']');
                }
                sw.Write(",\"vertices\":[");
                for (int vi = 0; vi < verts.Count; vi++)
                {
                    if (vi > 0) sw.Write(',');
                    sw.Write(Math.Round(verts[vi], 2).ToString(CultureInfo.InvariantCulture));
                }
                sw.Write("],\"indices\":[");
                for (int ii = 0; ii < indices.Count; ii++)
                {
                    if (ii > 0) sw.Write(',');
                    sw.Write(indices[ii].ToString(CultureInfo.InvariantCulture));
                }
                sw.Write("]}");

                exportedCount++;
                trianglesTotal += indices.Count / 3;
            }
        }

        private static void WriteCurtainTypeInfoJson(
            StreamWriter sw,
            Document doc,
            Wall wall,
            string wallSyncKey,
            Dictionary<long, string> trackById)
        {
            if (wall?.WallType == null)
                return;

            WallType wt = wall.WallType;
            string typeName = wt.Name ?? string.Empty;
            string panelTypeName = null;
            double? panelThicknessMm = null;

            try
            {
                var panelId = wt.get_Parameter(BuiltInParameter.AUTO_PANEL_WALL)?.AsElementId();
                if (panelId != null && panelId != ElementId.InvalidElementId && doc.GetElement(panelId) is ElementType pt)
                {
                    panelTypeName = pt.Name;
                    panelThicknessMm = BimBuilder.ReadCurtainPanelTypeThicknessMm(pt);
                }
            }
            catch { }

            if (!panelThicknessMm.HasValue && wall.CurtainGrid != null)
            {
                try
                {
                    foreach (var pid in wall.CurtainGrid.GetPanelIds())
                    {
                        if (pid == null || pid == ElementId.InvalidElementId)
                            continue;
                        if (doc.GetElement(pid) is Panel p && p.PanelType != null)
                        {
                            double? th = BimBuilder.ReadCurtainPanelTypeThicknessMm(p.PanelType);
                            if (th.HasValue)
                            {
                                panelThicknessMm = th;
                                break;
                            }
                        }
                    }
                }
                catch { }
            }

            var mullionCounts = new SortedDictionary<string, int>(StringComparer.Ordinal);
            var panelCounts = new SortedDictionary<string, int>(StringComparer.Ordinal);
            if (wall.CurtainGrid != null)
            {
                try
                {
                    var seenMullions = new HashSet<long>();
                    foreach (var mid in wall.CurtainGrid.GetMullionIds())
                    {
                        if (mid == null || mid == ElementId.InvalidElementId || !seenMullions.Add(IdToLong(mid)))
                            continue;
                        if (doc.GetElement(mid) is Mullion m && m.MullionType != null && !string.IsNullOrWhiteSpace(m.MullionType.Name))
                        {
                            string mName = m.MullionType.Name.Trim();
                            mullionCounts[mName] = mullionCounts.TryGetValue(mName, out int c) ? c + 1 : 1;
                        }
                    }
                }
                catch { }

                try
                {
                    var seenPanels = new HashSet<long>();
                    foreach (var pid in wall.CurtainGrid.GetPanelIds())
                    {
                        if (pid == null || pid == ElementId.InvalidElementId)
                            continue;
                        long sid = IdToLong(pid);
                        if (trackById != null &&
                            trackById.TryGetValue(sid, out var subSk) &&
                            !string.IsNullOrEmpty(subSk) &&
                            !string.Equals(subSk, wallSyncKey, StringComparison.OrdinalIgnoreCase))
                        {
                            continue;
                        }
                        Element sub = doc.GetElement(pid);
                        if (sub == null || !sub.IsValidObject || BimBuilder.IsCurtainInsert(sub))
                            continue;
                        if (sub is Panel panel)
                        {
                            try
                            {
                                ElementId hostPanelId = panel.FindHostPanel();
                                if (hostPanelId != null && hostPanelId != ElementId.InvalidElementId)
                                {
                                    long hpid = IdToLong(hostPanelId);
                                    if (trackById != null &&
                                        trackById.TryGetValue(hpid, out var hpSk) &&
                                        !string.IsNullOrEmpty(hpSk) &&
                                        !string.Equals(hpSk, wallSyncKey, StringComparison.OrdinalIgnoreCase))
                                    {
                                        continue;
                                    }
                                    Element hosted = doc.GetElement(hostPanelId);
                                    if (hosted != null && hosted.IsValidObject)
                                        sub = hosted;
                                }
                            }
                            catch { }
                        }
                        if (BimBuilder.IsCurtainInsert(sub) || !seenPanels.Add(IdToLong(sub.Id)))
                            continue;
                        string pName = BimBuilder.GetCurtainPanelTypeName(sub);
                        if (!string.IsNullOrWhiteSpace(pName))
                        {
                            string trimmed = pName.Trim();
                            if (CurtainFidelityHelper.IsEmptyPanelTypeName(trimmed))
                                trimmed = "Empty";
                            panelCounts[trimmed] = panelCounts.TryGetValue(trimmed, out int c) ? c + 1 : 1;
                        }
                    }
                }
                catch { }
            }

            string ReadMullion(BuiltInParameter bip)
            {
                try
                {
                    var id = wt.get_Parameter(bip)?.AsElementId();
                    if (id == null || id == ElementId.InvalidElementId)
                        return null;
                    return (doc.GetElement(id) as ElementType)?.Name;
                }
                catch
                {
                    return null;
                }
            }

            void WriteNullableStringField(string key, string val)
            {
                sw.Write(",\"");
                sw.Write(key);
                sw.Write("\":");
                if (string.IsNullOrWhiteSpace(val))
                    sw.Write("null");
                else
                    WriteJsonString(sw, val.Trim());
            }

            void WriteCountMap(string key, SortedDictionary<string, int> map)
            {
                sw.Write(",\"");
                sw.Write(key);
                sw.Write("\":{");
                bool first = true;
                foreach (var kv in map)
                {
                    if (!first) sw.Write(',');
                    first = false;
                    WriteJsonString(sw, kv.Key);
                    sw.Write(':');
                    sw.Write(kv.Value.ToString(CultureInfo.InvariantCulture));
                }
                sw.Write('}');
            }

            sw.Write(",\"curtain_type_info\":{\"type_name\":");
            WriteJsonString(sw, typeName);
            WriteNullableStringField("panel_type", panelTypeName);
            sw.Write(",\"panel_thickness_mm\":");
            if (panelThicknessMm.HasValue && !double.IsNaN(panelThicknessMm.Value) && !double.IsInfinity(panelThicknessMm.Value))
                sw.Write(Math.Round(panelThicknessMm.Value, 2).ToString(CultureInfo.InvariantCulture));
            else
                sw.Write("null");
            WriteNullableStringField("v_interior_mullion", ReadMullion(BuiltInParameter.AUTO_MULLION_INTERIOR_VERT));
            WriteNullableStringField("v_border1_mullion", ReadMullion(BuiltInParameter.AUTO_MULLION_BORDER1_VERT));
            WriteNullableStringField("v_border2_mullion", ReadMullion(BuiltInParameter.AUTO_MULLION_BORDER2_VERT));
            WriteNullableStringField("h_interior_mullion", ReadMullion(BuiltInParameter.AUTO_MULLION_INTERIOR_HORIZ));
            WriteNullableStringField("h_border1_mullion", ReadMullion(BuiltInParameter.AUTO_MULLION_BORDER1_HORIZ));
            WriteNullableStringField("h_border2_mullion", ReadMullion(BuiltInParameter.AUTO_MULLION_BORDER2_HORIZ));
            sw.Write(",\"has_part_counts\":true");
            WriteCountMap("mullion_counts_by_type", mullionCounts);
            WriteCountMap("panel_counts_by_type", panelCounts);
            sw.Write('}');
        }

        private static void CollectCurtainWallGeometryForVerify(
            Document doc,
            Wall wall,
            string wallSyncKey,
            Dictionary<long, string> trackById,
            Options geomOpts,
            double tessLevel,
            List<double> verts,
            List<int> indices,
            ref double solidVolCuFt,
            HashSet<string> materialNames)
        {
            var grid = wall.CurtainGrid;
            if (grid == null)
                return;

            var subIds = new List<ElementId>();
            try
            {
                var mullions = grid.GetMullionIds();
                if (mullions != null) subIds.AddRange(mullions);
            }
            catch { }
            try
            {
                var panels = grid.GetPanelIds();
                if (panels != null) subIds.AddRange(panels);
            }
            catch { }

            foreach (var subId in subIds)
            {
                if (subId == null || subId == ElementId.InvalidElementId)
                    continue;
                long sid = IdToLong(subId);
                // Hosted curtain doors/windows carry their own sync_key and are verified separately.
                if (trackById != null &&
                    trackById.TryGetValue(sid, out var subSk) &&
                    !string.IsNullOrEmpty(subSk) &&
                    !string.Equals(subSk, wallSyncKey, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }

                Element sub = doc.GetElement(subId);
                if (sub == null || !sub.IsValidObject)
                    continue;

                if (sub is Panel panel)
                {
                    try
                    {
                        ElementId hostPanelId = panel.FindHostPanel();
                        if (hostPanelId != null && hostPanelId != ElementId.InvalidElementId)
                        {
                            long hpid = IdToLong(hostPanelId);
                            if (trackById != null &&
                                trackById.TryGetValue(hpid, out var hpSk) &&
                                !string.IsNullOrEmpty(hpSk) &&
                                !string.Equals(hpSk, wallSyncKey, StringComparison.OrdinalIgnoreCase))
                            {
                                continue;
                            }
                            Element hosted = doc.GetElement(hostPanelId);
                            if (hosted != null && hosted.IsValidObject)
                                sub = hosted;
                        }
                    }
                    catch { }
                }

                try
                {
                    GeometryElement ge = sub.get_Geometry(geomOpts);
                    if (ge != null)
                        CollectGeometryWithVerifyInfo(doc, ge, Transform.Identity, tessLevel, verts, indices, ref solidVolCuFt, materialNames);
                }
                catch { }
                CollectElementMaterialNames(doc, sub, materialNames);
            }
        }

        private static void CollectGeometryWithVerifyInfo(
            Document doc,
            GeometryElement geomElem,
            Transform xf,
            double tessLevel,
            List<double> verts,
            List<int> indices,
            ref double solidVolCuFt,
            HashSet<string> materialNames)
        {
            foreach (GeometryObject obj in geomElem)
            {
                if (obj is Solid solid && solid.Faces.Size > 0 && solid.Volume > 1e-9)
                {
                    solidVolCuFt += solid.Volume;
                    foreach (Face face in solid.Faces)
                    {
                        try
                        {
                            ElementId mid = face.MaterialElementId;
                            if (mid != null && mid != ElementId.InvalidElementId && doc.GetElement(mid) is Material mat && !string.IsNullOrWhiteSpace(mat.Name))
                                materialNames.Add(mat.Name.Trim());
                        }
                        catch { }

                        Mesh mesh = null;
                        try { mesh = face.Triangulate(tessLevel); } catch { }
                        if (mesh == null) continue;
                        AppendMesh(mesh, xf, verts, indices);
                    }
                }
                else if (obj is Mesh m && m.NumTriangles > 0)
                {
                    try
                    {
                        ElementId mid = m.MaterialElementId;
                        if (mid != null && mid != ElementId.InvalidElementId && doc.GetElement(mid) is Material mat && !string.IsNullOrWhiteSpace(mat.Name))
                            materialNames.Add(mat.Name.Trim());
                    }
                    catch { }
                    AppendMesh(m, xf, verts, indices);
                }
                else if (obj is GeometryInstance gi)
                {
                    try
                    {
                        var instGeom = gi.GetInstanceGeometry();
                        if (instGeom != null)
                            CollectGeometryWithVerifyInfo(doc, instGeom, xf, tessLevel, verts, indices, ref solidVolCuFt, materialNames);
                    }
                    catch { }
                }
            }
        }

        private static void CollectElementMaterialNames(Document doc, Element elem, HashSet<string> materialNames)
        {
            try
            {
                foreach (var mid in elem.GetMaterialIds(false))
                {
                    if (mid != null && mid != ElementId.InvalidElementId && doc.GetElement(mid) is Material mat && !string.IsNullOrWhiteSpace(mat.Name))
                        materialNames.Add(mat.Name.Trim());
                }
            }
            catch { }
            try
            {
                foreach (var mid in elem.GetMaterialIds(true))
                {
                    if (mid != null && mid != ElementId.InvalidElementId && doc.GetElement(mid) is Material mat && !string.IsNullOrWhiteSpace(mat.Name))
                        materialNames.Add(mat.Name.Trim());
                }
            }
            catch { }
        }

        private static double? TryGetComputedVolumeMm3(Element elem)
        {
            try
            {
                var p = elem.get_Parameter(BuiltInParameter.HOST_VOLUME_COMPUTED);
                if (p != null && p.HasValue && p.StorageType == StorageType.Double)
                {
                    double v = p.AsDouble();
                    if (v > 1e-9)
                        return v * CuFeetToMm3;
                }
            }
            catch { }
            return null;
        }

        private static void ExtractDocument(
            Document doc,
            Transform worldXf,
            string linkName,
            HashSet<BuiltInCategory> catFilter,
            bool trackedOnly,
            HashSet<string> syncKeyFilter,
            Dictionary<long, string> trackById,
            Options geomOpts,
            double tessLevel,
            StreamWriter sw,
            ref int exportedCount,
            ref long trianglesTotal)
        {
            var catIds = new List<ElementId>();
            foreach (var bic in catFilter)
                catIds.Add(new ElementId(bic));
            if (catIds.Count == 0)
                return;

            var filter = new ElementMulticategoryFilter(catIds);
            var collector = new FilteredElementCollector(doc)
                .WherePasses(filter)
                .WhereElementIsNotElementType();

            string scopePrefix = string.IsNullOrEmpty(linkName) ? "host" : ("link:" + linkName);

            foreach (Element elem in collector)
            {
                // A site boundary is a line on the ground, not a body: it crosses paving and walls by design.
                if (elem == null || elem.Category == null || BimBuilder.IsPropertyLine(elem)) continue;
                long eid = IdToLong(elem.Id);

                string syncKey = string.Empty;
                if (trackById != null && trackById.TryGetValue(eid, out var sk))
                    syncKey = sk;

                if (trackedOnly && string.IsNullOrEmpty(syncKey))
                    continue;
                if (syncKeyFilter != null && syncKeyFilter.Count > 0 && !syncKeyFilter.Contains(syncKey))
                    continue;

                var verts = new List<double>();
                var indices = new List<int>();
                try
                {
                    GeometryElement ge = elem.get_Geometry(geomOpts);
                    if (ge != null)
                        CollectGeometry(ge, worldXf, tessLevel, verts, indices);
                }
                catch
                {
                    continue;
                }

                if (verts.Count < 9 || indices.Count < 3)
                    continue;

                string bicName = GetBuiltInCategoryName(elem.Category);
                string kind = MapKind(elem, bicName);
                string levelName = ResolveLevelName(doc, elem);
                string elemName = !string.IsNullOrWhiteSpace(syncKey)
                    ? syncKey
                    : (!string.IsNullOrWhiteSpace(elem.Name) ? $"{elem.Name} [{eid}]" : $"{kind}_{eid}");
                string uid = elem.UniqueId ?? string.Empty;
                string ifcGuid = SafeIfcGuid(doc, elem.Id);
                string bodyId = $"{scopePrefix}:{eid}";

                string hostId = null;
                if (elem is FamilyInstance fi && fi.Host != null)
                    hostId = $"{scopePrefix}:{IdToLong(fi.Host.Id)}";

                var joinedIds = new List<string>();
                try
                {
                    var joined = JoinGeometryUtils.GetJoinedElements(doc, elem);
                    if (joined != null)
                    {
                        foreach (var jid in joined)
                            joinedIds.Add($"{scopePrefix}:{IdToLong(jid)}");
                    }
                }
                catch { }

                if (exportedCount > 0) sw.Write(',');
                sw.Write("{\"id\":");
                WriteJsonString(sw, bodyId);
                sw.Write(",\"sync_key\":");
                WriteJsonString(sw, syncKey);
                sw.Write(",\"element_id\":");
                sw.Write(eid.ToString(CultureInfo.InvariantCulture));
                sw.Write(",\"unique_id\":");
                WriteJsonString(sw, uid);
                sw.Write(",\"ifc_guid\":");
                WriteJsonString(sw, ifcGuid);
                sw.Write(",\"name\":");
                WriteJsonString(sw, elemName);
                sw.Write(",\"kind\":");
                WriteJsonString(sw, kind);
                sw.Write(",\"category\":");
                WriteJsonString(sw, bicName);
                sw.Write(",\"level\":");
                WriteJsonString(sw, levelName);
                sw.Write(",\"link_name\":");
                WriteJsonString(sw, linkName);
                if (hostId != null)
                {
                    sw.Write(",\"host_id\":");
                    WriteJsonString(sw, hostId);
                }
                if (joinedIds.Count > 0)
                {
                    sw.Write(",\"joined_ids\":[");
                    for (int ji = 0; ji < joinedIds.Count; ji++)
                    {
                        if (ji > 0) sw.Write(',');
                        WriteJsonString(sw, joinedIds[ji]);
                    }
                    sw.Write(']');
                }
                sw.Write(",\"vertices\":[");
                for (int vi = 0; vi < verts.Count; vi++)
                {
                    if (vi > 0) sw.Write(',');
                    sw.Write(Math.Round(verts[vi], 2).ToString(CultureInfo.InvariantCulture));
                }
                sw.Write("],\"indices\":[");
                for (int ii = 0; ii < indices.Count; ii++)
                {
                    if (ii > 0) sw.Write(',');
                    sw.Write(indices[ii].ToString(CultureInfo.InvariantCulture));
                }
                sw.Write("]}");

                exportedCount++;
                trianglesTotal += indices.Count / 3;
            }
        }

        private static void CollectGeometry(
            GeometryElement geomElem,
            Transform xf,
            double tessLevel,
            List<double> verts,
            List<int> indices)
        {
            foreach (GeometryObject obj in geomElem)
            {
                if (obj is Solid solid && solid.Faces.Size > 0 && solid.Volume > 1e-9)
                {
                    foreach (Face face in solid.Faces)
                    {
                        Mesh mesh = null;
                        try { mesh = face.Triangulate(tessLevel); } catch { }
                        if (mesh == null) continue;
                        AppendMesh(mesh, xf, verts, indices);
                    }
                }
                else if (obj is Mesh m && m.NumTriangles > 0)
                {
                    AppendMesh(m, xf, verts, indices);
                }
                else if (obj is GeometryInstance gi)
                {
                    try
                    {
                        var instGeom = gi.GetInstanceGeometry();
                        if (instGeom != null)
                            CollectGeometry(instGeom, xf, tessLevel, verts, indices);
                    }
                    catch { }
                }
            }
        }

        private static void AppendMesh(Mesh mesh, Transform xf, List<double> verts, List<int> indices)
        {
            int baseVert = verts.Count / 3;
            int nVerts = mesh.Vertices.Count;
            if (nVerts < 3) return;

            for (int i = 0; i < nVerts; i++)
            {
                XYZ p = xf.OfPoint(mesh.Vertices[i]);
                verts.Add(p.X * FeetToMm);
                verts.Add(p.Y * FeetToMm);
                verts.Add(p.Z * FeetToMm);
            }

            int nTris = mesh.NumTriangles;
            for (int t = 0; t < nTris; t++)
            {
                MeshTriangle tri = mesh.get_Triangle(t);
                int i0 = baseVert + (int)tri.get_Index(0);
                int i1 = baseVert + (int)tri.get_Index(1);
                int i2 = baseVert + (int)tri.get_Index(2);
                if (i0 != i1 && i1 != i2 && i0 != i2)
                {
                    indices.Add(i0);
                    indices.Add(i1);
                    indices.Add(i2);
                }
            }
        }

        private static HashSet<BuiltInCategory> ParseCategoryFilter(Dictionary<string, object> paramObj)
        {
            var requested = ParseStringSet(paramObj, "categories");
            var result = new HashSet<BuiltInCategory>();
            if (requested == null || requested.Count == 0 || requested.Contains("all"))
            {
                foreach (var c in DefaultCategories) result.Add(c);
                return result;
            }

            foreach (var raw in requested)
            {
                string key = raw.Trim();
                if (Enum.TryParse<BuiltInCategory>(key, true, out var parsed))
                {
                    result.Add(parsed);
                    continue;
                }
                switch (key.ToLowerInvariant())
                {
                    case "walls": result.Add(BuiltInCategory.OST_Walls); break;
                    case "floors": result.Add(BuiltInCategory.OST_Floors); break;
                    case "roofs": result.Add(BuiltInCategory.OST_Roofs); break;
                    case "ceilings": result.Add(BuiltInCategory.OST_Ceilings); break;
                    case "columns":
                        result.Add(BuiltInCategory.OST_Columns);
                        result.Add(BuiltInCategory.OST_StructuralColumns);
                        break;
                    case "beams":
                    case "framing":
                        result.Add(BuiltInCategory.OST_StructuralFraming);
                        break;
                    case "mep":
                        result.Add(BuiltInCategory.OST_DuctCurves);
                        result.Add(BuiltInCategory.OST_DuctFitting);
                        result.Add(BuiltInCategory.OST_PipeCurves);
                        result.Add(BuiltInCategory.OST_PipeFitting);
                        result.Add(BuiltInCategory.OST_CableTray);
                        result.Add(BuiltInCategory.OST_Conduit);
                        result.Add(BuiltInCategory.OST_MechanicalEquipment);
                        break;
                    case "directshapes":
                    case "generic":
                        result.Add(BuiltInCategory.OST_GenericModel);
                        break;
                    case "stairs":
                        result.Add(BuiltInCategory.OST_Stairs);
                        break;
                    case "ramps":
                        result.Add(BuiltInCategory.OST_Ramps);
                        break;
                    case "railings":
                        result.Add(BuiltInCategory.OST_StairsRailing);
                        break;
                }
            }

            if (result.Count == 0)
            {
                foreach (var c in DefaultCategories) result.Add(c);
            }
            return result;
        }

        private static HashSet<string> ParseStringSet(Dictionary<string, object> paramObj, string key)
        {
            if (paramObj == null || !paramObj.TryGetValue(key, out var raw) || !(raw is IList<object> list) || list.Count == 0)
                return null;
            var set = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (var item in list)
            {
                var s = Convert.ToString(item)?.Trim();
                if (!string.IsNullOrEmpty(s)) set.Add(s);
            }
            return set;
        }

        private static string GetBuiltInCategoryName(Category cat)
        {
            if (cat == null) return "OST_GenericModel";
            try
            {
                var bic = (BuiltInCategory)IdToLong(cat.Id);
                string name = Enum.GetName(typeof(BuiltInCategory), bic);
                if (!string.IsNullOrEmpty(name)) return name;
            }
            catch { }
            return cat.Name ?? "OST_GenericModel";
        }

        private static string MapKind(Element elem, string bicName)
        {
            if (elem is Wall) return "wall";
            if (elem is Floor) return "floor";
            if (elem is RoofBase) return "roof";
            if (elem is Ceiling) return "ceiling";
            if (elem is Stairs) return "stair";
            if (elem is Railing) return "railing";
            if (BimBuilder.IsPropertyLine(elem)) return "property_line";
            if (elem is DirectShape) return bicName == "OST_Ramps" ? "ramp" : (bicName == "OST_Stairs" ? "stair" : "direct_shape");
            switch (bicName)
            {
                case "OST_Columns":
                case "OST_StructuralColumns": return "column";
                case "OST_StructuralFraming": return "beam";
                case "OST_Stairs": return "stair";
                case "OST_Ramps": return "ramp";
                case "OST_StairsRailing": return "railing";
                case "OST_DuctCurves": return "duct";
                case "OST_PipeCurves": return "pipe";
                case "OST_CableTray": return "cable_tray";
                case "OST_Doors": return "door";
                case "OST_Windows": return "window";
                case "OST_Toposolid": return "toposolid";
                default: return "family_instance";
            }
        }

        private static string ResolveLevelName(Document doc, Element elem)
        {
            try
            {
                if (elem.LevelId != null && elem.LevelId != ElementId.InvalidElementId)
                {
                    var lvl = doc.GetElement(elem.LevelId) as Level;
                    if (lvl != null) return lvl.Name ?? string.Empty;
                }
                var p = elem.get_Parameter(BuiltInParameter.INSTANCE_REFERENCE_LEVEL_PARAM)
                    ?? elem.get_Parameter(BuiltInParameter.FAMILY_LEVEL_PARAM)
                    ?? elem.get_Parameter(BuiltInParameter.SCHEDULE_LEVEL_PARAM);
                if (p != null && p.StorageType == StorageType.ElementId)
                {
                    var lvl = doc.GetElement(p.AsElementId()) as Level;
                    if (lvl != null) return lvl.Name ?? string.Empty;
                }
            }
            catch { }
            return string.Empty;
        }

        private static string SafeIfcGuid(Document doc, ElementId id)
        {
            try
            {
                Guid g = ExportUtils.GetExportId(doc, id);
                return GuidToIfcBase64(g);
            }
            catch
            {
                return string.Empty;
            }
        }

        // Standard buildingSMART 22-char IFC Base64 GUID encoding
        private static readonly char[] IfcBase64Chars =
            "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$".ToCharArray();

        private static string GuidToIfcBase64(Guid guid)
        {
            byte[] b = guid.ToByteArray();
            uint[] num = new uint[6];
            num[0] = (uint)(b[3] << 24 | b[2] << 16 | b[1] << 8 | b[0]);
            num[1] = (uint)(b[5] << 8 | b[4]);
            num[2] = (uint)(b[7] << 8 | b[6]);
            num[3] = (uint)(b[8] << 8 | b[9]);
            num[4] = (uint)(b[10] << 8 | b[11]);
            num[5] = (uint)(b[12] << 24 | b[13] << 16 | b[14] << 8 | b[15]);

            var sb = new StringBuilder(22);
            AppendBase64(sb, num[0] >> 24, 2);
            AppendBase64(sb, num[0] & 0xFFFFFF, 4);
            AppendBase64(sb, (num[1] << 8) | (num[2] >> 8), 4);
            AppendBase64(sb, ((num[2] & 0xFF) << 16) | num[3], 4);
            AppendBase64(sb, (num[4] << 8) | (num[5] >> 24), 4);
            AppendBase64(sb, num[5] & 0xFFFFFF, 4);
            return sb.ToString();
        }

        private static void AppendBase64(StringBuilder sb, uint val, int len)
        {
            char[] buf = new char[len];
            for (int i = len - 1; i >= 0; i--)
            {
                buf[i] = IfcBase64Chars[val & 63];
                val >>= 6;
            }
            sb.Append(buf);
        }

        private static double GetDoubleParam(Dictionary<string, object> obj, string key, double fallback)
        {
            if (obj == null || !obj.TryGetValue(key, out var raw) || raw == null) return fallback;
            try { return Convert.ToDouble(raw, CultureInfo.InvariantCulture); }
            catch { return fallback; }
        }

        private static long IdToLong(ElementId id)
        {
            return id == null ? -1 : id.Value;
        }

        private static void WriteJsonString(StreamWriter sw, string s)
        {
            sw.Write('"');
            if (!string.IsNullOrEmpty(s))
            {
                for (int i = 0; i < s.Length; i++)
                {
                    char c = s[i];
                    switch (c)
                    {
                        case '"': sw.Write("\\\""); break;
                        case '\\': sw.Write("\\\\"); break;
                        case '\b': sw.Write("\\b"); break;
                        case '\f': sw.Write("\\f"); break;
                        case '\n': sw.Write("\\n"); break;
                        case '\r': sw.Write("\\r"); break;
                        case '\t': sw.Write("\\t"); break;
                        default:
                            if (c < 32) sw.Write($"\\u{(int)c:x4}");
                            else sw.Write(c);
                            break;
                    }
                }
            }
            sw.Write('"');
        }
    }
}
