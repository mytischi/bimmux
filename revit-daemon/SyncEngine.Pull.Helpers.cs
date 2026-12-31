using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;
using Autodesk.Revit.DB.Electrical;
using Autodesk.Revit.DB.Mechanical;
using Autodesk.Revit.DB.Plumbing;

namespace Bimmux.RevitDaemon
{
    internal static partial class SyncEngine
    {
        private static List<object> ExtractWallInserts(Document doc, Wall wall, CoordContext ctx, Transform linkXf)
        {
            var list = new List<object>();
            IList<ElementId> ids;
            try { ids = wall.FindInserts(true, false, true, true); }
            catch { return list; }

            if (ids == null || ids.Count == 0) return list;

            foreach (var id in ids)
            {
                var ins = doc.GetElement(id);
                if (ins == null) continue;

                var rec = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = ins.Id.Value,
                    ["unique_id"] = ins.UniqueId ?? string.Empty,
                    ["category"] = ins.Category?.Name ?? string.Empty,
                    ["name"] = ins.Name ?? string.Empty
                };

                if (ins is FamilyInstance fi)
                {
                    rec["family_name"] = fi.Symbol?.FamilyName ?? string.Empty;
                    rec["type_name"] = fi.Symbol?.Name ?? string.Empty;
                }

                BoundingBoxXYZ bb = null;
                try { bb = ins.get_BoundingBox(null); } catch { }
                if (bb != null && bb.Min != null && bb.Max != null)
                {
                    XYZ bmin = bb.Min, bmax = bb.Max;
                    if (linkXf != null && !linkXf.IsIdentity)
                    {
                        var corners = new[]
                        {
                            linkXf.OfPoint(new XYZ(bmin.X, bmin.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmin.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmax.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmax.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmin.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmin.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmax.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmax.Y, bmax.Z))
                        };
                        bmin = new XYZ(corners.Min(c => c.X), corners.Min(c => c.Y), corners.Min(c => c.Z));
                        bmax = new XYZ(corners.Max(c => c.X), corners.Max(c => c.Y), corners.Max(c => c.Z));
                    }

                    var center = (bmin + bmax) * 0.5;
                    rec["center"] = ctx.FromRevitXyz(center);
                    rec["bbox_min"] = ctx.FromRevitXyz(bmin);
                    rec["bbox_max"] = ctx.FromRevitXyz(bmax);

                    // ARC-70: Prefer explicit family width/height parameters; otherwise project onto host wall tangent
                    // instead of taking world XY bounding-box diagonal (which inflated width by wall thickness).
                    double widthFt = TryReadInsertDimensionFt(ins, isHeight: false);
                    double heightFt = TryReadInsertDimensionFt(ins, isHeight: true);
                    if (widthFt <= 1e-4)
                    {
                        XYZ wallDir = null;
                        if (wall.Location is LocationCurve wlc && wlc.Curve is Line wline)
                        {
                            var d = wline.Direction;
                            if (linkXf != null && !linkXf.IsIdentity) d = linkXf.OfVector(d);
                            double xyLen = Math.Sqrt(d.X * d.X + d.Y * d.Y);
                            if (xyLen > 1e-6) wallDir = new XYZ(d.X / xyLen, d.Y / xyLen, 0);
                        }
                        if (wallDir != null)
                        {
                            double dx = bmax.X - bmin.X;
                            double dy = bmax.Y - bmin.Y;
                            double ax = Math.Abs(wallDir.X);
                            double ay = Math.Abs(wallDir.Y);
                            // World AABB of W x T rotated by theta: dx = W*ax + T*ay, dy = W*ay + T*ax
                            // => dx*ax + dy*ay = W*(ax^2 + ay^2) + 2*T*ax*ay = W + 2*T*ax*ay
                            double projected = dx * ax + dy * ay - 2.0 * wall.Width * ax * ay;
                            widthFt = projected > 1e-3 ? projected : Math.Max(dx, dy);
                        }
                        else
                        {
                            widthFt = Math.Max(bmax.X - bmin.X, bmax.Y - bmin.Y);
                        }
                    }
                    if (heightFt <= 1e-4)
                        heightFt = bmax.Z - bmin.Z;

                    rec["width"] = ctx.FromFeet(widthFt);
                    rec["height"] = ctx.FromFeet(heightFt);
                }

                list.Add(rec);
            }

            return list;
        }

        internal static double? ResolvePulledThicknessMm(
            double? compoundWidthFt,
            IEnumerable<double?> paramThicknessesFt = null,
            double? bboxThicknessFt = null)
        {
            const double minFt = 1e-6;
            if (compoundWidthFt.HasValue && !double.IsNaN(compoundWidthFt.Value) &&
                !double.IsInfinity(compoundWidthFt.Value) && compoundWidthFt.Value > minFt)
            {
                return Math.Round(compoundWidthFt.Value * ViewCoordProjector.MmPerFoot, 2);
            }

            if (paramThicknessesFt != null)
            {
                foreach (var cand in paramThicknessesFt)
                {
                    if (cand.HasValue && !double.IsNaN(cand.Value) &&
                        !double.IsInfinity(cand.Value) && cand.Value > minFt)
                    {
                        return Math.Round(cand.Value * ViewCoordProjector.MmPerFoot, 2);
                    }
                }
            }

            if (bboxThicknessFt.HasValue && !double.IsNaN(bboxThicknessFt.Value) &&
                !double.IsInfinity(bboxThicknessFt.Value) && bboxThicknessFt.Value > minFt)
            {
                return Math.Round(bboxThicknessFt.Value * ViewCoordProjector.MmPerFoot, 2);
            }

            return null;
        }

        internal static bool TryRegisterPulledSystemType(
            string kind,
            string typeName,
            double? thicknessMm,
            List<object> outSystemTypes,
            HashSet<string> seenSystemTypeKeys)
        {
            if (outSystemTypes == null || seenSystemTypeKeys == null)
                return false;

            string normKind = (kind ?? string.Empty).Trim().ToLowerInvariant();
            string normName = (typeName ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(normKind) || string.IsNullOrEmpty(normName))
                return false;

            if (!thicknessMm.HasValue || double.IsNaN(thicknessMm.Value) ||
                double.IsInfinity(thicknessMm.Value) || thicknessMm.Value <= 0.0)
            {
                return false;
            }

            double roundedMm = Math.Round(thicknessMm.Value, 2);
            if (roundedMm <= 0.0)
                return false;

            string dedupKey = normKind + ":" + normName.ToLowerInvariant();
            if (!seenSystemTypeKeys.Add(dedupKey))
                return false;

            outSystemTypes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["kind"] = normKind,
                ["name"] = normName,
                ["thickness_mm"] = roundedMm
            });
            return true;
        }

        private static double? TryGetCompoundStructureWidthFt(HostObjAttributes hostType)
        {
            if (hostType == null)
                return null;
            try
            {
                var cs = hostType.GetCompoundStructure();
                if (cs != null)
                {
                    double w = cs.GetWidth();
                    if (!double.IsNaN(w) && !double.IsInfinity(w) && w > 1e-6)
                        return w;
                }
            }
            catch { }
            return null;
        }

        private static double? TryExtractHostThicknessMm(
            HostObjAttributes hostType,
            Element instance,
            BuiltInParameter[] fallbackBips,
            bool allowBboxZFallback)
        {
            double? compoundWidthFt = TryGetCompoundStructureWidthFt(hostType);
            if (compoundWidthFt.HasValue)
                return ResolvePulledThicknessMm(compoundWidthFt);

            var paramCandidates = new List<double?>();
            if (fallbackBips != null)
            {
                foreach (var bip in fallbackBips)
                {
                    var pInst = instance?.get_Parameter(bip);
                    if (pInst != null && pInst.HasValue && pInst.StorageType == StorageType.Double)
                        paramCandidates.Add(pInst.AsDouble());

                    var pType = hostType?.get_Parameter(bip);
                    if (pType != null && pType.HasValue && pType.StorageType == StorageType.Double)
                        paramCandidates.Add(pType.AsDouble());
                }
            }

            double? bboxThicknessFt = null;
            if (allowBboxZFallback && instance != null)
            {
                try
                {
                    var bb = instance.get_BoundingBox(null);
                    if (bb != null && bb.Min != null && bb.Max != null)
                    {
                        double dz = bb.Max.Z - bb.Min.Z;
                        if (!double.IsNaN(dz) && !double.IsInfinity(dz) && dz > 1e-6)
                            bboxThicknessFt = dz;
                    }
                }
                catch { }
            }

            return ResolvePulledThicknessMm(null, paramCandidates, bboxThicknessFt);
        }

        private static void EnrichPulledDoorOrWindow(
            Document doc,
            FamilyInstance fi,
            Dictionary<string, object> obj,
            Dictionary<long, ViewPlan> floorPlansByLevel,
            ViewPlan fallbackFloorPlan,
            CoordContext ctx,
            Transform linkXf)
        {
            if (fi == null || obj == null || fi.Category == null)
                return;

            long catId = fi.Category.Id.Value;
            bool isDoor = catId == (long)BuiltInCategory.OST_Doors;
            bool isWindow = catId == (long)BuiltInCategory.OST_Windows;
            if (!isDoor && !isWindow)
                return;

            double widthFt = TryReadInsertDimensionFt(fi, isHeight: false);
            double heightFt = TryReadInsertDimensionFt(fi, isHeight: true);
            double? widthMm = widthFt > 1e-4 ? (double?)(widthFt * ViewCoordProjector.MmPerFoot) : null;
            double? heightMm = heightFt > 1e-4 ? (double?)(heightFt * ViewCoordProjector.MmPerFoot) : null;
            ApplyPulledOpeningDimensions(obj, widthMm, heightMm);

            if (isDoor && DrawingQa.TryExtractDoorSwingHinge(
                doc, fi, floorPlansByLevel, fallbackFloorPlan, ctx, linkXf,
                out var hingeXyMm, out string hingeSide))
            {
                ApplyPulledDoorHingeExtensions(obj, hingeXyMm, hingeSide);
            }
        }

        internal static void ApplyPulledOpeningDimensions(
            Dictionary<string, object> obj,
            double? widthMm,
            double? heightMm)
        {
            if (obj == null)
                return;

            bool hasW = widthMm.HasValue && !double.IsNaN(widthMm.Value) && !double.IsInfinity(widthMm.Value) && widthMm.Value > 0.0;
            bool hasH = heightMm.HasValue && !double.IsNaN(heightMm.Value) && !double.IsInfinity(heightMm.Value) && heightMm.Value > 0.0;
            if (!hasW && !hasH)
                return;

            if (!obj.TryGetValue("parameters", out var pObj) || !(pObj is Dictionary<string, object> paramMap))
            {
                paramMap = new Dictionary<string, object>(StringComparer.Ordinal);
                obj["parameters"] = paramMap;
            }

            if (hasW && !paramMap.ContainsKey("Width"))
            {
                paramMap["Width"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["value"] = Math.Round(widthMm.Value, 2),
                    ["unit"] = "mm"
                };
            }
            if (hasH && !paramMap.ContainsKey("Height"))
            {
                paramMap["Height"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["value"] = Math.Round(heightMm.Value, 2),
                    ["unit"] = "mm"
                };
            }

            if (hasW && hasH)
            {
                if (!obj.TryGetValue("extensions", out var extObj) || !(extObj is Dictionary<string, object> extMap))
                {
                    extMap = new Dictionary<string, object>(StringComparer.Ordinal);
                    obj["extensions"] = extMap;
                }
                extMap["opening_dims_mm"] = new List<object>
                {
                    Math.Round(widthMm.Value, 2),
                    Math.Round(heightMm.Value, 2)
                };
            }
        }

        internal static void ApplyPulledDoorHingeExtensions(
            Dictionary<string, object> obj,
            (double XMm, double YMm) hingeXyMm,
            string hingeSide)
        {
            if (obj == null)
                return;

            if (!obj.TryGetValue("extensions", out var extObj) || !(extObj is Dictionary<string, object> extMap))
            {
                extMap = new Dictionary<string, object>(StringComparer.Ordinal);
                obj["extensions"] = extMap;
            }
            extMap["hinge_xy_mm"] = new List<object>
            {
                Math.Round(hingeXyMm.XMm, 2),
                Math.Round(hingeXyMm.YMm, 2)
            };
            if (!string.IsNullOrWhiteSpace(hingeSide))
                extMap["hinge_side"] = hingeSide.Trim();
        }

        private static double TryReadInsertDimensionFt(Element ins, bool isHeight)
        {
            var bips = isHeight
                ? new[] { BuiltInParameter.DOOR_HEIGHT, BuiltInParameter.WINDOW_HEIGHT, BuiltInParameter.FAMILY_HEIGHT_PARAM, BuiltInParameter.GENERIC_HEIGHT }
                : new[] { BuiltInParameter.DOOR_WIDTH, BuiltInParameter.WINDOW_WIDTH, BuiltInParameter.FAMILY_WIDTH_PARAM, BuiltInParameter.GENERIC_WIDTH };

            Element typeEl = (ins is FamilyInstance fi) ? fi.Symbol : null;
            foreach (var bip in bips)
            {
                var pInst = ins.get_Parameter(bip);
                if (pInst != null && pInst.HasValue && pInst.StorageType == StorageType.Double)
                {
                    double v = pInst.AsDouble();
                    if (v > 1e-4) return v;
                }
                var pType = typeEl?.get_Parameter(bip);
                if (pType != null && pType.HasValue && pType.StorageType == StorageType.Double)
                {
                    double v = pType.AsDouble();
                    if (v > 1e-4) return v;
                }
            }

            string paramName = isHeight ? "Height" : "Width";
            var npInst = ins.LookupParameter(paramName);
            if (npInst != null && npInst.HasValue && npInst.StorageType == StorageType.Double)
            {
                double v = npInst.AsDouble();
                if (v > 1e-4) return v;
            }
            var npType = typeEl?.LookupParameter(paramName);
            if (npType != null && npType.HasValue && npType.StorageType == StorageType.Double)
            {
                double v = npType.AsDouble();
                if (v > 1e-4) return v;
            }
            return 0.0;
        }

        private static string SlugifyKey(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "link";
            var chars = raw.Select(c => (char.IsLetterOrDigit(c) || c == '_' || c == '-') ? c : '_').ToArray();
            var s = new string(chars).Trim('_');
            return string.IsNullOrEmpty(s) ? "link" : s;
        }

        private static Dictionary<string, object> BuildPulledBase(
            Element el,
            string kind,
            TrackRecord track,
            Dictionary<string, object> fields,
            IList<string> extraParams = null,
            bool includeQuantities = false)
        {
            var obj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = track?.SyncKey ?? $"revit/{kind}/{el.Id.Value}",
                ["kind"] = kind
            };

            foreach (var kv in fields)
                obj[kv.Key] = kv.Value;

            if (includeQuantities)
            {
                var qty = ExtractRevitSiQuantities(el);
                if (qty.Count > 0)
                    obj["quantities"] = qty;
            }

            bool isSpatialTep = kind == "room" || kind == "area";
            var parameters = ReadPulledElementParameters(el, extraParams, isSpatialTep, fields);
            if (parameters.Count > 0)
                obj["parameters"] = parameters;

            var revitMeta = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["unique_id"] = el.UniqueId ?? string.Empty,
                ["element_id"] = el.Id.Value,
                ["category"] = el.Category?.Name ?? string.Empty,
                ["tracked"] = track != null,
                ["source_id"] = track?.SourceId
            };
            if (!string.IsNullOrEmpty(track?.OriginOwner))
                revitMeta["origin_owner"] = track.OriginOwner;

            if (el.Document != null)
            {
                if (el.Document.IsWorkshared && el.WorksetId != null && el.WorksetId != WorksetId.InvalidWorksetId)
                {
                    try
                    {
                        var ws = el.Document.GetWorksetTable().GetWorkset(el.WorksetId);
                        if (ws != null && ws.Kind == WorksetKind.UserWorkset && !string.IsNullOrEmpty(ws.Name))
                            revitMeta["workset"] = ws.Name;
                    }
                    catch { }
                }

                if (el.CreatedPhaseId != null && el.CreatedPhaseId != ElementId.InvalidElementId)
                {
                    var ph = el.Document.GetElement(el.CreatedPhaseId) as Phase;
                    if (ph != null && !string.IsNullOrEmpty(ph.Name))
                        revitMeta["phase"] = ph.Name;
                }
            }

            string ifcClass = el.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_AS)?.AsString();
            string ifcPredef = el.get_Parameter(BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE)?.AsString();
            string ifcTypeClass = null;
            string ifcTypePredef = null;
            if (el.Document != null)
            {
                var typeId = el.GetTypeId();
                if (typeId != null && typeId != ElementId.InvalidElementId)
                {
                    var typeEl = el.Document.GetElement(typeId);
                    if (typeEl != null)
                    {
                        ifcTypeClass = typeEl.get_Parameter(BuiltInParameter.IFC_EXPORT_ELEMENT_TYPE_AS)?.AsString();
                        ifcTypePredef = typeEl.get_Parameter(BuiltInParameter.IFC_EXPORT_PREDEFINEDTYPE_TYPE)?.AsString();
                    }
                }
            }
            ApplyPulledIfcExtensions(obj, ifcClass, ifcTypeClass, ifcPredef, ifcTypePredef);

            obj["revit"] = revitMeta;
            return obj;
        }

        internal static Dictionary<string, object> ReadPulledElementParameters(
            Element el,
            IList<string> extraParams = null,
            bool isSpatialTep = false,
            Dictionary<string, object> fields = null)
        {
            var parameters = new Dictionary<string, object>(StringComparer.Ordinal);
            if (el == null)
                return parameters;

            var mark = el.get_Parameter(BuiltInParameter.ALL_MODEL_MARK)?.AsString();
            if (!string.IsNullOrEmpty(mark)) parameters["Mark"] = mark;
            var comments = el.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS)?.AsString();
            if (!string.IsNullOrEmpty(comments)) parameters["Comments"] = comments;

            if (isSpatialTep)
            {
                if (fields != null && fields.TryGetValue("area_scheme", out var schemeObj) && schemeObj is string schemeStr && !string.IsNullOrEmpty(schemeStr))
                    parameters["AreaScheme"] = schemeStr;
                var dept = el.get_Parameter(BuiltInParameter.ROOM_DEPARTMENT)?.AsString();
                if (!string.IsNullOrEmpty(dept)) parameters["Department"] = dept;
                var occ = el.get_Parameter(BuiltInParameter.ROOM_OCCUPANCY)?.AsString();
                if (!string.IsNullOrEmpty(occ)) parameters["Occupancy"] = occ;
                var areaType = el.get_Parameter(BuiltInParameter.AREA_TYPE)?.AsValueString();
                if (!string.IsNullOrEmpty(areaType)) parameters["AreaType"] = areaType;
            }

            bool hasExtra = extraParams != null && extraParams.Count > 0;

            // Include RUS_* / МССК parameters, all non-empty Shared/Project parameters on Rooms & Areas
            // (for apartment mix / TEP schedules), plus any explicitly requested extra_params
            foreach (Parameter p in el.Parameters)
            {
                var pName = p?.Definition?.Name;
                if (string.IsNullOrEmpty(pName)) continue;

                bool isAgr = pName.StartsWith("RUS_", StringComparison.OrdinalIgnoreCase) ||
                    pName.IndexOf("МССК", StringComparison.OrdinalIgnoreCase) >= 0;

                if (isAgr)
                {
                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        parameters[pName] = val;
                    continue;
                }

                if (isSpatialTep && !parameters.ContainsKey(pName) && p.HasValue)
                {
                    bool isCustomSharedOrProject = p.IsShared ||
                        (p.Definition is InternalDefinition idef && idef.BuiltInParameter == BuiltInParameter.INVALID);
                    if (isCustomSharedOrProject)
                    {
                        var val = ReadPulledParameterValue(p);
                        if (val != null)
                            parameters[pName] = val;
                        continue;
                    }
                }

                if (hasExtra && !parameters.ContainsKey(pName) && MatchesExtraParam(pName, extraParams))
                {
                    var val = ReadPulledParameterValue(p);
                    if (val != null)
                        parameters[pName] = val;
                }
            }

            return parameters;
        }

        private static bool MatchesExtraParam(string paramName, IList<string> extraParams)
        {
            for (int i = 0; i < extraParams.Count; i++)
            {
                var pattern = extraParams[i];
                if (string.IsNullOrEmpty(pattern)) continue;

                int starIdx = pattern.IndexOf('*');
                if (starIdx < 0)
                {
                    if (string.Equals(paramName, pattern, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                else if (pattern == "*")
                {
                    return true;
                }
                else if (pattern.StartsWith("*", StringComparison.Ordinal) && pattern.EndsWith("*", StringComparison.Ordinal) && pattern.Length > 2)
                {
                    var mid = pattern.Substring(1, pattern.Length - 2);
                    if (paramName.IndexOf(mid, StringComparison.OrdinalIgnoreCase) >= 0)
                        return true;
                }
                else if (pattern.EndsWith("*", StringComparison.Ordinal))
                {
                    var prefix = pattern.Substring(0, pattern.Length - 1);
                    if (paramName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                else if (pattern.StartsWith("*", StringComparison.Ordinal))
                {
                    var suffix = pattern.Substring(1);
                    if (paramName.EndsWith(suffix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
                else
                {
                    var prefix = pattern.Substring(0, starIdx);
                    var suffix = pattern.Substring(starIdx + 1);
                    if (paramName.Length >= prefix.Length + suffix.Length &&
                        paramName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) &&
                        paramName.EndsWith(suffix, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }
            return false;
        }

        private static Dictionary<string, object> ExtractRevitSiQuantities(Element el)
        {
            var q = new Dictionary<string, object>(StringComparer.Ordinal);
            if (el == null) return q;

            var pArea = el.get_Parameter(BuiltInParameter.HOST_AREA_COMPUTED);
            if (pArea != null && pArea.HasValue && pArea.StorageType == StorageType.Double)
            {
                double areaM2 = UnitUtils.ConvertFromInternalUnits(pArea.AsDouble(), UnitTypeId.SquareMeters);
                if (areaM2 > 1e-6) q["area_m2"] = Math.Round(areaM2, 4);
            }

            var pVol = el.get_Parameter(BuiltInParameter.HOST_VOLUME_COMPUTED);
            if (pVol != null && pVol.HasValue && pVol.StorageType == StorageType.Double)
            {
                double volM3 = UnitUtils.ConvertFromInternalUnits(pVol.AsDouble(), UnitTypeId.CubicMeters);
                if (volM3 > 1e-6) q["volume_m3"] = Math.Round(volM3, 4);
            }

            var pLen = el.get_Parameter(BuiltInParameter.CURVE_ELEM_LENGTH);
            if (pLen != null && pLen.HasValue && pLen.StorageType == StorageType.Double)
            {
                double lenM = UnitUtils.ConvertFromInternalUnits(pLen.AsDouble(), UnitTypeId.Meters);
                if (lenM > 1e-6) q["length_m"] = Math.Round(lenM, 4);
            }

            return q;
        }

        private static object ReadPulledParameterValue(Parameter p)
        {
            if (p == null || !p.HasValue) return null;

            switch (p.StorageType)
            {
                case StorageType.String:
                {
                    var s = p.AsString();
                    return string.IsNullOrEmpty(s) ? null : s;
                }
                case StorageType.Integer:
                {
                    try
                    {
                        if (p.Definition != null && p.Definition.GetDataType() == SpecTypeId.Boolean.YesNo)
                            return p.AsInteger() != 0;
                    }
                    catch { }
                    return p.AsInteger();
                }
                case StorageType.Double:
                {
                    double raw = p.AsDouble();
                    var kind = BimBuilder.ClassifyDoubleParameterKind(p);
                    return ParameterValueConverter.ConvertRevitInternalDoubleForPull(raw, kind);
                }
                case StorageType.ElementId:
                {
                    var vs = p.AsValueString();
                    if (!string.IsNullOrEmpty(vs)) return vs;
                    var eid = p.AsElementId();
                    return (eid != null && eid != ElementId.InvalidElementId) ? (object)eid.Value : null;
                }
                default:
                    return null;
            }
        }

        /// <summary>
        /// Pure-managed rotation resolution cascade for FamilyInstance extraction (ARC-106):
        /// 1) LocationPoint.Rotation (may throw InvalidOperationException in Revit for tilted/hosted/non-vertical instances)
        /// 2) GetTransform().BasisX projected onto XY plane
        /// 3) HandOrientation projected onto XY plane
        /// Never throws; returns false when no finite XY rotation can be extracted.
        /// </summary>
        internal static bool TryResolveRotationRadFromSources(
            Func<double> readLocationRotation,
            Func<(double X, double Y, double Z)?> readTransformBasisX,
            Func<(double X, double Y, double Z)?> readHandOrientation,
            out double rotationRad,
            out string source)
        {
            rotationRad = 0.0;
            source = "unavailable";

            if (readLocationRotation != null)
            {
                try
                {
                    double r = readLocationRotation();
                    if (!double.IsNaN(r) && !double.IsInfinity(r))
                    {
                        rotationRad = r;
                        source = "location_point";
                        return true;
                    }
                }
                catch { }
            }

            if (readTransformBasisX != null)
            {
                try
                {
                    var bx = readTransformBasisX();
                    if (bx.HasValue)
                    {
                        double xyLen = Math.Sqrt(bx.Value.X * bx.Value.X + bx.Value.Y * bx.Value.Y);
                        if (xyLen > 1e-6 && !double.IsNaN(xyLen) && !double.IsInfinity(xyLen))
                        {
                            rotationRad = Math.Atan2(bx.Value.Y, bx.Value.X);
                            source = "transform_basis_x";
                            return true;
                        }
                    }
                }
                catch { }
            }

            if (readHandOrientation != null)
            {
                try
                {
                    var ho = readHandOrientation();
                    if (ho.HasValue)
                    {
                        double xyLen = Math.Sqrt(ho.Value.X * ho.Value.X + ho.Value.Y * ho.Value.Y);
                        if (xyLen > 1e-6 && !double.IsNaN(xyLen) && !double.IsInfinity(xyLen))
                        {
                            rotationRad = Math.Atan2(ho.Value.Y, ho.Value.X);
                            source = "hand_orientation";
                            return true;
                        }
                    }
                }
                catch { }
            }

            return false;
        }

        internal static bool TryExtractFamilyInstanceRotationRad(
            FamilyInstance fi,
            LocationPoint lp,
            out double rotationRad,
            out string source)
        {
            return TryResolveRotationRadFromSources(
                readLocationRotation: () =>
                {
                    var activeLp = (fi?.Location as LocationPoint) ?? lp;
                    if (activeLp == null) throw new InvalidOperationException("No LocationPoint.");
                    return activeLp.Rotation;
                },
                readTransformBasisX: () =>
                {
                    var xf = fi?.GetTransform();
                    if (xf == null || xf.BasisX == null) return null;
                    return (xf.BasisX.X, xf.BasisX.Y, xf.BasisX.Z);
                },
                readHandOrientation: () =>
                {
                    var ho = fi?.HandOrientation;
                    if (ho == null) return null;
                    return (ho.X, ho.Y, ho.Z);
                },
                out rotationRad,
                out source);
        }

        private static XYZ TryGetOrientationSafe(Func<XYZ> getter)
        {
            try { return getter?.Invoke(); }
            catch { return null; }
        }

        private static void RecordPullRotationWarning(List<object> outDiagnostics, FamilyInstance fi, string scope)
        {
            long eid = fi?.Id?.Value ?? -1L;
            string fam = fi?.Symbol?.FamilyName ?? string.Empty;
            outDiagnostics.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["filter"] = "bimmux-revit-daemon",
                ["level"] = "warn",
                ["code"] = "PULL_ROTATION_UNAVAILABLE",
                ["message"] = $"Could not extract rotation for {scope} FamilyInstance element_id={eid} ('{fam}'); omitted rotation_deg.",
                ["metrics"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = eid,
                    ["scope"] = scope,
                    ["family_name"] = fam
                }
            });
        }

        private static void RecordPullElementSkippedWarning(List<object> outDiagnostics, Element el, string scope, Exception ex)
        {
            long eid = el?.Id?.Value ?? -1L;
            string name = el?.Name ?? string.Empty;
            outDiagnostics.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["filter"] = "bimmux-revit-daemon",
                ["level"] = "warn",
                ["code"] = "PULL_ELEMENT_SKIPPED",
                ["message"] = $"Skipped {scope} element_id={eid} ('{name}') during pull: {ex.Message}",
                ["metrics"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = eid,
                    ["scope"] = scope
                }
            });
        }

        private static double NormalizePullRotationDeg(double revitRotRad, CoordContext ctx, Transform linkXf)
        {
            double rad = revitRotRad;
            if (linkXf != null && !linkXf.IsIdentity)
                rad += Math.Atan2(linkXf.BasisX.Y, linkXf.BasisX.X);
            if (ctx != null && Math.Abs(ctx.RotationRad) > 1e-9)
                rad -= ctx.RotationRad;

            double deg = (rad * 180.0 / Math.PI) % 360.0;
            if (deg < 0.0) deg += 360.0;
            if (Math.Abs(deg - 360.0) < 1e-4) deg = 0.0;
            return Math.Round(deg, 4);
        }

        private static (double? ScalarSlopeDeg, List<Dictionary<string, object>> EdgeSlopesField) TryExtractRoofSlopes(
            Document doc,
            FootPrintRoof roof,
            ElementId sketchId)
        {
            if (doc == null || roof == null || sketchId == null || sketchId == ElementId.InvalidElementId)
                return (null, null);
            var sketch = doc.GetElement(sketchId) as Sketch;
            if (sketch == null || sketch.Profile == null || sketch.Profile.Size == 0)
                return (null, null);

            var outerSegments = new List<RoofEdgeSegment2d>();
            foreach (Curve c in sketch.Profile.get_Item(0))
                outerSegments.Add(BimBuilder.ToRoofEdgeSegment2d(c));
            if (outerSegments.Count == 0)
                return (null, null);

            var sketchCurves = new List<ModelCurve>();
            var sketchSegments = new List<RoofEdgeSegment2d>();
            foreach (var eid in sketch.GetAllElements())
            {
                if (doc.GetElement(eid) is ModelCurve mc && !mc.IsReferenceLine)
                {
                    sketchCurves.Add(mc);
                    sketchSegments.Add(BimBuilder.ToRoofEdgeSegment2d(mc.GeometryCurve));
                }
            }
            if (sketchCurves.Count == 0)
                return (null, null);

            int[] matched = RoofSlopeHelper.MatchCurvesToBoundaryEdges(outerSegments, sketchSegments);
            var orderedEdges = new List<RoofEdgeSlope>(outerSegments.Count);
            for (int i = 0; i < outerSegments.Count; i++)
            {
                int mcIdx = matched[i];
                if (mcIdx < 0 || mcIdx >= sketchCurves.Count)
                {
                    orderedEdges.Add(RoofEdgeSlope.Gable);
                    continue;
                }
                var mc = sketchCurves[mcIdx];
                try
                {
                    if (roof.get_DefinesSlope(mc))
                    {
                        double tanSlope = roof.get_SlopeAngle(mc);
                        if (tanSlope > 1e-6)
                        {
                            double deg = Math.Round(Math.Atan(tanSlope) * 180.0 / Math.PI, 3);
                            orderedEdges.Add(new RoofEdgeSlope(true, deg));
                        }
                        else
                        {
                            orderedEdges.Add(RoofEdgeSlope.Gable);
                        }
                    }
                    else
                    {
                        orderedEdges.Add(RoofEdgeSlope.Gable);
                    }
                }
                catch
                {
                    orderedEdges.Add(RoofEdgeSlope.Gable);
                }
            }

            return RoofSlopeHelper.SummarizePulledEdgeSlopes(orderedEdges);
        }

        private static List<(double X, double Y)> ExtractSketchOuterBoundaryVerticesFt(Sketch sketch, out bool allEdgesStraight)
        {
            allEdgesStraight = true;
            var verts = new List<(double X, double Y)>();
            if (sketch?.Profile == null || sketch.Profile.Size == 0)
                return verts;

            foreach (Curve c in sketch.Profile.get_Item(0))
            {
                if (c is Line)
                {
                    var p0 = c.GetEndPoint(0);
                    verts.Add((p0.X, p0.Y));
                }
                else
                {
                    allEdgesStraight = false;
                    var tess = c.Tessellate();
                    for (int i = 0; i < tess.Count - 1; i++)
                        verts.Add((tess[i].X, tess[i].Y));
                }
            }
            return verts;
        }

        private static bool TryExtractFloorSlopeArrow(
            Document doc,
            Floor floor,
            Sketch sketch,
            double floorBaseZFt,
            IReadOnlyList<(double X, double Y)> boundaryVertsFt,
            out (double X, double Y) arrowTailFt,
            out (double X, double Y) arrowHeadFt,
            out double tailZFt,
            out double signedSlopeTan)
        {
            arrowTailFt = (0.0, 0.0);
            arrowHeadFt = (0.0, 0.0);
            tailZFt = floorBaseZFt;
            signedSlopeTan = 0.0;
            if (doc == null || floor == null || sketch == null)
                return false;

            var sketchElemIds = sketch.GetAllElements();
            var floorSlopeP = floor.get_Parameter(BuiltInParameter.ROOF_SLOPE);
            double? floorSlopeVal = floorSlopeP != null && floorSlopeP.HasValue ? (double?)floorSlopeP.AsDouble() : null;

            // Pass 1: explicit slope arrow in the floor sketch (has SPECIFY_SLOPE_OR_OFFSET)
            foreach (var eid in sketchElemIds)
            {
                if (!(doc.GetElement(eid) is ModelCurve mc) || !(mc.GeometryCurve is Line arrowLine))
                    continue;
                var specParam = mc.get_Parameter(BuiltInParameter.SPECIFY_SLOPE_OR_OFFSET);
                if (specParam == null)
                    continue;

                var p0 = arrowLine.GetEndPoint(0);
                var p1 = arrowLine.GetEndPoint(1);
                double arrowLenXy = Math.Sqrt(Math.Pow(p1.X - p0.X, 2) + Math.Pow(p1.Y - p0.Y, 2));
                if (arrowLenXy < 1e-6)
                    continue;

                var tailLvlId = mc.get_Parameter(BuiltInParameter.SLOPE_ARROW_LEVEL_START)?.AsElementId();
                var headLvlId = mc.get_Parameter(BuiltInParameter.SLOPE_ARROW_LEVEL_END)?.AsElementId();
                double tailBaseZ = (tailLvlId != null && tailLvlId != ElementId.InvalidElementId && doc.GetElement(tailLvlId) is Level tl)
                    ? tl.ProjectElevation
                    : floorBaseZFt;
                double headBaseZ = (headLvlId != null && headLvlId != ElementId.InvalidElementId && doc.GetElement(headLvlId) is Level hl)
                    ? hl.ProjectElevation
                    : floorBaseZFt;
                double tailOff = mc.get_Parameter(BuiltInParameter.SLOPE_START_HEIGHT)?.AsDouble() ?? 0.0;
                double headOff = mc.get_Parameter(BuiltInParameter.SLOPE_END_HEIGHT)?.AsDouble() ?? 0.0;
                var arrowSlopeP = mc.get_Parameter(BuiltInParameter.ROOF_SLOPE);

                var (resolvedTailZ, resolvedSlope) = BimBuilder.ResolveSlopeArrowSlopeAndTailZ(
                    specParam.HasValue ? (int?)specParam.AsInteger() : null,
                    arrowSlopeP != null && arrowSlopeP.HasValue ? (double?)arrowSlopeP.AsDouble() : null,
                    floorSlopeVal,
                    tailBaseZ,
                    headBaseZ,
                    tailOff,
                    headOff,
                    arrowLenXy);

                if (Math.Abs(resolvedSlope) > 1e-9)
                {
                    arrowTailFt = (p0.X, p0.Y);
                    arrowHeadFt = (p1.X, p1.Y);
                    tailZFt = resolvedTailZ;
                    signedSlopeTan = resolvedSlope;
                    return true;
                }
            }

            // Pass 2: fallback for a slope-defining boundary edge (CURVE_IS_SLOPE_DEFINING)
            foreach (var eid in sketchElemIds)
            {
                if (!(doc.GetElement(eid) is ModelCurve mc) || !(mc.GeometryCurve is Line edgeLine))
                    continue;
                var defSlope = mc.get_Parameter(BuiltInParameter.CURVE_IS_SLOPE_DEFINING);
                if (defSlope == null || !defSlope.HasValue || defSlope.AsInteger() == 0)
                    continue;
                var slopeP = mc.get_Parameter(BuiltInParameter.ROOF_SLOPE) ?? floorSlopeP;
                if (slopeP == null || !slopeP.HasValue || Math.Abs(slopeP.AsDouble()) <= 1e-9)
                    continue;

                var e0 = edgeLine.GetEndPoint(0);
                var e1 = edgeLine.GetEndPoint(1);
                double ex = e1.X - e0.X;
                double ey = e1.Y - e0.Y;
                double elen = Math.Sqrt(ex * ex + ey * ey);
                if (elen < 1e-6)
                    continue;

                var mid = ((e0.X + e1.X) * 0.5, (e0.Y + e1.Y) * 0.5);
                double nx = -ey / elen;
                double ny = ex / elen;
                if (boundaryVertsFt != null && boundaryVertsFt.Count > 0)
                {
                    double cx = boundaryVertsFt.Average(v => v.X);
                    double cy = boundaryVertsFt.Average(v => v.Y);
                    if ((cx - mid.Item1) * nx + (cy - mid.Item2) * ny < 0.0)
                    {
                        nx = -nx;
                        ny = -ny;
                    }
                }

                arrowTailFt = mid;
                arrowHeadFt = (mid.Item1 + nx, mid.Item2 + ny);
                tailZFt = floorBaseZFt;
                signedSlopeTan = slopeP.AsDouble();
                return true;
            }

            return false;
        }

        private static (List<object> outer, List<object> openings) ExtractSketchLoops(Document doc, ElementId sketchId, CoordContext ctx, Transform linkXf = null)
        {
            var outer = new List<object>();
            var openings = new List<object>();
            var sketch = doc.GetElement(sketchId) as Sketch;
            if (sketch != null && sketch.Profile != null && sketch.Profile.Size > 0)
            {
                for (int i = 0; i < sketch.Profile.Size; i++)
                {
                    var loop = new List<object>();
                    foreach (Curve c in sketch.Profile.get_Item(i))
                        loop.Add(GeometryConverter.FromRevitCurve(c, ctx, linkXf));

                    if (i == 0) outer = loop;
                    else openings.Add(loop);
                }
            }
            return (outer, openings);
        }

        private static bool TryBuildPulledPropertyLine(
            DirectShape ds,
            Dictionary<string, object> mesh,
            CoordContext ctx,
            out Dictionary<string, object> fields)
        {
            fields = null;
            if (mesh == null)
                return false;
            var verts = ((List<object>)mesh["vertices"])
                .Select(v => ((IList<object>)v).Select(Convert.ToDouble).ToArray()).ToList();
            var faces = ((List<object>)mesh["faces"])
                .Select(f => ((IList<object>)f).Select(Convert.ToInt32).ToArray()).ToList();
            if (!BimBuilder.TryRebuildPropertyLine(verts, faces, ctx.FromFeet(0.5 / 304.8), out var ring, out double height))
                return false;

            double bottomFt = ds.get_BoundingBox(null)?.Min.Z ?? 0.0;
            fields = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["name"] = ds.Name ?? string.Empty,
                ["level"] = BimBuilder.PropertyLineLevel(ds, bottomFt)?.Name ?? string.Empty,
                ["boundary"] = ring.Select(p => (object)p.Cast<object>().ToList()).ToList(),
                ["height"] = Math.Round(height, 4)
            };
            return true;
        }

        private static Dictionary<string, object> ExtractElementMesh(Element el, CoordContext ctx, Transform linkXf = null)
        {
            var geom = el.get_Geometry(new Options { DetailLevel = ViewDetailLevel.Medium });
            if (geom == null) return null;

            var verts = new List<object>();
            var faces = new List<object>();

            void AppendMesh(Mesh m)
            {
                if (m == null || m.NumTriangles == 0) return;
                int baseIdx = verts.Count;
                for (int i = 0; i < m.Vertices.Count; i++)
                {
                    var v = m.Vertices[i];
                    if (linkXf != null && !linkXf.IsIdentity) v = linkXf.OfPoint(v);
                    verts.Add(ctx.FromRevitXyz(v));
                }
                for (int t = 0; t < m.NumTriangles; t++)
                {
                    var tri = m.get_Triangle(t);
                    faces.Add(new List<object>
                    {
                        baseIdx + (int)tri.get_Index(0),
                        baseIdx + (int)tri.get_Index(1),
                        baseIdx + (int)tri.get_Index(2)
                    });
                }
            }

            foreach (GeometryObject obj in geom)
            {
                if (obj is Mesh m)
                {
                    AppendMesh(m);
                }
                else if (obj is Solid solid && solid.Faces.Size > 0)
                {
                    foreach (Face f in solid.Faces)
                        AppendMesh(f.Triangulate());
                }
            }

            if (verts.Count < 3 || faces.Count == 0)
                return null;

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["vertices"] = verts,
                ["faces"] = faces
            };
        }

        internal static void ApplyPulledIfcExtensions(
            Dictionary<string, object> obj,
            string ifcClass,
            string ifcTypeClass,
            string ifcPredefinedType,
            string ifcTypePredefinedType)
        {
            if (obj == null)
                return;

            string c = string.IsNullOrWhiteSpace(ifcClass) ? null : ifcClass.Trim();
            string tc = string.IsNullOrWhiteSpace(ifcTypeClass) ? null : ifcTypeClass.Trim();
            string pt = string.IsNullOrWhiteSpace(ifcPredefinedType) ? null : ifcPredefinedType.Trim();
            string tpt = string.IsNullOrWhiteSpace(ifcTypePredefinedType) ? null : ifcTypePredefinedType.Trim();

            if (c == null && tc == null && pt == null && tpt == null)
                return;

            if (!obj.TryGetValue("extensions", out var extObj) || !(extObj is Dictionary<string, object> extMap))
            {
                extMap = new Dictionary<string, object>(StringComparer.Ordinal);
                obj["extensions"] = extMap;
            }
            if (!extMap.TryGetValue("ifc", out var ifcObj) || !(ifcObj is Dictionary<string, object> ifcMap))
            {
                ifcMap = new Dictionary<string, object>(StringComparer.Ordinal);
                extMap["ifc"] = ifcMap;
            }

            if (c != null) ifcMap["class"] = c;
            if (tc != null) ifcMap["type_class"] = tc;
            if (pt != null) ifcMap["predefined_type"] = pt;
            if (tpt != null) ifcMap["type_predefined_type"] = tpt;
        }

        internal static void ApplyPulledColumnTopFields(
            Dictionary<string, object> fields,
            string topLevelName,
            double? topOffsetDocUnits)
        {
            if (fields == null)
                return;
            if (!string.IsNullOrEmpty(topLevelName))
            {
                fields["top_level"] = topLevelName;
                if (topOffsetDocUnits.HasValue)
                    fields["top_offset"] = topOffsetDocUnits.Value;
            }
            else if (topOffsetDocUnits.HasValue && Math.Abs(topOffsetDocUnits.Value) > 1e-6)
            {
                fields["top_offset"] = topOffsetDocUnits.Value;
            }
        }
    }
}
