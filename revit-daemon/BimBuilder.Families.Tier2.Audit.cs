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
    /// Tier-2 family post-compilation audit, material resolution, and solid/volume measurement helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        /// <summary>
        /// Pure-managed material resolver for parametric forms and their FreeFormElement fallbacks.
        /// Checks: (1) form.material, (2) form.material_param (resolving value from typeValues or paramDefs default),
        /// (3) fallbackMesh.material.
        /// </summary>
        internal static string ResolveFormMaterialName(
            Dictionary<string, object> formDef,
            Dictionary<string, object> fallbackMesh,
            Dictionary<string, object> typeValues,
            List<Dictionary<string, object>> paramDefs,
            out string matParamName)
        {
            matParamName = null;
            if (formDef != null)
            {
                string fixedMat = JsonCodec.GetString(formDef, "material");
                if (!string.IsNullOrWhiteSpace(fixedMat))
                    return fixedMat.Trim();

                string mp = JsonCodec.GetString(formDef, "material_param");
                if (!string.IsNullOrWhiteSpace(mp))
                {
                    matParamName = mp.Trim();
                    if (typeValues != null && typeValues.TryGetValue(matParamName, out var tv) && tv != null)
                    {
                        string s = tv is Dictionary<string, object> vd ? JsonCodec.GetString(vd, "value") : Convert.ToString(tv);
                        if (!string.IsNullOrWhiteSpace(s))
                            return s.Trim();
                    }
                    if (paramDefs != null)
                    {
                        foreach (var pd in paramDefs)
                        {
                            if (string.Equals(JsonCodec.GetString(pd, "name")?.Trim(), matParamName, StringComparison.OrdinalIgnoreCase) &&
                                pd.TryGetValue("default", out var dv) && dv != null)
                            {
                                string s = dv is Dictionary<string, object> vd ? JsonCodec.GetString(vd, "value") : Convert.ToString(dv);
                                if (!string.IsNullOrWhiteSpace(s))
                                    return s.Trim();
                            }
                        }
                    }
                }
            }

            if (fallbackMesh != null)
            {
                string meshMat = JsonCodec.GetString(fallbackMesh, "material");
                if (!string.IsNullOrWhiteSpace(meshMat))
                    return meshMat.Trim();
            }

            return null;
        }

        /// <summary>
        /// Pure-managed signed volume calculator (in m^3) for an IR triangulated mesh (<c>{vertices, faces}</c>).
        /// </summary>
        internal static double ComputeMeshVolumeM3(Dictionary<string, object> meshObj, double unitToM = 0.001)
        {
            if (meshObj == null)
                return 0.0;
            if (!meshObj.TryGetValue("vertices", out var vObj) || !(vObj is IList<object> verts) || verts.Count < 4)
                return 0.0;
            if (!meshObj.TryGetValue("faces", out var fObj) || !(fObj is IList<object> faces) || faces.Count < 4)
                return 0.0;

            var pts = new (double X, double Y, double Z)[verts.Count];
            for (int i = 0; i < verts.Count; i++)
            {
                if (!(verts[i] is IList<object> p) || p.Count < 3)
                    return 0.0;
                pts[i] = (
                    Convert.ToDouble(p[0], CultureInfo.InvariantCulture) * unitToM,
                    Convert.ToDouble(p[1], CultureInfo.InvariantCulture) * unitToM,
                    Convert.ToDouble(p[2], CultureInfo.InvariantCulture) * unitToM);
            }

            double vol6 = 0.0;
            foreach (var rawF in faces)
            {
                if (!(rawF is IList<object> f) || f.Count < 3)
                    continue;
                int i0 = Convert.ToInt32(f[0], CultureInfo.InvariantCulture);
                for (int k = 1; k + 1 < f.Count; k++)
                {
                    int i1 = Convert.ToInt32(f[k], CultureInfo.InvariantCulture);
                    int i2 = Convert.ToInt32(f[k + 1], CultureInfo.InvariantCulture);
                    if (i0 < 0 || i1 < 0 || i2 < 0 || i0 >= pts.Length || i1 >= pts.Length || i2 >= pts.Length)
                        continue;
                    var a = pts[i0];
                    var b = pts[i1];
                    var c = pts[i2];
                    vol6 += a.X * (b.Y * c.Z - b.Z * c.Y)
                          + a.Y * (b.Z * c.X - b.X * c.Z)
                          + a.Z * (b.X * c.Y - b.Y * c.X);
                }
            }
            return Math.Abs(vol6) / 6.0;
        }

        /// <summary>
        /// Pure-managed post-build family audit verifying solid count, volume, and materials against IR.
        /// Empty families (0 solids when geometry was expected, with no nested families/connectors) are flagged as build errors.
        /// </summary>
        internal static (bool IsEmptyError, List<string> Warnings) EvaluateCompiledFamilyAudit(
            string familyKey,
            int expectedSolidForms,
            int actualSolidCount,
            double? expectedVolumeM3,
            double actualVolumeM3,
            int expectedMaterializedForms,
            int actualMaterializedSolids,
            int compiledNested,
            int compiledConnectors)
        {
            var warnings = new List<string>();
            bool isEmptyError = (expectedSolidForms > 0 && actualSolidCount == 0 && compiledNested == 0)
                || (actualSolidCount == 0 && compiledNested == 0 && compiledConnectors == 0);

            if (isEmptyError)
                return (true, warnings);

            if (expectedSolidForms > 0 && actualSolidCount < expectedSolidForms)
            {
                warnings.Add($"Family '{familyKey}' compiled {actualSolidCount}/{expectedSolidForms} expected solid form(s).");
            }

            if (expectedVolumeM3.HasValue && expectedVolumeM3.Value > 1e-4)
            {
                double diff = Math.Abs(actualVolumeM3 - expectedVolumeM3.Value);
                double rel = diff / expectedVolumeM3.Value;
                if (rel > 0.15 && diff > 1e-4)
                {
                    warnings.Add($"Family '{familyKey}' volume mismatch: actual={actualVolumeM3:F4} m3 vs expected={expectedVolumeM3.Value:F4} m3 ({rel * 100.0:F1}% diff).");
                }
            }

            if (expectedMaterializedForms > 0 && actualMaterializedSolids < expectedMaterializedForms)
            {
                warnings.Add($"Family '{familyKey}' material assignment mismatch: {actualMaterializedSolids}/{expectedMaterializedForms} solid(s) have a material assigned.");
            }

            return (false, warnings);
        }

        /// <summary>
        /// Initial <c>NewExtrusion</c> end offset. Revit rejects a zero end, so a form whose top lies on the
        /// sketch plane (e.g. z = -20..0) starts with its own depth; Start/EndOffset are then set to the exact values.
        /// </summary>
        internal static double ComputeInitialExtrusionEndFt(double startFt, double endFt, double shortTolFt)
        {
            return Math.Abs(endFt) > shortTolFt ? endFt : (endFt - startFt);
        }

        internal sealed class MeasuredCombinationRecord
        {
            public long Id { get; set; }
            public double VolumeFt3 { get; set; }
            public bool HasMaterial { get; set; }
            public List<long> MemberIds { get; set; } = new List<long>();
        }

        internal sealed class MeasuredFormRecord
        {
            public long Id { get; set; }
            public bool IsSolid { get; set; }
            public bool IsTemplate { get; set; }
            public double VolumeFt3 { get; set; }
            public bool HasMaterial { get; set; }
        }

        /// <summary>
        /// Pure-managed aggregation for <see cref="MeasureFamilySolidsAndMaterials"/> (ARC-134).
        /// Counts top-level <c>GeomCombination</c> volume once, traverses nested combinations without double-counting,
        /// and skips any <c>GenericForm</c> that is already a member of a combination.
        /// </summary>
        internal static (int SolidCount, double VolumeM3, int MaterializedCount) AggregateFamilySolidsAndMaterials(
            IReadOnlyList<MeasuredCombinationRecord> combinations,
            IReadOnlyList<MeasuredFormRecord> genericForms,
            IReadOnlyList<MeasuredFormRecord> freeForms)
        {
            const double CuFtToM3 = 0.028316846592;
            int count = 0;
            double volFt3 = 0.0;
            int matCount = 0;

            var combById = new Dictionary<long, MeasuredCombinationRecord>();
            var memberOfAnyCombination = new HashSet<long>();
            if (combinations != null)
            {
                foreach (var c in combinations)
                {
                    if (c == null) continue;
                    combById[c.Id] = c;
                    if (c.MemberIds != null)
                    {
                        foreach (var mid in c.MemberIds)
                            memberOfAnyCombination.Add(mid);
                    }
                }
            }

            var solidFormById = new Dictionary<long, MeasuredFormRecord>();
            if (genericForms != null)
            {
                foreach (var f in genericForms)
                {
                    if (f != null && f.IsSolid && !f.IsTemplate)
                        solidFormById[f.Id] = f;
                }
            }

            var countedFormIds = new HashSet<long>();

            void CollectCombinationSolidMembers(MeasuredCombinationRecord comb, HashSet<long> visitedCombs, List<MeasuredFormRecord> foundSolids)
            {
                if (comb == null || !visitedCombs.Add(comb.Id) || comb.MemberIds == null)
                    return;
                foreach (var mid in comb.MemberIds)
                {
                    if (combById.TryGetValue(mid, out var nestedComb))
                        CollectCombinationSolidMembers(nestedComb, visitedCombs, foundSolids);
                    else if (solidFormById.TryGetValue(mid, out var solidForm))
                        foundSolids.Add(solidForm);
                }
            }

            if (combinations != null)
            {
                foreach (var c in combinations)
                {
                    if (c == null || memberOfAnyCombination.Contains(c.Id))
                        continue; // Nested inside an outer GeomCombination; counted at the top level only.

                    if (c.VolumeFt3 > 1e-9)
                        volFt3 += c.VolumeFt3;

                    var memberSolids = new List<MeasuredFormRecord>();
                    CollectCombinationSolidMembers(c, new HashSet<long>(), memberSolids);

                    int addedHere = 0;
                    foreach (var sf in memberSolids)
                    {
                        if (countedFormIds.Add(sf.Id))
                        {
                            count++;
                            addedHere++;
                            if (sf.HasMaterial || c.HasMaterial)
                                matCount++;
                        }
                    }

                    if (addedHere == 0 && c.VolumeFt3 > 1e-9)
                    {
                        count++;
                        if (c.HasMaterial)
                            matCount++;
                    }
                }
            }

            if (genericForms != null)
            {
                foreach (var f in genericForms)
                {
                    if (f == null || !f.IsSolid || f.IsTemplate)
                        continue;
                    if (memberOfAnyCombination.Contains(f.Id) || countedFormIds.Contains(f.Id))
                        continue;
                    count++;
                    if (f.VolumeFt3 > 1e-9)
                        volFt3 += f.VolumeFt3;
                    if (f.HasMaterial)
                        matCount++;
                }
            }

            if (freeForms != null)
            {
                foreach (var ffe in freeForms)
                {
                    if (ffe == null) continue;
                    count++;
                    if (ffe.VolumeFt3 > 1e-9)
                        volFt3 += ffe.VolumeFt3;
                    if (ffe.HasMaterial)
                        matCount++;
                }
            }

            return (count, volFt3 * CuFtToM3, matCount);
        }

        private static bool TryComputeMeshAabbM(
            Dictionary<string, object> meshObj,
            double unitToM,
            out (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) aabb)
        {
            aabb = default;
            if (meshObj == null || !meshObj.TryGetValue("vertices", out var vObj) || !(vObj is IList<object> verts) || verts.Count == 0)
                return false;
            double mnX = double.MaxValue, mnY = double.MaxValue, mnZ = double.MaxValue;
            double mxX = double.MinValue, mxY = double.MinValue, mxZ = double.MinValue;
            int valid = 0;
            for (int i = 0; i < verts.Count; i++)
            {
                if (!(verts[i] is IList<object> p) || p.Count < 3)
                    continue;
                double x = Convert.ToDouble(p[0], CultureInfo.InvariantCulture) * unitToM;
                double y = Convert.ToDouble(p[1], CultureInfo.InvariantCulture) * unitToM;
                double z = Convert.ToDouble(p[2], CultureInfo.InvariantCulture) * unitToM;
                if (x < mnX) mnX = x; if (x > mxX) mxX = x;
                if (y < mnY) mnY = y; if (y > mxY) mxY = y;
                if (z < mnZ) mnZ = z; if (z > mxZ) mxZ = z;
                valid++;
            }
            if (valid == 0)
                return false;
            aabb = (mnX, mnY, mnZ, mxX, mxY, mxZ);
            return true;
        }

        private static double ComputeAabbOverlapVolumeM3(
            (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) a,
            (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) b)
        {
            double dx = Math.Min(a.MaxX, b.MaxX) - Math.Max(a.MinX, b.MinX);
            double dy = Math.Min(a.MaxY, b.MaxY) - Math.Max(a.MinY, b.MinY);
            double dz = Math.Min(a.MaxZ, b.MaxZ) - Math.Max(a.MinZ, b.MinZ);
            if (dx <= 1e-6 || dy <= 1e-6 || dz <= 1e-6)
                return 0.0;
            return dx * dy * dz;
        }

        private static double TryComputeBakedEntryVolumeM3(object entryVal)
        {
            double total = 0.0;
            if (entryVal is Dictionary<string, object> singleObj)
            {
                if (singleObj.TryGetValue("mesh", out var mObj) && mObj is Dictionary<string, object> mDict)
                    total += ComputeMeshVolumeM3(mDict, 0.001);
            }
            else if (entryVal is IList<object> listObj)
            {
                foreach (var item in listObj.OfType<Dictionary<string, object>>())
                {
                    if (item.TryGetValue("mesh", out var mObj) && mObj is Dictionary<string, object> mDict)
                        total += ComputeMeshVolumeM3(mDict, 0.001);
                }
            }
            return total;
        }

        /// <summary>
        /// Pure-managed expected volume calculation for post-build Tier-2 family audit (ARC-134).
        /// Accounts for void cuts: prefers the exact boolean-cut <c>baked</c> mesh volume when available
        /// for the active first type, and otherwise subtracts void cut overlap from uncut solid fallback meshes.
        /// </summary>
        internal static double? ComputeExpectedFamilyVolumeM3(
            Dictionary<string, object> def,
            List<Dictionary<string, object>> formDefs,
            string firstTypeKey,
            string firstTypeName,
            bool firstTypeIsDefault,
            int expectedSolidForms,
            int expectedVolMeshCount,
            double expectedFallbackVolM3)
        {
            bool hasVoids = formDefs != null && formDefs.Any(f => JsonCodec.GetBool(f, "is_void", false));

            // 1. Prefer exact net volume from def["baked"] when available for the active first type.
            var bakedMap = JsonCodec.GetObject(def, "baked");
            if (bakedMap != null && bakedMap.Count > 0)
            {
                object matchedEntry = null;
                if (!string.IsNullOrWhiteSpace(firstTypeKey) && bakedMap.TryGetValue(firstTypeKey, out var eKey))
                    matchedEntry = eKey;
                else if (!string.IsNullOrWhiteSpace(firstTypeName) && bakedMap.TryGetValue(firstTypeName, out var eName))
                    matchedEntry = eName;
                else if (firstTypeIsDefault && bakedMap.TryGetValue("default", out var eDef))
                    matchedEntry = eDef;
                else if (firstTypeIsDefault && bakedMap.Count == 1)
                    matchedEntry = bakedMap.Values.First();

                if (matchedEntry != null)
                {
                    double bakedVol = TryComputeBakedEntryVolumeM3(matchedEntry);
                    if (bakedVol > 1e-9 && (hasVoids || expectedVolMeshCount == 0 || !firstTypeIsDefault))
                        return bakedVol;
                }
            }

            if (!firstTypeIsDefault || expectedVolMeshCount == 0 || expectedVolMeshCount != expectedSolidForms)
                return null;

            if (!hasVoids)
                return expectedFallbackVolM3;

            // 2. Fallback when no baked net mesh exists: subtract void cuts from uncut solid fallback meshes.
            var solidInfos = new Dictionary<string, (double VolM3, (double MinX, double MinY, double MinZ, double MaxX, double MaxY, double MaxZ) Aabb, bool HasAabb)>(StringComparer.OrdinalIgnoreCase);
            var solidOrder = new List<string>();
            int seq = 0;

            foreach (var fd in formDefs)
            {
                if (fd == null || fd.ContainsKey(VoidMaterialCopyKey))
                    continue;
                string formId = JsonCodec.GetString(fd, "id");
                if (string.IsNullOrWhiteSpace(formId))
                    formId = $"_form_{seq}";
                seq++;

                bool isVoid = JsonCodec.GetBool(fd, "is_void", false);
                var fbMesh = fd.TryGetValue("fallback_mesh", out var fbm) ? fbm as Dictionary<string, object> : null;
                if (!isVoid)
                {
                    double mv = ComputeMeshVolumeM3(fbMesh, 0.001);
                    bool hasBb = TryComputeMeshAabbM(fbMesh, 0.001, out var bb);
                    solidInfos[formId] = (mv, bb, hasBb);
                    solidOrder.Add(formId);
                }
                else
                {
                    if (fbMesh == null)
                        return null; // Cannot determine void cut volume without baked mesh or void mesh.
                    double voidVol = ComputeMeshVolumeM3(fbMesh, 0.001);
                    if (voidVol <= 1e-9 || !TryComputeMeshAabbM(fbMesh, 0.001, out var voidBb))
                        continue;

                    var targetIds = new List<string>();
                    if (fd.TryGetValue("cuts_form_ids", out var cutsObj) && cutsObj is IList<object> cuts && cuts.Count > 0)
                    {
                        foreach (var c in cuts)
                        {
                            string cid = Convert.ToString(c)?.Trim();
                            if (!string.IsNullOrEmpty(cid) && solidInfos.ContainsKey(cid))
                                targetIds.Add(cid);
                        }
                    }
                    else
                    {
                        foreach (var sid in solidOrder)
                        {
                            var si = solidInfos[sid];
                            if (si.HasAabb && ComputeAabbOverlapVolumeM3(si.Aabb, voidBb) > 1e-9)
                                targetIds.Add(sid);
                        }
                    }

                    double remainingVoid = voidVol;
                    foreach (var tid in targetIds)
                    {
                        if (remainingVoid <= 1e-9)
                            break;
                        var si = solidInfos[tid];
                        double cutEst = si.HasAabb
                            ? Math.Min(remainingVoid, ComputeAabbOverlapVolumeM3(si.Aabb, voidBb))
                            : Math.Min(remainingVoid, si.VolM3);
                        cutEst = Math.Min(cutEst, si.VolM3);
                        solidInfos[tid] = (Math.Max(0.0, si.VolM3 - cutEst), si.Aabb, si.HasAabb);
                        remainingVoid = Math.Max(0.0, remainingVoid - cutEst);
                    }
                }
            }

            double netVol = solidOrder.Sum(id => solidInfos[id].VolM3);
            return netVol > 1e-9 ? (double?)netVol : null;
        }

        internal static (int SolidCount, double VolumeM3, int MaterializedCount) MeasureFamilySolidsAndMaterials(
            Document famDoc,
            FamilyManager famMgr,
            HashSet<long> templateExtrusionIds)
        {
            var opts = new Options { ComputeReferences = false, IncludeNonVisibleObjects = false };

            double MeasureSolidVolumeFt3(Element e)
            {
                double v = 0.0;
                try
                {
                    var ge = e.get_Geometry(opts);
                    if (ge != null)
                    {
                        foreach (GeometryObject go in ge)
                            if (go is Solid s && s.Volume > 1e-9)
                                v += s.Volume;
                    }
                }
                catch { }
                return v;
            }

            bool HasAssignedMaterial(Element e)
            {
                try
                {
                    var mp = e.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
                    if (mp != null)
                    {
                        var assoc = famMgr?.GetAssociatedFamilyParameter(mp);
                        var mId = mp.AsElementId();
                        if (assoc != null || (mId != null && mId != ElementId.InvalidElementId))
                            return true;
                    }
                }
                catch { }
                return false;
            }

            var combinations = new List<MeasuredCombinationRecord>();
            foreach (GeomCombination gc in new FilteredElementCollector(famDoc).OfClass(typeof(GeomCombination)).Cast<GeomCombination>())
            {
                var rec = new MeasuredCombinationRecord
                {
                    Id = gc.Id.Value,
                    VolumeFt3 = MeasureSolidVolumeFt3(gc),
                    HasMaterial = HasAssignedMaterial(gc)
                };
                try
                {
                    var members = gc.AllMembers;
                    if (members != null)
                    {
                        foreach (CombinableElement ce in members)
                        {
                            if (ce != null && ce.IsValidObject)
                                rec.MemberIds.Add(ce.Id.Value);
                        }
                    }
                }
                catch { }
                combinations.Add(rec);
            }

            // GenericForm covers Extrusion, Blend, Sweep, SweptBlend and Revolution (ARC-123: blends were not counted).
            var genericForms = new List<MeasuredFormRecord>();
            foreach (GenericForm gf in new FilteredElementCollector(famDoc).OfClass(typeof(GenericForm)).Cast<GenericForm>())
            {
                bool isTemplate = templateExtrusionIds != null && templateExtrusionIds.Contains(gf.Id.Value);
                genericForms.Add(new MeasuredFormRecord
                {
                    Id = gf.Id.Value,
                    IsSolid = gf.IsSolid,
                    IsTemplate = isTemplate,
                    VolumeFt3 = (!gf.IsSolid || isTemplate) ? 0.0 : MeasureSolidVolumeFt3(gf),
                    HasMaterial = (!gf.IsSolid || isTemplate) ? false : HasAssignedMaterial(gf)
                });
            }

            var freeForms = new List<MeasuredFormRecord>();
            foreach (FreeFormElement ffe in new FilteredElementCollector(famDoc).OfClass(typeof(FreeFormElement)).Cast<FreeFormElement>())
            {
                freeForms.Add(new MeasuredFormRecord
                {
                    Id = ffe.Id.Value,
                    IsSolid = true,
                    IsTemplate = false,
                    VolumeFt3 = MeasureSolidVolumeFt3(ffe),
                    HasMaterial = HasAssignedMaterial(ffe)
                });
            }

            return AggregateFamilySolidsAndMaterials(combinations, genericForms, freeForms);
        }
    }
}
