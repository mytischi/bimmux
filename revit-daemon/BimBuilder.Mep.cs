using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;
using Autodesk.Revit.DB.Structure;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed MEP connector endpoint snapshot in millimeters for headless topological matching.
    /// Zero Revit API references so xUnit tests can exercise clustering without loading RevitAPI.dll.
    /// </summary>
    internal readonly struct MepEndpoint
    {
        public string ElementKey { get; }
        public int ConnectorIndex { get; }
        public double XMm { get; }
        public double YMm { get; }
        public double ZMm { get; }
        public double DirX { get; }
        public double DirY { get; }
        public double DirZ { get; }
        public string Domain { get; }

        public MepEndpoint(
            string elementKey,
            int connectorIndex,
            double xMm,
            double yMm,
            double zMm,
            double dirX,
            double dirY,
            double dirZ,
            string domain)
        {
            ElementKey = elementKey ?? string.Empty;
            ConnectorIndex = connectorIndex;
            XMm = xMm;
            YMm = yMm;
            ZMm = zMm;
            DirX = dirX;
            DirY = dirY;
            DirZ = dirZ;
            Domain = domain ?? string.Empty;
        }
    }

    /// <summary>
    /// Planned MEP fitting joint emitted by <see cref="MepTopologyMatcher"/>.
    /// For "elbow": Members = [a, b].
    /// For "tee": Members = [mainA, mainB, branch] (most collinear pair first).
    /// </summary>
    internal sealed class MepJointPlan
    {
        public string Kind { get; }
        public IReadOnlyList<MepEndpoint> Members { get; }

        public MepJointPlan(string kind, IReadOnlyList<MepEndpoint> members)
        {
            Kind = kind ?? string.Empty;
            Members = members ?? Array.Empty<MepEndpoint>();
        }
    }

    /// <summary>
    /// Pure, Revit-API-free topological MEP endpoint matcher.
    /// Clusters unconnected MEP endpoints of matching domain within toleranceMm and emits
    /// deterministic elbow (2-way non-collinear) and tee (3-way main+branch) joint plans.
    /// </summary>
    internal static class MepTopologyMatcher
    {
        public const double DefaultToleranceMm = 50.0;
        public const double CollinearDotThreshold = 0.98;

        public static List<MepJointPlan> FindJoints(
            IReadOnlyList<MepEndpoint> endpoints,
            double toleranceMm = DefaultToleranceMm)
        {
            var plans = new List<MepJointPlan>();
            if (endpoints == null || endpoints.Count < 2 || toleranceMm < 0.0)
                return plans;

            double tolSq = toleranceMm * toleranceMm;
            int n = endpoints.Count;
            var visited = new bool[n];

            for (int i = 0; i < n; i++)
            {
                if (visited[i]) continue;

                // BFS connected component of matching-domain endpoints within toleranceMm
                var cluster = new List<int>();
                var queue = new Queue<int>();
                visited[i] = true;
                queue.Enqueue(i);

                while (queue.Count > 0)
                {
                    int cur = queue.Dequeue();
                    cluster.Add(cur);
                    var a = endpoints[cur];

                    for (int j = 0; j < n; j++)
                    {
                        if (visited[j]) continue;
                        var b = endpoints[j];
                        if (!DomainsMatch(a.Domain, b.Domain)) continue;
                        if (string.Equals(a.ElementKey, b.ElementKey, StringComparison.Ordinal)) continue;

                        double dx = a.XMm - b.XMm;
                        double dy = a.YMm - b.YMm;
                        double dz = a.ZMm - b.ZMm;
                        double distSq = dx * dx + dy * dy + dz * dz;
                        if (distSq <= tolSq + 1e-9)
                        {
                            visited[j] = true;
                            queue.Enqueue(j);
                        }
                    }
                }

                // Deduplicate by ElementKey so a single short element can never pair with itself
                var members = new List<MepEndpoint>(cluster.Count);
                var seenKeys = new HashSet<string>(StringComparer.Ordinal);
                foreach (int idx in cluster)
                {
                    var ep = endpoints[idx];
                    if (seenKeys.Add(ep.ElementKey))
                        members.Add(ep);
                }

                if (members.Count == 2)
                {
                    double? dot = TryNormalizedDot(members[0], members[1]);
                    if (dot.HasValue && Math.Abs(dot.Value) < CollinearDotThreshold)
                    {
                        plans.Add(new MepJointPlan("elbow", new[] { members[0], members[1] }));
                    }
                }
                else if (members.Count == 3)
                {
                    // Find the most collinear pair (highest |dot|) as (mainA, mainB), remaining as branch.
                    double d01 = Math.Abs(TryNormalizedDot(members[0], members[1]) ?? 0.0);
                    double d02 = Math.Abs(TryNormalizedDot(members[0], members[2]) ?? 0.0);
                    double d12 = Math.Abs(TryNormalizedDot(members[1], members[2]) ?? 0.0);

                    MepEndpoint mainA, mainB, branch;
                    double branchDotA, branchDotB;
                    if (d01 >= d02 && d01 >= d12)
                    {
                        mainA = members[0];
                        mainB = members[1];
                        branch = members[2];
                        branchDotA = d02;
                        branchDotB = d12;
                    }
                    else if (d02 >= d01 && d02 >= d12)
                    {
                        mainA = members[0];
                        mainB = members[2];
                        branch = members[1];
                        branchDotA = d01;
                        branchDotB = d12;
                    }
                    else
                    {
                        mainA = members[1];
                        mainB = members[2];
                        branch = members[0];
                        branchDotA = d01;
                        branchDotB = d02;
                    }

                    // Skip degenerate case where all 3 endpoints are mutually collinear
                    if (branchDotA < CollinearDotThreshold || branchDotB < CollinearDotThreshold)
                        plans.Add(new MepJointPlan("tee", new[] { mainA, mainB, branch }));
                }
            }

            return plans;
        }

        private static bool DomainsMatch(string a, string b)
        {
            string na = (a ?? string.Empty).Trim();
            string nb = (b ?? string.Empty).Trim();
            return string.Equals(na, nb, StringComparison.OrdinalIgnoreCase);
        }

        private static double? TryNormalizedDot(MepEndpoint a, MepEndpoint b)
        {
            double la = Math.Sqrt(a.DirX * a.DirX + a.DirY * a.DirY + a.DirZ * a.DirZ);
            double lb = Math.Sqrt(b.DirX * b.DirX + b.DirY * b.DirY + b.DirZ * b.DirZ);
            if (la < 1e-9 || lb < 1e-9)
                return null;

            double dot = (a.DirX * b.DirX + a.DirY * b.DirY + a.DirZ * b.DirZ) / (la * lb);
            if (dot > 1.0) dot = 1.0;
            if (dot < -1.0) dot = -1.0;
            return dot;
        }
    }

    /// <summary>
    /// Native Revit MEP element builders (IR v0.2): Pipe, Duct, CableTray, Conduit,
    /// MEP Equipment, and automatic elbow/tee fitting connection via <see cref="MepTopologyMatcher"/>.
    /// Compatible with Revit 2024, 2025, and 2026.
    /// </summary>
    internal static partial class BimBuilder
    {
        private const double MmPerFoot = 304.8;

        // ------------------------------------------------------------------
        // Context-backed Upsert entry points called from BimBuilder.Upsert
        // ------------------------------------------------------------------

        private static BimApplyItemResult UpsertPipe(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var sysType = ResolvePipingSystemType(b, JsonCodec.GetString(el, "system_type"), syncKey);
            var pipeType = ResolvePipeType(b, JsonCodec.GetString(el, "type_name"), syncKey);

            var elem = CreateOrUpdatePipeCore(
                b.Doc,
                existing?.Element,
                el,
                b.Ctx,
                b.ShortCurveTol,
                level,
                sysType,
                pipeType,
                b.PipeInsulationTypes,
                (src, msg) => AddMepWarning(b.Warnings, src, syncKey, msg),
                out string action,
                b.Warnings,
                syncKey);

            return new BimApplyItemResult { Element = elem, Action = action };
        }

        private static BimApplyItemResult UpsertDuct(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            string shapeStr = (JsonCodec.GetString(el, "shape", "rectangular") ?? "rectangular").Trim().ToLowerInvariant();
            ConnectorProfileType targetProfile = ParseDuctProfile(shapeStr);
            var sysType = ResolveMechanicalSystemType(b, JsonCodec.GetString(el, "system_type"), syncKey);
            var ductType = ResolveDuctType(b, JsonCodec.GetString(el, "type_name"), targetProfile, syncKey);

            var elem = CreateOrUpdateDuctCore(
                b.Doc,
                existing?.Element,
                el,
                b.Ctx,
                b.ShortCurveTol,
                level,
                sysType,
                ductType,
                shapeStr,
                b.DuctInsulationTypes,
                (src, msg) => AddMepWarning(b.Warnings, src, syncKey, msg),
                out string action,
                b.Warnings,
                syncKey);

            return new BimApplyItemResult { Element = elem, Action = action };
        }

        private static BimApplyItemResult UpsertCableTray(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var trayType = ResolveCableTrayType(b, JsonCodec.GetString(el, "type_name"), syncKey);

            var elem = CreateOrUpdateCableTrayCore(
                b.Doc,
                existing?.Element,
                el,
                b.Ctx,
                b.ShortCurveTol,
                level,
                trayType,
                (src, msg) => AddMepWarning(b.Warnings, src, syncKey, msg),
                out string action,
                b.Warnings,
                syncKey);

            return new BimApplyItemResult { Element = elem, Action = action };
        }

        private static BimApplyItemResult UpsertConduit(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var conduitType = ResolveConduitType(b, JsonCodec.GetString(el, "type_name"), syncKey);

            var elem = CreateOrUpdateConduitCore(
                b.Doc,
                existing?.Element,
                el,
                b.Ctx,
                b.ShortCurveTol,
                level,
                conduitType,
                (src, msg) => AddMepWarning(b.Warnings, src, syncKey, msg),
                out string action,
                b.Warnings,
                syncKey);

            return new BimApplyItemResult { Element = elem, Action = action };
        }

        private static BimApplyItemResult UpsertMepEquipment(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var catName = JsonCodec.GetString(el, "category", "OST_MechanicalEquipment");
            if (!Enum.TryParse<BuiltInCategory>(catName, true, out var preferredCat))
                preferredCat = BuiltInCategory.OST_MechanicalEquipment;

            var symbol = ResolveMepEquipmentSymbol(
                b,
                JsonCodec.GetString(el, "family_name"),
                JsonCodec.GetString(el, "type_name"),
                preferredCat,
                syncKey);

            var elem = CreateOrUpdateMepEquipmentCore(
                b.Doc,
                existing?.Element,
                el,
                b.Ctx,
                level,
                symbol,
                out string action,
                b.Warnings,
                syncKey);

            var expectedLoc = b.Ctx.ToRevitXyz(GeometryConverter.GetList(el, "location"));
            VerifyPointPlacementAndWarn(b, elem, expectedLoc, syncKey, "mep_equipment");

            return new BimApplyItemResult { Element = elem, Action = action };
        }

        // ------------------------------------------------------------------
        // Standalone CreateOrUpdate* helpers (for direct callers / scripts)
        // ------------------------------------------------------------------

        internal static Element CreateOrUpdatePipe(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            double scale,
            Dictionary<string, Level> levels,
            List<string> warnings)
        {
            var ctx = BuildScaleCoordContext(scale);
            var level = ResolveDirectLevel(doc, levels, JsonCodec.GetString(el, "level"));
            var sysTypes = new FilteredElementCollector(doc).OfClass(typeof(PipingSystemType)).Cast<PipingSystemType>().ToList();
            var pipeTypes = new FilteredElementCollector(doc).OfClass(typeof(PipeType)).Cast<PipeType>().ToList();
            var insulTypes = new FilteredElementCollector(doc).OfClass(typeof(PipeInsulationType)).Cast<PipeInsulationType>().ToList();

            var sysType = MatchByNameOrFirst(sysTypes, t => t.Name, JsonCodec.GetString(el, "system_type"));
            var pipeType = MatchByNameOrFirst(pipeTypes, t => t.Name, JsonCodec.GetString(el, "type_name"));
            if (sysType == null) throw new InvalidOperationException("No PipingSystemType available in document.");
            if (pipeType == null) throw new InvalidOperationException("No PipeType available in document.");

            return CreateOrUpdatePipeCore(
                doc, existing, el, ctx, doc.Application.ShortCurveTolerance,
                level, sysType, pipeType, insulTypes,
                (_, msg) => warnings?.Add(msg), out _);
        }

        internal static Element CreateOrUpdateDuct(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            double scale,
            Dictionary<string, Level> levels,
            List<string> warnings)
        {
            var ctx = BuildScaleCoordContext(scale);
            var level = ResolveDirectLevel(doc, levels, JsonCodec.GetString(el, "level"));
            string shapeStr = (JsonCodec.GetString(el, "shape", "rectangular") ?? "rectangular").Trim().ToLowerInvariant();
            var targetProfile = ParseDuctProfile(shapeStr);

            var sysTypes = new FilteredElementCollector(doc).OfClass(typeof(MechanicalSystemType)).Cast<MechanicalSystemType>().ToList();
            var ductTypes = new FilteredElementCollector(doc).OfClass(typeof(DuctType)).Cast<DuctType>().ToList();
            var insulTypes = new FilteredElementCollector(doc).OfClass(typeof(DuctInsulationType)).Cast<DuctInsulationType>().ToList();

            var sysType = MatchByNameOrFirst(sysTypes, t => t.Name, JsonCodec.GetString(el, "system_type"));
            var reqType = JsonCodec.GetString(el, "type_name");
            var ductType = (!string.IsNullOrEmpty(reqType)
                ? ductTypes.FirstOrDefault(t => string.Equals(t.Name, reqType, StringComparison.OrdinalIgnoreCase))
                : null)
                ?? ductTypes.FirstOrDefault(t => t.Shape == targetProfile)
                ?? ductTypes.FirstOrDefault();

            if (sysType == null) throw new InvalidOperationException("No MechanicalSystemType available in document.");
            if (ductType == null) throw new InvalidOperationException("No DuctType available in document.");

            return CreateOrUpdateDuctCore(
                doc, existing, el, ctx, doc.Application.ShortCurveTolerance,
                level, sysType, ductType, shapeStr, insulTypes,
                (_, msg) => warnings?.Add(msg), out _);
        }

        internal static Element CreateOrUpdateCableTray(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            double scale,
            Dictionary<string, Level> levels,
            List<string> warnings)
        {
            var ctx = BuildScaleCoordContext(scale);
            var level = ResolveDirectLevel(doc, levels, JsonCodec.GetString(el, "level"));
            var trayTypes = new FilteredElementCollector(doc).OfClass(typeof(CableTrayType)).Cast<CableTrayType>().ToList();
            var trayType = MatchByNameOrFirst(trayTypes, t => t.Name, JsonCodec.GetString(el, "type_name"));
            if (trayType == null) throw new InvalidOperationException("No CableTrayType available in document.");

            return CreateOrUpdateCableTrayCore(
                doc, existing, el, ctx, doc.Application.ShortCurveTolerance,
                level, trayType, (_, msg) => warnings?.Add(msg), out _);
        }

        internal static Element CreateOrUpdateConduit(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            double scale,
            Dictionary<string, Level> levels,
            List<string> warnings)
        {
            var ctx = BuildScaleCoordContext(scale);
            var level = ResolveDirectLevel(doc, levels, JsonCodec.GetString(el, "level"));
            var conduitTypes = new FilteredElementCollector(doc).OfClass(typeof(ConduitType)).Cast<ConduitType>().ToList();
            var conduitType = MatchByNameOrFirst(conduitTypes, t => t.Name, JsonCodec.GetString(el, "type_name"));
            if (conduitType == null) throw new InvalidOperationException("No ConduitType available in document.");

            return CreateOrUpdateConduitCore(
                doc, existing, el, ctx, doc.Application.ShortCurveTolerance,
                level, conduitType, (_, msg) => warnings?.Add(msg), out _);
        }

        internal static Element CreateOrUpdateMepEquipment(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            double scale,
            Dictionary<string, Level> levels,
            List<string> warnings)
        {
            var ctx = BuildScaleCoordContext(scale);
            var level = ResolveDirectLevel(doc, levels, JsonCodec.GetString(el, "level"));
            var catName = JsonCodec.GetString(el, "category", "OST_MechanicalEquipment");
            if (!Enum.TryParse<BuiltInCategory>(catName, true, out var preferredCat))
                preferredCat = BuiltInCategory.OST_MechanicalEquipment;

            var symbols = new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();
            string famName = JsonCodec.GetString(el, "family_name");
            string typeName = JsonCodec.GetString(el, "type_name");

            var catSymbols = symbols.Where(s => s.Category != null && s.Category.Id.Value == (long)preferredCat).ToList();
            IEnumerable<FamilySymbol> pool = catSymbols.Count > 0 ? catSymbols : symbols;

            FamilySymbol symbol = null;
            if (!string.IsNullOrEmpty(famName) && !string.IsNullOrEmpty(typeName))
                symbol = pool.FirstOrDefault(s => string.Equals(s.FamilyName, famName, StringComparison.OrdinalIgnoreCase) && string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
            if (symbol == null && !string.IsNullOrEmpty(typeName))
                symbol = pool.FirstOrDefault(s => string.Equals(s.Name, typeName, StringComparison.OrdinalIgnoreCase));
            if (symbol == null && !string.IsNullOrEmpty(famName))
                symbol = pool.FirstOrDefault(s => string.Equals(s.FamilyName, famName, StringComparison.OrdinalIgnoreCase));
            if (symbol == null)
                symbol = pool.FirstOrDefault();

            if (symbol == null)
            {
                warnings?.Add($"No FamilySymbol available for MEP equipment category '{preferredCat}'.");
                throw new InvalidOperationException($"No FamilySymbol available for MEP equipment category '{preferredCat}'.");
            }

            return CreateOrUpdateMepEquipmentCore(doc, existing, el, ctx, level, symbol, out _);
        }

        // ------------------------------------------------------------------
        // Core shared MEP create / in-place update implementations
        // ------------------------------------------------------------------

        private static Element CreateOrUpdatePipeCore(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            CoordContext ctx,
            double shortCurveTol,
            Level level,
            PipingSystemType sysType,
            PipeType pipeType,
            IList<PipeInsulationType> insulTypes,
            Action<string, string> warn,
            out string action,
            List<Dictionary<string, object>> structuredWarnings = null,
            string syncKey = null)
        {
            ExtractMepEndpoints(el, ctx, shortCurveTol, out XYZ p0, out XYZ p1);

            Pipe pipe = null;
            action = "created";
            bool recreated = false;

            if (existing is Pipe existingPipe)
            {
                try
                {
                    if (existingPipe.GetTypeId() != pipeType.Id)
                        existingPipe.ChangeTypeId(pipeType.Id);

                    TrySetPipeSystemType(existingPipe, sysType.Id);
                    TrySetMepStartLevel(existingPipe, level.Id);

                    if (existingPipe.Location is LocationCurve lc)
                        lc.Curve = Line.CreateBound(p0, p1);

                    pipe = existingPipe;
                    action = "updated_in_place";
                }
                catch (Exception ex)
                {
                    warn?.Invoke("mep_pipe", $"In-place Pipe update failed ({ex.Message}); recreating element.");
                    WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existingPipe, syncKey);
                    doc.Delete(existingPipe.Id);
                    recreated = true;
                }
            }
            else if (existing != null)
            {
                WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existing, syncKey);
                doc.Delete(existing.Id);
                recreated = true;
            }

            if (pipe == null)
            {
                pipe = Pipe.Create(doc, sysType.Id, pipeType.Id, level.Id, p0, p1);
                action = recreated ? "recreated" : "created";
            }

            double? diamMm = TryGetOptionalDouble(el, "diameter_mm");
            if (diamMm.HasValue && diamMm.Value > 0.0)
            {
                double diamFt = UnitUtils.ConvertToInternalUnits(diamMm.Value, UnitTypeId.Millimeters);
                TrySetDoubleParam(pipe, BuiltInParameter.RBS_PIPE_DIAMETER_PARAM, diamFt, warn, "mep_pipe");
            }

            double? insulMm = TryGetOptionalDouble(el, "insulation_mm");
            if (insulMm.HasValue)
            {
                ApplyPipeInsulation(doc, pipe, insulMm.Value, JsonCodec.GetString(el, "insulation_type"), insulTypes, warn);
            }

            return pipe;
        }

        private static Element CreateOrUpdateDuctCore(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            CoordContext ctx,
            double shortCurveTol,
            Level level,
            MechanicalSystemType sysType,
            DuctType ductType,
            string shapeStr,
            IList<DuctInsulationType> insulTypes,
            Action<string, string> warn,
            out string action,
            List<Dictionary<string, object>> structuredWarnings = null,
            string syncKey = null)
        {
            ExtractMepEndpoints(el, ctx, shortCurveTol, out XYZ p0, out XYZ p1);

            Duct duct = null;
            action = "created";
            bool recreated = false;

            if (existing is Duct existingDuct && existingDuct.DuctType?.Shape == ductType.Shape)
            {
                try
                {
                    if (existingDuct.GetTypeId() != ductType.Id)
                        existingDuct.ChangeTypeId(ductType.Id);

                    TrySetDuctSystemType(existingDuct, sysType.Id);
                    TrySetMepStartLevel(existingDuct, level.Id);

                    if (existingDuct.Location is LocationCurve lc)
                        lc.Curve = Line.CreateBound(p0, p1);

                    duct = existingDuct;
                    action = "updated_in_place";
                }
                catch (Exception ex)
                {
                    warn?.Invoke("mep_duct", $"In-place Duct update failed ({ex.Message}); recreating element.");
                    WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existingDuct, syncKey);
                    doc.Delete(existingDuct.Id);
                    recreated = true;
                }
            }
            else if (existing != null)
            {
                WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existing, syncKey);
                doc.Delete(existing.Id);
                recreated = true;
            }

            if (duct == null)
            {
                duct = Duct.Create(doc, sysType.Id, ductType.Id, level.Id, p0, p1);
                action = recreated ? "recreated" : "created";
            }

            bool isRound = ductType.Shape == ConnectorProfileType.Round || shapeStr == "round";
            if (isRound)
            {
                double? diamMm = TryGetOptionalDouble(el, "diameter_mm") ?? TryGetOptionalDouble(el, "width_mm");
                if (diamMm.HasValue && diamMm.Value > 0.0)
                {
                    double diamFt = UnitUtils.ConvertToInternalUnits(diamMm.Value, UnitTypeId.Millimeters);
                    TrySetDoubleParam(duct, BuiltInParameter.RBS_CURVE_DIAMETER_PARAM, diamFt, warn, "mep_duct");
                }
            }
            else
            {
                double? widthMm = TryGetOptionalDouble(el, "width_mm");
                double? heightMm = TryGetOptionalDouble(el, "height_mm");
                if (widthMm.HasValue && widthMm.Value > 0.0)
                {
                    double wFt = UnitUtils.ConvertToInternalUnits(widthMm.Value, UnitTypeId.Millimeters);
                    TrySetDoubleParam(duct, BuiltInParameter.RBS_CURVE_WIDTH_PARAM, wFt, warn, "mep_duct");
                }
                if (heightMm.HasValue && heightMm.Value > 0.0)
                {
                    double hFt = UnitUtils.ConvertToInternalUnits(heightMm.Value, UnitTypeId.Millimeters);
                    TrySetDoubleParam(duct, BuiltInParameter.RBS_CURVE_HEIGHT_PARAM, hFt, warn, "mep_duct");
                }
            }

            double? insulMm = TryGetOptionalDouble(el, "insulation_mm");
            if (insulMm.HasValue)
            {
                ApplyDuctInsulation(doc, duct, insulMm.Value, JsonCodec.GetString(el, "insulation_type"), insulTypes, warn);
            }

            return duct;
        }

        private static Element CreateOrUpdateCableTrayCore(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            CoordContext ctx,
            double shortCurveTol,
            Level level,
            CableTrayType trayType,
            Action<string, string> warn,
            out string action,
            List<Dictionary<string, object>> structuredWarnings = null,
            string syncKey = null)
        {
            ExtractMepEndpoints(el, ctx, shortCurveTol, out XYZ p0, out XYZ p1);

            CableTray tray = null;
            action = "created";
            bool recreated = false;

            if (existing is CableTray existingTray)
            {
                try
                {
                    if (existingTray.GetTypeId() != trayType.Id)
                        existingTray.ChangeTypeId(trayType.Id);

                    TrySetMepStartLevel(existingTray, level.Id);

                    if (existingTray.Location is LocationCurve lc)
                        lc.Curve = Line.CreateBound(p0, p1);

                    tray = existingTray;
                    action = "updated_in_place";
                }
                catch (Exception ex)
                {
                    warn?.Invoke("mep_cable_tray", $"In-place CableTray update failed ({ex.Message}); recreating element.");
                    WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existingTray, syncKey);
                    doc.Delete(existingTray.Id);
                    recreated = true;
                }
            }
            else if (existing != null)
            {
                WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existing, syncKey);
                doc.Delete(existing.Id);
                recreated = true;
            }

            if (tray == null)
            {
                tray = CableTray.Create(doc, trayType.Id, p0, p1, level.Id);
                action = recreated ? "recreated" : "created";
            }

            double? widthMm = TryGetOptionalDouble(el, "width_mm");
            double? heightMm = TryGetOptionalDouble(el, "height_mm");
            if (widthMm.HasValue && widthMm.Value > 0.0)
            {
                double wFt = UnitUtils.ConvertToInternalUnits(widthMm.Value, UnitTypeId.Millimeters);
                TrySetDoubleParam(tray, BuiltInParameter.RBS_CABLETRAY_WIDTH_PARAM, wFt, warn, "mep_cable_tray");
            }
            if (heightMm.HasValue && heightMm.Value > 0.0)
            {
                double hFt = UnitUtils.ConvertToInternalUnits(heightMm.Value, UnitTypeId.Millimeters);
                TrySetDoubleParam(tray, BuiltInParameter.RBS_CABLETRAY_HEIGHT_PARAM, hFt, warn, "mep_cable_tray");
            }

            string serviceType = JsonCodec.GetString(el, "service_type");
            if (string.IsNullOrWhiteSpace(serviceType))
                serviceType = JsonCodec.GetString(el, "system_type");
            if (!string.IsNullOrWhiteSpace(serviceType))
            {
                var svcParam = tray.get_Parameter(BuiltInParameter.RBS_CTC_SERVICE_TYPE);
                if (svcParam != null && !svcParam.IsReadOnly)
                {
                    try { svcParam.Set(serviceType.Trim()); }
                    catch (Exception ex) { warn?.Invoke("mep_cable_tray", $"Failed setting RBS_CTC_SERVICE_TYPE: {ex.Message}"); }
                }
            }

            return tray;
        }

        private static Element CreateOrUpdateConduitCore(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            CoordContext ctx,
            double shortCurveTol,
            Level level,
            ConduitType conduitType,
            Action<string, string> warn,
            out string action,
            List<Dictionary<string, object>> structuredWarnings = null,
            string syncKey = null)
        {
            ExtractMepEndpoints(el, ctx, shortCurveTol, out XYZ p0, out XYZ p1);

            Conduit conduit = null;
            action = "created";
            bool recreated = false;

            if (existing is Conduit existingConduit)
            {
                try
                {
                    if (existingConduit.GetTypeId() != conduitType.Id)
                        existingConduit.ChangeTypeId(conduitType.Id);

                    TrySetMepStartLevel(existingConduit, level.Id);

                    if (existingConduit.Location is LocationCurve lc)
                        lc.Curve = Line.CreateBound(p0, p1);

                    conduit = existingConduit;
                    action = "updated_in_place";
                }
                catch (Exception ex)
                {
                    warn?.Invoke("mep_conduit", $"In-place Conduit update failed ({ex.Message}); recreating element.");
                    WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existingConduit, syncKey);
                    doc.Delete(existingConduit.Id);
                    recreated = true;
                }
            }
            else if (existing != null)
            {
                WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existing, syncKey);
                doc.Delete(existing.Id);
                recreated = true;
            }

            if (conduit == null)
            {
                conduit = Conduit.Create(doc, conduitType.Id, p0, p1, level.Id);
                action = recreated ? "recreated" : "created";
            }

            double? diamMm = TryGetOptionalDouble(el, "diameter_mm");
            if (diamMm.HasValue && diamMm.Value > 0.0)
            {
                double diamFt = UnitUtils.ConvertToInternalUnits(diamMm.Value, UnitTypeId.Millimeters);
                TrySetDoubleParam(conduit, BuiltInParameter.RBS_CONDUIT_DIAMETER_PARAM, diamFt, warn, "mep_conduit");
            }

            string serviceType = JsonCodec.GetString(el, "system_type");
            if (!string.IsNullOrWhiteSpace(serviceType))
            {
                var svcParam = conduit.get_Parameter(BuiltInParameter.RBS_CTC_SERVICE_TYPE);
                if (svcParam != null && !svcParam.IsReadOnly)
                {
                    try { svcParam.Set(serviceType.Trim()); }
                    catch (Exception ex) { warn?.Invoke("mep_conduit", $"Failed setting RBS_CTC_SERVICE_TYPE: {ex.Message}"); }
                }
            }

            return conduit;
        }

        private static Element CreateOrUpdateMepEquipmentCore(
            Document doc,
            Element existing,
            Dictionary<string, object> el,
            CoordContext ctx,
            Level level,
            FamilySymbol symbol,
            out string action,
            List<Dictionary<string, object>> structuredWarnings = null,
            string syncKey = null)
        {
            if (!symbol.IsActive)
            {
                symbol.Activate();
                doc.Regenerate();
            }

            var loc = ctx.ToRevitXyz(GeometryConverter.GetList(el, "location"));
            double rotDeg = GetDouble(el, "rotation_deg", 0.0);

            bool recreated = false;
            if (existing is FamilyInstance existingInst && existingInst.Location is LocationPoint)
            {
                if (existingInst.GetTypeId() != symbol.Id)
                    existingInst.ChangeTypeId(symbol.Id);

                AlignUnhostedFamilyInstanceLocation(doc, existingInst, loc, level);

                double targetRad = rotDeg * Math.PI / 180.0;
                if (existingInst.Location is LocationPoint lpRot &&
                    SyncEngine.TryExtractFamilyInstanceRotationRad(existingInst, lpRot, out double currentRad, out _))
                {
                    double deltaRad = NormalizeAngleRad(targetRad - currentRad);
                    if (Math.Abs(deltaRad) > 1e-6)
                    {
                        var pivot = (existingInst.Location as LocationPoint)?.Point ?? loc;
                        var axis = Line.CreateBound(pivot, pivot + XYZ.BasisZ);
                        ElementTransformUtils.RotateElement(doc, existingInst.Id, axis, deltaRad);
                    }
                }

                action = "updated_in_place";
                return existingInst;
            }

            if (existing != null)
            {
                WarnIfHostedAnnotationsWillBeLost(doc, structuredWarnings, existing, syncKey);
                doc.Delete(existing.Id);
                recreated = true;
            }

            FamilyInstance created = PlaceUnhostedFamilyInstance(doc, loc, symbol, level);

            if (Math.Abs(rotDeg) > 1e-6)
            {
                var axis = Line.CreateBound(loc, loc + XYZ.BasisZ);
                ElementTransformUtils.RotateElement(doc, created.Id, axis, rotDeg * Math.PI / 180.0);
            }

            action = recreated ? "recreated" : "created";
            return created;
        }

        // ------------------------------------------------------------------
        // Automatic MEP Fitting Graph Connection
        // ------------------------------------------------------------------

        internal static int ConnectMepGraph(
            Document doc,
            IEnumerable<ElementId> mepIds,
            double toleranceMm,
            List<string> warnings)
        {
            var structured = new List<Dictionary<string, object>>();
            int connected = ConnectMepGraph(doc, mepIds, toleranceMm, structured);
            if (warnings != null)
            {
                foreach (var w in structured)
                    warnings.Add(JsonCodec.GetString(w, "message", string.Empty));
            }
            return connected;
        }

        internal static int ConnectMepGraph(
            Document doc,
            IEnumerable<ElementId> mepIds,
            double toleranceMm,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null || mepIds == null)
                return 0;

            var uniqueIds = new List<ElementId>();
            var seenIds = new HashSet<long>();
            foreach (var id in mepIds)
            {
                if (id != null && id != ElementId.InvalidElementId && seenIds.Add(id.Value))
                    uniqueIds.Add(id);
            }

            if (uniqueIds.Count < 2)
                return 0;

            try { doc.Regenerate(); } catch { }

            var endpoints = new List<MepEndpoint>();
            var connectorMap = new Dictionary<(string, int), Connector>();

            foreach (var id in uniqueIds)
            {
                if (!(doc.GetElement(id) is MEPCurve curve))
                    continue;

                var cm = curve.ConnectorManager;
                if (cm == null || cm.Connectors == null)
                    continue;

                string domainTag = GetMepDomainTag(curve);
                string elemKey = id.Value.ToString(CultureInfo.InvariantCulture);
                int idx = 0;

                foreach (Connector conn in cm.Connectors)
                {
                    idx++;
                    if (conn == null || conn.IsConnected)
                        continue;
                    if (conn.ConnectorType != ConnectorType.End)
                        continue;

                    XYZ origin;
                    XYZ dir;
                    try
                    {
                        origin = conn.Origin;
                        dir = conn.CoordinateSystem?.BasisZ ?? XYZ.Zero;
                    }
                    catch
                    {
                        continue;
                    }

                    var ep = new MepEndpoint(
                        elemKey,
                        idx,
                        origin.X * MmPerFoot,
                        origin.Y * MmPerFoot,
                        origin.Z * MmPerFoot,
                        dir.X,
                        dir.Y,
                        dir.Z,
                        domainTag);

                    endpoints.Add(ep);
                    connectorMap[(elemKey, idx)] = conn;
                }
            }

            var joints = MepTopologyMatcher.FindJoints(endpoints, toleranceMm);
            if (joints.Count == 0)
                return 0;

            int connectedCount = 0;
            foreach (var joint in joints)
            {
                try
                {
                    if (joint.Kind == "elbow" && joint.Members.Count == 2)
                    {
                        var m0 = joint.Members[0];
                        var m1 = joint.Members[1];
                        if (!connectorMap.TryGetValue((m0.ElementKey, m0.ConnectorIndex), out var c0) ||
                            !connectorMap.TryGetValue((m1.ElementKey, m1.ConnectorIndex), out var c1))
                            continue;
                        if (c0.IsConnected || c1.IsConnected)
                            continue;

                        doc.Create.NewElbowFitting(c0, c1);
                        connectedCount++;
                    }
                    else if (joint.Kind == "tee" && joint.Members.Count == 3)
                    {
                        var m0 = joint.Members[0];
                        var m1 = joint.Members[1];
                        var m2 = joint.Members[2];
                        if (!connectorMap.TryGetValue((m0.ElementKey, m0.ConnectorIndex), out var main1) ||
                            !connectorMap.TryGetValue((m1.ElementKey, m1.ConnectorIndex), out var main2) ||
                            !connectorMap.TryGetValue((m2.ElementKey, m2.ConnectorIndex), out var branch))
                            continue;
                        if (main1.IsConnected || main2.IsConnected || branch.IsConnected)
                            continue;

                        doc.Create.NewTeeFitting(main1, main2, branch);
                        connectedCount++;
                    }
                }
                catch (Exception ex)
                {
                    var memberIds = string.Join(", ", joint.Members.Select(m => m.ElementKey));
                    warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "mep_graph",
                        ["severity"] = "warning",
                        ["message"] = $"Auto-fitting ({joint.Kind}) skipped for elements [{memberIds}]: {ex.Message}"
                    });
                }
            }

            return connectedCount;
        }

        /// <summary>
        /// Stage 3 (ARC-68): Connects open MEPCurve end connectors to matching-domain unconnected
        /// ports on placed FamilyInstances (e.g. compiled Pipe/Electrical fixtures/equipment).
        /// </summary>
        internal static int ConnectMepCurvesToEquipment(
            Document doc,
            IEnumerable<ElementId> curveIds,
            IEnumerable<ElementId> equipIds,
            double toleranceMm,
            List<Dictionary<string, object>> warnings)
        {
            if (doc == null || curveIds == null || equipIds == null)
                return 0;

            var curves = curveIds
                .Where(id => id != null && id != ElementId.InvalidElementId)
                .Select(id => doc.GetElement(id) as MEPCurve)
                .Where(c => c != null && c.ConnectorManager != null)
                .ToList();
            var equips = equipIds
                .Where(id => id != null && id != ElementId.InvalidElementId)
                .Select(id => doc.GetElement(id) as FamilyInstance)
                .Where(fi => fi != null && fi.MEPModel?.ConnectorManager != null)
                .ToList();

            if (curves.Count == 0 || equips.Count == 0)
                return 0;

            try { doc.Regenerate(); } catch { }

            double tolFt = Math.Max(toleranceMm, 1.0) / MmPerFoot;
            int connected = 0;

            foreach (var fi in equips)
            {
                var eqCm = fi.MEPModel?.ConnectorManager;
                if (eqCm?.Connectors == null) continue;

                foreach (Connector eqConn in eqCm.Connectors)
                {
                    if (eqConn == null || eqConn.IsConnected) continue;
                    XYZ eqOrigin;
                    XYZ eqDir;
                    try
                    {
                        eqOrigin = eqConn.Origin;
                        eqDir = eqConn.CoordinateSystem?.BasisZ ?? XYZ.Zero;
                    }
                    catch { continue; }

                    Connector bestCurveConn = null;
                    double bestDist = tolFt;

                    foreach (var curve in curves)
                    {
                        foreach (Connector c in curve.ConnectorManager.Connectors)
                        {
                            if (c == null || c.IsConnected || c.ConnectorType != ConnectorType.End)
                                continue;
                            if (c.Domain != eqConn.Domain)
                                continue;
                            try
                            {
                                double d = c.Origin.DistanceTo(eqOrigin);
                                if (d <= bestDist)
                                {
                                    bestDist = d;
                                    bestCurveConn = c;
                                }
                            }
                            catch { }
                        }
                    }

                    if (bestCurveConn == null)
                        continue;

                    try
                    {
                        XYZ cDir = bestCurveConn.CoordinateSystem?.BasisZ ?? XYZ.Zero;
                        double dot = Math.Abs(cDir.DotProduct(eqDir));
                        if (dot >= MepTopologyMatcher.CollinearDotThreshold || eqConn.Domain == Domain.DomainElectrical)
                        {
                            bestCurveConn.ConnectTo(eqConn);
                            connected++;
                        }
                        else
                        {
                            try
                            {
                                doc.Create.NewElbowFitting(bestCurveConn, eqConn);
                                connected++;
                            }
                            catch
                            {
                                bestCurveConn.ConnectTo(eqConn);
                                connected++;
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "mep_equipment_connect",
                            ["severity"] = "warning",
                            ["message"] = $"Could not connect MEP curve to equipment {fi.Id.Value}: {ex.Message}"
                        });
                    }
                }
            }

            return connected;
        }

        // ------------------------------------------------------------------
        // MEP Type / Parameter / Insulation Helpers
        // ------------------------------------------------------------------

        private static void ExtractMepEndpoints(
            Dictionary<string, object> el,
            CoordContext ctx,
            double shortCurveTol,
            out XYZ p0,
            out XYZ p1)
        {
            var curveObj = JsonCodec.GetObject(el, "curve");
            p0 = ctx.ToRevitXyz(GeometryConverter.GetList(curveObj, "start"));
            p1 = ctx.ToRevitXyz(GeometryConverter.GetList(curveObj, "end"));

            double? slope = TryGetOptionalDouble(el, "slope");
            if (slope.HasValue && Math.Abs(slope.Value) > 1e-9 && Math.Abs(p1.Z - p0.Z) < 1e-6)
            {
                double dx = p1.X - p0.X;
                double dy = p1.Y - p0.Y;
                double horizLen = Math.Sqrt(dx * dx + dy * dy);
                if (horizLen > shortCurveTol)
                    p1 = new XYZ(p1.X, p1.Y, p0.Z + horizLen * slope.Value);
            }

            double lenFt = p0.DistanceTo(p1);
            if (lenFt <= shortCurveTol)
            {
                double lenMm = Math.Round(lenFt * MmPerFoot, 3);
                double minMm = Math.Round(shortCurveTol * MmPerFoot, 3);
                throw new BimmuxException(
                    "SHORT_CURVE",
                    $"MEP curve length ({lenMm} mm) is below Revit short-curve tolerance ({minMm} mm).",
                    hint: $"Remove or extend MEP curve segments shorter than {Math.Ceiling(minMm + 0.5)} mm.",
                    retryable: false,
                    field: "curve",
                    context: new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["length_mm"] = lenMm,
                        ["min_mm"] = minMm
                    });
            }
        }

        private static void TrySetPipeSystemType(Pipe pipe, ElementId sysTypeId)
        {
            if (pipe == null || sysTypeId == null || sysTypeId == ElementId.InvalidElementId) return;
            try
            {
                var p = pipe.get_Parameter(BuiltInParameter.RBS_PIPING_SYSTEM_TYPE_PARAM);
                if (p != null && !p.IsReadOnly && p.AsElementId() != sysTypeId)
                    pipe.SetSystemType(sysTypeId);
            }
            catch { }
        }

        private static void TrySetDuctSystemType(Duct duct, ElementId sysTypeId)
        {
            if (duct == null || sysTypeId == null || sysTypeId == ElementId.InvalidElementId) return;
            try
            {
                var p = duct.get_Parameter(BuiltInParameter.RBS_DUCT_SYSTEM_TYPE_PARAM);
                if (p != null && !p.IsReadOnly && p.AsElementId() != sysTypeId)
                    duct.SetSystemType(sysTypeId);
            }
            catch { }
        }

        private static void TrySetMepStartLevel(MEPCurve curve, ElementId levelId)
        {
            if (curve == null || levelId == null || levelId == ElementId.InvalidElementId) return;
            try
            {
                var lvlParam = curve.get_Parameter(BuiltInParameter.RBS_START_LEVEL_PARAM);
                if (lvlParam != null && !lvlParam.IsReadOnly && lvlParam.AsElementId() != levelId)
                    lvlParam.Set(levelId);
            }
            catch { }
        }

        private static void TrySetDoubleParam(Element el, BuiltInParameter bip, double valueFt, Action<string, string> warn, string source)
        {
            var p = el.get_Parameter(bip);
            if (p == null || p.IsReadOnly) return;
            try { p.Set(valueFt); }
            catch (Exception ex) { warn?.Invoke(source, $"Failed setting {bip}: {ex.Message}"); }
        }

        private static void ApplyPipeInsulation(
            Document doc,
            Pipe pipe,
            double thicknessMm,
            string insulTypeName,
            IList<PipeInsulationType> insulTypes,
            Action<string, string> warn)
        {
            try
            {
                var existingIds = PipeInsulation.GetInsulationIds(doc, pipe.Id);
                if (thicknessMm <= 0.0)
                {
                    if (existingIds != null && existingIds.Count > 0)
                        doc.Delete(existingIds);
                    return;
                }

                double thickFt = UnitUtils.ConvertToInternalUnits(thicknessMm, UnitTypeId.Millimeters);
                var insulType = MatchByNameOrFirst(insulTypes, t => t.Name, insulTypeName);

                if (existingIds != null && existingIds.Count > 0)
                {
                    var curInsul = doc.GetElement(existingIds.First());
                    if (curInsul != null)
                    {
                        if (insulType != null && curInsul.GetTypeId() != insulType.Id)
                            curInsul.ChangeTypeId(insulType.Id);
                        var tp = curInsul.get_Parameter(BuiltInParameter.RBS_INSULATION_THICKNESS);
                        if (tp != null && !tp.IsReadOnly)
                            tp.Set(thickFt);
                        return;
                    }
                }

                if (insulType == null)
                {
                    warn?.Invoke("mep_pipe", $"Requested insulation_mm={thicknessMm}, but no PipeInsulationType exists in document.");
                    return;
                }

                PipeInsulation.Create(doc, pipe.Id, insulType.Id, thickFt);
            }
            catch (Exception ex)
            {
                warn?.Invoke("mep_pipe", $"Failed applying PipeInsulation ({thicknessMm} mm): {ex.Message}");
            }
        }

        private static void ApplyDuctInsulation(
            Document doc,
            Duct duct,
            double thicknessMm,
            string insulTypeName,
            IList<DuctInsulationType> insulTypes,
            Action<string, string> warn)
        {
            try
            {
                var existingIds = DuctInsulation.GetInsulationIds(doc, duct.Id);
                if (thicknessMm <= 0.0)
                {
                    if (existingIds != null && existingIds.Count > 0)
                        doc.Delete(existingIds);
                    return;
                }

                double thickFt = UnitUtils.ConvertToInternalUnits(thicknessMm, UnitTypeId.Millimeters);
                var insulType = MatchByNameOrFirst(insulTypes, t => t.Name, insulTypeName);

                if (existingIds != null && existingIds.Count > 0)
                {
                    var curInsul = doc.GetElement(existingIds.First());
                    if (curInsul != null)
                    {
                        if (insulType != null && curInsul.GetTypeId() != insulType.Id)
                            curInsul.ChangeTypeId(insulType.Id);
                        var tp = curInsul.get_Parameter(BuiltInParameter.RBS_INSULATION_THICKNESS);
                        if (tp != null && !tp.IsReadOnly)
                            tp.Set(thickFt);
                        return;
                    }
                }

                if (insulType == null)
                {
                    warn?.Invoke("mep_duct", $"Requested insulation_mm={thicknessMm}, but no DuctInsulationType exists in document.");
                    return;
                }

                DuctInsulation.Create(doc, duct.Id, insulType.Id, thickFt);
            }
            catch (Exception ex)
            {
                warn?.Invoke("mep_duct", $"Failed applying DuctInsulation ({thicknessMm} mm): {ex.Message}");
            }
        }

        private static PipingSystemType ResolvePipingSystemType(BimBuildContext b, string sysName, string syncKey)
        {
            var list = b.PipingSystemTypes;
            if (!string.IsNullOrEmpty(sysName))
            {
                var exact = list.FirstOrDefault(t => string.Equals(t.Name, sysName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = list.FirstOrDefault();
            if (fb != null)
            {
                if (!string.IsNullOrEmpty(sysName))
                    AddFallbackWarning(b, syncKey, "PipingSystemType", sysName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("PipingSystemType", sysName, syncKey, list.Select(t => t.Name));
        }

        private static PipeType ResolvePipeType(BimBuildContext b, string typeName, string syncKey)
        {
            var list = b.PipeTypes;
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = list.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = list.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "PipeType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("PipeType", typeName, syncKey, list.Select(t => t.Name));
        }

        private static MechanicalSystemType ResolveMechanicalSystemType(BimBuildContext b, string sysName, string syncKey)
        {
            var list = b.MechanicalSystemTypes;
            if (!string.IsNullOrEmpty(sysName))
            {
                var exact = list.FirstOrDefault(t => string.Equals(t.Name, sysName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = list.FirstOrDefault();
            if (fb != null)
            {
                if (!string.IsNullOrEmpty(sysName))
                    AddFallbackWarning(b, syncKey, "MechanicalSystemType", sysName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("MechanicalSystemType", sysName, syncKey, list.Select(t => t.Name));
        }

        private static DuctType ResolveDuctType(BimBuildContext b, string typeName, ConnectorProfileType targetProfile, string syncKey)
        {
            var list = b.DuctTypes;
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = list.FirstOrDefault(t =>
                    string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase) && t.Shape == targetProfile)
                    ?? list.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }

            var fb = list.FirstOrDefault(t => t.Shape == targetProfile) ?? list.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "DuctType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("DuctType", typeName, syncKey, list.Select(t => t.Name));
        }

        private static CableTrayType ResolveCableTrayType(BimBuildContext b, string typeName, string syncKey)
        {
            var list = b.CableTrayTypes;
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = list.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = list.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "CableTrayType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("CableTrayType", typeName, syncKey, list.Select(t => t.Name));
        }

        private static ConduitType ResolveConduitType(BimBuildContext b, string typeName, string syncKey)
        {
            var list = b.ConduitTypes;
            if (!string.IsNullOrEmpty(typeName))
            {
                var exact = list.FirstOrDefault(t => string.Equals(t.Name, typeName, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            var fb = list.FirstOrDefault();
            if ((b.FallbackTypes || string.IsNullOrEmpty(typeName)) && fb != null)
            {
                if (!string.IsNullOrEmpty(typeName))
                    AddFallbackWarning(b, syncKey, "ConduitType", typeName, fb.Name);
                return fb;
            }
            throw MissingTypeEx("ConduitType", typeName, syncKey, list.Select(t => t.Name));
        }

        private static FamilySymbol ResolveMepEquipmentSymbol(
            BimBuildContext b,
            string familyName,
            string typeName,
            BuiltInCategory preferredCat,
            string syncKey)
        {
            var catMatches = b.FamilySymbols.Where(s => s.Category != null && s.Category.Id.Value == (long)preferredCat).ToList();
            if (catMatches.Count > 0)
                return ResolveFamilySymbol(b, familyName, typeName, preferredCat, syncKey);

            // If preferred MEP category has no symbols loaded, try any other MEP equipment category when fallback is enabled
            if (b.FallbackTypes || (string.IsNullOrEmpty(familyName) && string.IsNullOrEmpty(typeName)))
            {
                var mepCatSet = new HashSet<long>
                {
                    (long)BuiltInCategory.OST_MechanicalEquipment,
                    (long)BuiltInCategory.OST_ElectricalEquipment,
                    (long)BuiltInCategory.OST_PlumbingFixtures,
                    (long)BuiltInCategory.OST_DuctTerminal,
                    (long)BuiltInCategory.OST_Sprinklers,
                    (long)BuiltInCategory.OST_LightingFixtures
                };
                var anyMep = b.FamilySymbols.FirstOrDefault(s => s.Category != null && mepCatSet.Contains(s.Category.Id.Value));
                if (anyMep != null)
                {
                    AddFallbackWarning(b, syncKey, "MepEquipmentSymbol", $"{preferredCat}:{familyName}:{typeName}", $"{anyMep.FamilyName}:{anyMep.Name}");
                    return anyMep;
                }
            }

            return ResolveFamilySymbol(b, familyName, typeName, preferredCat, syncKey);
        }

        private static ConnectorProfileType ParseDuctProfile(string shapeStr)
        {
            switch ((shapeStr ?? "rectangular").Trim().ToLowerInvariant())
            {
                case "round": return ConnectorProfileType.Round;
                case "oval": return ConnectorProfileType.Oval;
                default: return ConnectorProfileType.Rectangular;
            }
        }

        private static string GetMepDomainTag(MEPCurve curve)
        {
            if (curve is Pipe) return "piping";
            if (curve is Duct) return "hvac";
            if (curve is CableTray) return "cable_tray";
            if (curve is Conduit) return "conduit";
            return "other";
        }

        private static CoordContext BuildScaleCoordContext(double scale)
        {
            // scale is the conversion multiplier to feet (e.g. 1/304.8 for mm, 1/0.3048 for m)
            string units = Math.Abs(scale - (1.0 / 0.3048)) < 1e-3 ? "m" : "mm";
            var ir = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["units"] = units,
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["origin"] = "internal" }
            };
            return new CoordContext(null, ir);
        }

        private static Level ResolveDirectLevel(Document doc, Dictionary<string, Level> levels, string levelName)
        {
            if (!string.IsNullOrEmpty(levelName) && levels != null && levels.TryGetValue(levelName, out var found))
                return found;
            if (levels != null && levels.Count > 0)
                return levels.Values.OrderBy(l => l.Elevation).First();
            return new FilteredElementCollector(doc).OfClass(typeof(Level)).Cast<Level>().OrderBy(l => l.Elevation).FirstOrDefault()
                ?? throw new InvalidOperationException($"Level '{levelName}' not found in document.");
        }

        private static T MatchByNameOrFirst<T>(IList<T> items, Func<T, string> getName, string requested) where T : class
        {
            if (items == null || items.Count == 0) return null;
            if (!string.IsNullOrEmpty(requested))
            {
                var exact = items.FirstOrDefault(i => string.Equals(getName(i), requested, StringComparison.OrdinalIgnoreCase));
                if (exact != null) return exact;
            }
            return items[0];
        }

        private static void AddMepWarning(List<Dictionary<string, object>> warnings, string source, string syncKey, string message)
        {
            warnings?.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = source,
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }
    }
}
