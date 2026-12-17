using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using Autodesk.Revit.DB;

namespace Bimpipe.RevitDaemon
{
    /// <summary>
    /// Coordinate frame & geometry conversion layer between Scene/BIM IR v0.1 (mm/m)
    /// and Revit internal units (decimal feet), including ShapeImporter (.3dm/.sat)
    /// with automatic TessellatedShapeBuilder Mesh fallback.
    /// </summary>
    internal sealed class CoordContext
    {
        public string Units { get; }
        public double ToFeetFactor { get; }
        public string OriginMode { get; }
        public XYZ OriginFeet { get; }
        public double RotationRad { get; }

        public CoordContext(Document doc, Dictionary<string, object> ir)
        {
            Units = (JsonCodec.GetString(ir, "units", "mm") ?? "mm").Trim().ToLowerInvariant();
            ToFeetFactor = Units == "m" ? (1.0 / 0.3048) : (1.0 / 304.8);

            var cs = JsonCodec.GetObject(ir, "coord_system");
            OriginMode = (JsonCodec.GetString(cs, "origin", "project_base") ?? "project_base").Trim().ToLowerInvariant();

            XYZ basePos = XYZ.Zero;
            if (doc != null && !doc.IsFamilyDocument)
            {
                if (OriginMode == "project_base")
                {
                    var pbp = BasePoint.GetProjectBasePoint(doc);
                    if (pbp != null) basePos = pbp.Position;
                }
                else if (OriginMode == "survey")
                {
                    var sp = BasePoint.GetSurveyPoint(doc);
                    if (sp != null) basePos = sp.Position;
                }
            }

            XYZ offsetFt = XYZ.Zero;
            if (cs.TryGetValue("offset", out var offObj) && offObj is IList<object> offList && offList.Count == 3)
            {
                offsetFt = new XYZ(
                    Convert.ToDouble(offList[0]) * ToFeetFactor,
                    Convert.ToDouble(offList[1]) * ToFeetFactor,
                    Convert.ToDouble(offList[2]) * ToFeetFactor);
            }

            OriginFeet = basePos + offsetFt;
            double rotDeg = 0.0;
            if (cs.TryGetValue("rotation_deg", out var rotObj) && rotObj != null)
                rotDeg = Convert.ToDouble(rotObj);
            RotationRad = rotDeg * Math.PI / 180.0;
        }

        public double ToFeet(double val) => val * ToFeetFactor;
        public double FromFeet(double feet) => Math.Round(feet / ToFeetFactor, 4);

        public CoordContext CreateLocalZeroOrigin()
        {
            var localIr = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["units"] = Units,
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["origin"] = "internal",
                    ["offset"] = new List<object> { 0, 0, 0 },
                    ["rotation_deg"] = 0
                }
            };
            return new CoordContext(null, localIr);
        }

        public XYZ ToRevitXyz(IList<object> pt)
        {
            if (pt == null || pt.Count != 3)
                throw new ArgumentException("Point3 must be a 3-element numeric array [x, y, z].");

            return ToRevitXyz(
                Convert.ToDouble(pt[0]),
                Convert.ToDouble(pt[1]),
                Convert.ToDouble(pt[2]));
        }

        public XYZ ToRevitXyz(double xVal, double yVal, double zVal)
        {
            double x = xVal * ToFeetFactor;
            double y = yVal * ToFeetFactor;
            double z = zVal * ToFeetFactor;

            if (Math.Abs(RotationRad) > 1e-9)
            {
                double c = Math.Cos(RotationRad);
                double s = Math.Sin(RotationRad);
                double rx = x * c - y * s;
                double ry = x * s + y * c;
                x = rx;
                y = ry;
            }

            return new XYZ(OriginFeet.X + x, OriginFeet.Y + y, OriginFeet.Z + z);
        }

        public XYZ ToRevitVector(IList<object> vec)
        {
            if (vec == null || vec.Count != 3)
                throw new ArgumentException("Vector3 must be a 3-element numeric array [dx, dy, dz].");

            double dx = Convert.ToDouble(vec[0]);
            double dy = Convert.ToDouble(vec[1]);
            double dz = Convert.ToDouble(vec[2]);

            if (Math.Abs(RotationRad) > 1e-9)
            {
                double c = Math.Cos(RotationRad);
                double s = Math.Sin(RotationRad);
                double rx = dx * c - dy * s;
                double ry = dx * s + dy * c;
                dx = rx;
                dy = ry;
            }

            var v = new XYZ(dx, dy, dz);
            double len = v.GetLength();
            return len > 1e-9 ? v / len : XYZ.Zero;
        }

        public List<object> FromRevitVector(XYZ vec)
        {
            if (vec == null) return null;
            double len = vec.GetLength();
            if (len <= 1e-9) return null;

            double dx = vec.X / len;
            double dy = vec.Y / len;
            double dz = vec.Z / len;

            if (Math.Abs(RotationRad) > 1e-9)
            {
                double c = Math.Cos(-RotationRad);
                double s = Math.Sin(-RotationRad);
                double rx = dx * c - dy * s;
                double ry = dx * s + dy * c;
                dx = rx;
                dy = ry;
            }

            return new List<object>
            {
                Math.Round(dx, 6),
                Math.Round(dy, 6),
                Math.Round(dz, 6)
            };
        }

        public List<object> FromRevitXyz(XYZ pt)
        {
            double dx = pt.X - OriginFeet.X;
            double dy = pt.Y - OriginFeet.Y;
            double dz = pt.Z - OriginFeet.Z;

            if (Math.Abs(RotationRad) > 1e-9)
            {
                double c = Math.Cos(-RotationRad);
                double s = Math.Sin(-RotationRad);
                double rx = dx * c - dy * s;
                double ry = dx * s + dy * c;
                dx = rx;
                dy = ry;
            }

            return new List<object>
            {
                FromFeet(dx),
                FromFeet(dy),
                FromFeet(dz)
            };
        }
    }

    internal static class GeometryConverter
    {
        public static Curve ToRevitCurve(Dictionary<string, object> curveObj, CoordContext ctx, double shortCurveTol)
        {
            if (curveObj == null)
                throw new ArgumentException("Curve object is required.");

            var type = (JsonCodec.GetString(curveObj, "type", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
            switch (type)
            {
                case "line":
                {
                    var p0 = ctx.ToRevitXyz(GetList(curveObj, "start"));
                    var p1 = ctx.ToRevitXyz(GetList(curveObj, "end"));
                    double lenFt = p0.DistanceTo(p1);
                    if (lenFt <= shortCurveTol)
                    {
                        double lenMm = Math.Round(UnitUtils.ConvertFromInternalUnits(lenFt, UnitTypeId.Millimeters), 3);
                        double minMm = Math.Round(UnitUtils.ConvertFromInternalUnits(shortCurveTol, UnitTypeId.Millimeters), 3);
                        throw new BimpipeException(
                            "SHORT_CURVE",
                            $"Line curve length ({lenMm} mm) is below Revit short-curve tolerance ({minMm} mm).",
                            hint: $"Remove or extend curve segments shorter than {Math.Ceiling(minMm + 0.5)} mm.",
                            retryable: false,
                            field: "curve",
                            context: new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["length_mm"] = lenMm,
                                ["min_mm"] = minMm
                            });
                    }
                    return Line.CreateBound(p0, p1);
                }
                case "arc":
                {
                    var p0 = ctx.ToRevitXyz(GetList(curveObj, "start"));
                    var mid = ctx.ToRevitXyz(GetList(curveObj, "mid"));
                    var p1 = ctx.ToRevitXyz(GetList(curveObj, "end"));
                    return Arc.Create(p0, p1, mid);
                }
                case "nurbs":
                {
                    int degree = JsonCodec.GetInt(curveObj, "degree", 3);
                    var rawPts = GetList(curveObj, "control_points");
                    var pts = new List<XYZ>(rawPts.Count);
                    foreach (var p in rawPts)
                        pts.Add(ctx.ToRevitXyz(p as IList<object>));

                    var rawKnots = GetList(curveObj, "knots");
                    var knots = new List<double>(rawKnots.Count);
                    foreach (var k in rawKnots)
                        knots.Add(Convert.ToDouble(k));

                    var weights = new List<double>(pts.Count);
                    if (curveObj.TryGetValue("weights", out var wObj) && wObj is IList<object> wList && wList.Count == pts.Count)
                    {
                        foreach (var w in wList) weights.Add(Convert.ToDouble(w));
                    }
                    else
                    {
                        for (int i = 0; i < pts.Count; i++) weights.Add(1.0);
                    }

                    return NurbSpline.CreateCurve(degree, knots, pts, weights);
                }
                default:
                    throw new ArgumentException($"Unsupported IR curve type '{type}'. Expected: line, arc, nurbs.");
            }
        }

        public static CurveLoop ToRevitCurveLoop(IList<object> rawCurves, CoordContext ctx, double shortCurveTol)
        {
            if (rawCurves == null || rawCurves.Count == 0)
                throw new ArgumentException("Curve loop must contain at least one curve.");

            var curves = new List<Curve>(rawCurves.Count);
            foreach (var item in rawCurves)
            {
                if (!(item is Dictionary<string, object> dict))
                    throw new ArgumentException("Curve loop item must be a curve object.");
                curves.Add(ToRevitCurve(dict, ctx, shortCurveTol));
            }

            // Snap tiny endpoint gaps (< 1.5mm) on line segments to keep CurveLoop watertight
            double snapTol = 1.5 / 304.8;
            for (int i = 0; i < curves.Count; i++)
            {
                int next = (i + 1) % curves.Count;
                var endA = curves[i].GetEndPoint(1);
                var startB = curves[next].GetEndPoint(0);
                double gap = endA.DistanceTo(startB);
                if (gap > snapTol)
                {
                    double gapMm = Math.Round(UnitUtils.ConvertFromInternalUnits(gap, UnitTypeId.Millimeters), 2);
                    throw new BimpipeException(
                        "UNCLOSED_LOOP",
                        $"Curve loop has an open gap of {gapMm} mm between segment {i} end and segment {next} start.",
                        hint: "Close the head-to-tail loop so consecutive curve endpoints match within 1.5 mm.",
                        retryable: false,
                        field: "boundary",
                        context: new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["segment_a"] = i,
                            ["segment_b"] = next,
                            ["gap_mm"] = gapMm
                        });
                }
                if (gap > 1e-9 && gap <= snapTol && curves[next] is Line nextLine)
                {
                    var endB = nextLine.GetEndPoint(1);
                    if (endA.DistanceTo(endB) > shortCurveTol)
                        curves[next] = Line.CreateBound(endA, endB);
                }
            }

            var loop = new CurveLoop();
            foreach (var c in curves)
                loop.Append(c);

            return loop;
        }

        public static Dictionary<string, object> FromRevitCurve(Curve c, CoordContext ctx, Transform linkTransform = null)
        {
            if (c == null) return null;
            if (linkTransform != null && !linkTransform.IsIdentity)
                c = c.CreateTransformed(linkTransform);

            if (c is Line line)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "line",
                    ["start"] = ctx.FromRevitXyz(line.GetEndPoint(0)),
                    ["end"] = ctx.FromRevitXyz(line.GetEndPoint(1))
                };
            }

            if (c is Arc arc)
            {
                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "arc",
                    ["start"] = ctx.FromRevitXyz(arc.GetEndPoint(0)),
                    ["mid"] = ctx.FromRevitXyz(arc.Evaluate(0.5, true)),
                    ["end"] = ctx.FromRevitXyz(arc.GetEndPoint(1))
                };
            }

            if (c is NurbSpline nurbs)
            {
                var ctrlPts = new List<object>();
                foreach (var p in nurbs.CtrlPoints)
                    ctrlPts.Add(ctx.FromRevitXyz(p));

                var knots = new List<object>();
                foreach (double k in nurbs.Knots)
                    knots.Add(Math.Round(k, 6));

                var weights = new List<object>();
                foreach (double w in nurbs.Weights)
                    weights.Add(Math.Round(w, 6));

                return new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["type"] = "nurbs",
                    ["degree"] = nurbs.Degree,
                    ["control_points"] = ctrlPts,
                    ["knots"] = knots,
                    ["weights"] = weights
                };
            }

            // Fallback: chord line for uncommon curve types
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["type"] = "line",
                ["start"] = ctx.FromRevitXyz(c.GetEndPoint(0)),
                ["end"] = ctx.FromRevitXyz(c.GetEndPoint(1))
            };
        }

        public static IList<GeometryObject> BuildDirectShapeGeometry(
            Document doc,
            Dictionary<string, object> el,
            CoordContext ctx,
            string baseDir,
            List<Dictionary<string, object>> warnings,
            out bool usedMeshFallback,
            ElementId materialId = null)
        {
            usedMeshFallback = false;
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);

            if (el.TryGetValue("geometry_ref", out var refObj) && refObj is Dictionary<string, object> geomRef)
            {
                var rawPath = JsonCodec.GetString(geomRef, "path", string.Empty);
                var fmt = (JsonCodec.GetString(geomRef, "format", string.Empty) ?? string.Empty).Trim().ToLowerInvariant();
                var objectId = JsonCodec.GetString(geomRef, "object_id");
                var resolved = ResolvePath(rawPath, baseDir);

                if (!string.IsNullOrEmpty(resolved) && File.Exists(resolved) && fmt == "obj")
                {
                    try
                    {
                        var importedObj = BuildObjMesh(resolved, ctx, materialId, objectId);
                        if (importedObj != null && importedObj.Count > 0)
                            return importedObj;

                        warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "obj_importer",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"OBJ parser returned 0 geometry objects for '{resolved}'; attempting mesh fallback."
                        });
                    }
                    catch (Exception ex)
                    {
                        warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "obj_importer",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"OBJ import failed on '{resolved}': {ex.Message}; attempting mesh fallback."
                        });
                    }
                }
                else if (!string.IsNullOrEmpty(resolved) && File.Exists(resolved) && (fmt == "3dm" || fmt == "sat"))
                {
                    try
                    {
                        var importer = new ShapeImporter();
                        importer.InputFormat = fmt == "3dm"
                            ? ShapeImporterSourceFormat.Rhino
                            : ShapeImporterSourceFormat.SAT;

                        var imported = importer.Convert(doc, resolved);
                        if (imported != null && imported.Count > 0)
                            return new List<GeometryObject>(imported);

                        warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shape_importer",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"ShapeImporter returned 0 geometry objects for '{resolved}'; attempting mesh fallback."
                        });
                    }
                    catch (Exception ex)
                    {
                        warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "shape_importer",
                            ["severity"] = "warning",
                            ["sync_key"] = syncKey,
                            ["message"] = $"ShapeImporter failed on '{resolved}': {ex.Message}; attempting mesh fallback."
                        });
                    }
                }
                else
                {
                    warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "shape_importer",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"geometry_ref '{rawPath}' ({fmt}) missing or not natively supported; checking fallback_mesh."
                    });
                }

                if (geomRef.TryGetValue("fallback_mesh", out var fbObj) && fbObj is Dictionary<string, object> fbMesh)
                {
                    usedMeshFallback = true;
                    return BuildTessellatedMesh(fbMesh, ctx, materialId);
                }

                throw new InvalidOperationException($"DirectShape '{syncKey}' failed geometry_ref import ('{fmt}') and has no fallback_mesh.");
            }

            if (el.TryGetValue("mesh", out var meshObj) && meshObj is Dictionary<string, object> inlineMesh)
            {
                return BuildTessellatedMesh(inlineMesh, ctx, materialId);
            }

            throw new ArgumentException($"DirectShape '{syncKey}' requires either 'geometry_ref' or 'mesh'.");
        }

        public static IList<GeometryObject> BuildObjMesh(
            string objPath,
            CoordContext ctx,
            ElementId materialId = null,
            string objectId = null)
        {
            if (string.IsNullOrWhiteSpace(objPath) || !File.Exists(objPath))
                throw new FileNotFoundException($"OBJ geometry file not found: '{objPath}'.", objPath);

            var matId = materialId ?? ElementId.InvalidElementId;
            bool filterByObject = !string.IsNullOrWhiteSpace(objectId);
            string currentObject = null;
            bool currentMatches = !filterByObject;

            var verts = new List<XYZ>(256);
            var builder = new TessellatedShapeBuilder();
            builder.OpenConnectedFaceSet(false);

            int addedFaces = 0;
            var faceIndices = new List<int>(8);
            var splitChars = new[] { ' ', '\t' };

            using (var reader = new StreamReader(objPath))
            {
                string rawLine;
                while ((rawLine = reader.ReadLine()) != null)
                {
                    int commentIdx = rawLine.IndexOf('#');
                    string line = commentIdx >= 0 ? rawLine.Substring(0, commentIdx).Trim() : rawLine.Trim();
                    if (line.Length == 0) continue;

                    if (line.StartsWith("v ", StringComparison.Ordinal) || line.StartsWith("v\t", StringComparison.Ordinal))
                    {
                        var parts = line.Split(splitChars, StringSplitOptions.RemoveEmptyEntries);
                        if (parts.Length >= 4 &&
                            double.TryParse(parts[1], NumberStyles.Float, CultureInfo.InvariantCulture, out double vx) &&
                            double.TryParse(parts[2], NumberStyles.Float, CultureInfo.InvariantCulture, out double vy) &&
                            double.TryParse(parts[3], NumberStyles.Float, CultureInfo.InvariantCulture, out double vz))
                        {
                            verts.Add(ctx.ToRevitXyz(vx, vy, vz));
                        }
                        continue;
                    }

                    if (filterByObject &&
                        (line.StartsWith("o ", StringComparison.Ordinal) || line.StartsWith("o\t", StringComparison.Ordinal) ||
                         line.StartsWith("g ", StringComparison.Ordinal) || line.StartsWith("g\t", StringComparison.Ordinal)))
                    {
                        currentObject = line.Substring(1).Trim();
                        currentMatches = string.Equals(currentObject, objectId.Trim(), StringComparison.OrdinalIgnoreCase);
                        continue;
                    }

                    if (line.StartsWith("f ", StringComparison.Ordinal) || line.StartsWith("f\t", StringComparison.Ordinal))
                    {
                        if (!currentMatches) continue;

                        var parts = line.Split(splitChars, StringSplitOptions.RemoveEmptyEntries);
                        if (parts.Length < 4) continue;

                        faceIndices.Clear();
                        bool validFace = true;
                        for (int k = 1; k < parts.Length; k++)
                        {
                            string tok = parts[k];
                            int slash = tok.IndexOf('/');
                            string idxStr = slash >= 0 ? tok.Substring(0, slash) : tok;
                            if (!int.TryParse(idxStr, NumberStyles.Integer, CultureInfo.InvariantCulture, out int rawIdx) || rawIdx == 0)
                            {
                                validFace = false;
                                break;
                            }

                            int resolvedIdx = rawIdx > 0 ? (rawIdx - 1) : (verts.Count + rawIdx);
                            if (resolvedIdx < 0 || resolvedIdx >= verts.Count)
                            {
                                validFace = false;
                                break;
                            }
                            faceIndices.Add(resolvedIdx);
                        }

                        if (!validFace || faceIndices.Count < 3) continue;

                        // Fan triangulation for triangles, quads, and arbitrary convex/planar n-gons
                        int i0 = faceIndices[0];
                        var p0 = verts[i0];
                        for (int t = 1; t < faceIndices.Count - 1; t++)
                        {
                            int i1 = faceIndices[t];
                            int i2 = faceIndices[t + 1];
                            if (i0 == i1 || i1 == i2 || i2 == i0) continue;

                            var p1 = verts[i1];
                            var p2 = verts[i2];
                            if (p0.DistanceTo(p1) < 1e-6 || p1.DistanceTo(p2) < 1e-6 || p2.DistanceTo(p0) < 1e-6)
                                continue;
                            if ((p1 - p0).CrossProduct(p2 - p0).GetLength() < 1e-10)
                                continue;

                            builder.AddFace(new TessellatedFace(new List<XYZ> { p0, p1, p2 }, matId));
                            addedFaces++;
                        }
                    }
                }
            }

            if (addedFaces == 0)
                throw new InvalidOperationException($"OBJ file '{objPath}' produced 0 valid triangular faces.");

            builder.CloseConnectedFaceSet();
            builder.Target = TessellatedShapeBuilderTarget.AnyGeometry;
            builder.Fallback = TessellatedShapeBuilderFallback.Mesh;
            builder.Build();

            var result = builder.GetBuildResult();
            var geom = result.GetGeometricalObjects();
            if (geom == null || geom.Count == 0)
                throw new InvalidOperationException($"TessellatedShapeBuilder produced 0 geometry objects from OBJ '{objPath}'.");

            return geom;
        }

        public static IList<GeometryObject> BuildTessellatedMesh(
            Dictionary<string, object> meshDict,
            CoordContext ctx,
            ElementId materialId = null)
        {
            var rawVerts = GetList(meshDict, "vertices");
            var rawFaces = GetList(meshDict, "faces");
            var matId = materialId ?? ElementId.InvalidElementId;

            var verts = new List<XYZ>(rawVerts.Count);
            foreach (var v in rawVerts)
                verts.Add(ctx.ToRevitXyz(v as IList<object>));

            var builder = new TessellatedShapeBuilder();
            builder.OpenConnectedFaceSet(false);

            foreach (var fObj in rawFaces)
            {
                if (!(fObj is IList<object> idxList) || idxList.Count < 3) continue;
                var loopVerts = new List<XYZ>(idxList.Count);
                foreach (var idx in idxList)
                {
                    int i = Convert.ToInt32(idx);
                    if (i < 0 || i >= verts.Count)
                        throw new ArgumentOutOfRangeException(nameof(meshDict), $"Mesh face index {i} out of bounds (verts={verts.Count}).");
                    loopVerts.Add(verts[i]);
                }
                builder.AddFace(new TessellatedFace(loopVerts, matId));
            }

            builder.CloseConnectedFaceSet();
            builder.Target = TessellatedShapeBuilderTarget.AnyGeometry;
            builder.Fallback = TessellatedShapeBuilderFallback.Mesh;
            builder.Build();

            var result = builder.GetBuildResult();
            var geom = result.GetGeometricalObjects();
            if (geom == null || geom.Count == 0)
                throw new InvalidOperationException("TessellatedShapeBuilder produced 0 geometry objects.");

            return geom;
        }

        private static string ResolvePath(string path, string baseDir)
        {
            if (string.IsNullOrWhiteSpace(path)) return string.Empty;
            if (Path.IsPathRooted(path)) return path;
            if (!string.IsNullOrWhiteSpace(baseDir))
                return Path.GetFullPath(Path.Combine(baseDir, path));
            return Path.GetFullPath(path);
        }

        public static IList<object> GetList(Dictionary<string, object> dict, string key)
        {
            if (dict != null && dict.TryGetValue(key, out var val) && val is IList<object> list)
                return list;
            throw new ArgumentException($"Missing required array field '{key}'.");
        }
    }
}
