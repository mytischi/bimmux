using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal static partial class BimBuilder
    {
        private const string PropertyLineApplicationId = "archplusplus.bimmux.property_line";
        internal const string PropertyLineIfcClass = IfcExternalSpatialElements.ClassName;
        internal const double PropertyLineDefaultHeightMm = 1000.0;
        private const string PropertyLineLevelPrefix = "level:";

        /// <summary>True for a site boundary built by bimmux (a native Revit property line has no 3D geometry).</summary>
        internal static bool IsPropertyLine(Element elem) =>
            elem is DirectShape ds && string.Equals(ds.ApplicationId, PropertyLineApplicationId, StringComparison.Ordinal);

        private static BimApplyItemResult UpsertPropertyLine(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var ring = ParsePropertyLineRing(el, b.Ctx.ToFeetFactor * 304.8);
            if (ring.Count < 3)
                throw new ArgumentException($"property_line '{syncKey}' requires a 'boundary' with at least 3 points [x, y, z].");

            double heightFt = GetDouble(el, "height", 0.0) * b.Ctx.ToFeetFactor;
            if (heightFt <= 0.0)
                heightFt = PropertyLineDefaultHeightMm / 304.8;

            var matId = ResolveMaterialId(b, JsonCodec.GetString(el, "material"), syncKey) ;
            var bottom = ring.Select(p => b.Ctx.ToRevitXyz(p[0], p[1], p[2])).ToList();
            var up = new XYZ(0, 0, heightFt);

            // A mesh, not a solid: the strip has no volume.
            var builder = new TessellatedShapeBuilder();
            builder.OpenConnectedFaceSet(false);
            for (int i = 0; i < bottom.Count; i++)
            {
                XYZ p = bottom[i], q = bottom[(i + 1) % bottom.Count];
                builder.AddFace(new TessellatedFace(new List<XYZ> { p, q, q + up }, matId));
                builder.AddFace(new TessellatedFace(new List<XYZ> { p, q + up, p + up }, matId));
            }
            builder.CloseConnectedFaceSet();
            builder.Target = TessellatedShapeBuilderTarget.Mesh;
            builder.Fallback = TessellatedShapeBuilderFallback.Salvage;
            builder.Build();
            var geom = builder.GetBuildResult().GetGeometricalObjects();

            string action = "updated_in_place";
            var ds = IsPropertyLine(existing?.Element) ? (DirectShape)existing.Element : null;
            if (ds == null)
            {
                action = "created";
                if (existing?.Element != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                    action = "recreated";
                }
                ds = DirectShape.CreateElement(b.Doc, new ElementId(BuiltInCategory.OST_Site));
                ds.ApplicationId = PropertyLineApplicationId;
            }
            // A DirectShape has no level of its own: remember it for `pull`.
            string levelName = JsonCodec.GetString(el, "level");
            Level level = null;
            if (!string.IsNullOrEmpty(levelName) && !b.LevelsBySyncKey.TryGetValue(levelName, out level))
                b.LevelsByName.TryGetValue(levelName, out level);
            ds.ApplicationDataId = level != null ? PropertyLineLevelPrefix + level.UniqueId : syncKey;
            ds.SetShape(geom);
            ds.Name = JsonCodec.GetString(el, "name") ?? syncKey;
            return new BimApplyItemResult { Element = ds, Action = action };
        }

        /// <summary>The level given to the boundary, or the level nearest to its lower edge.</summary>
        internal static Level PropertyLineLevel(DirectShape ds, double bottomFt)
        {
            string id = ds.ApplicationDataId ?? string.Empty;
            if (id.StartsWith(PropertyLineLevelPrefix, StringComparison.Ordinal) &&
                ds.Document.GetElement(id.Substring(PropertyLineLevelPrefix.Length)) is Level own)
                return own;
            return new FilteredElementCollector(ds.Document).OfClass(typeof(Level)).Cast<Level>()
                .OrderBy(l => Math.Abs(l.ProjectElevation - bottomFt)).FirstOrDefault();
        }

        /// <summary>
        /// Boundary corners in document units, without the repeated last point: points, or a closed loop of lines and
        /// arcs. Throws for any other curve, so a boundary is never built with a missing part.
        /// </summary>
        internal static List<double[]> ParsePropertyLineRing(Dictionary<string, object> el, double mmPerUnit = 1.0)
        {
            double samePoint = 1.0 / mmPerUnit;
            var ring = new List<double[]>();
            if (el == null || !el.TryGetValue("boundary", out var raw) || !(raw is IList<object> items))
                return ring;
            double[] Point(object value) => value is IList<object> v && v.Count >= 3
                ? v.Take(3).Select(Convert.ToDouble).ToArray()
                : null;
            for (int i = 0; i < items.Count; i++)
            {
                var points = new List<double[]>();
                if (items[i] is Dictionary<string, object> curve)
                {
                    double[] At(string key) => curve.TryGetValue(key, out var value) ? Point(value) : null;
                    string type = (JsonCodec.GetString(curve, "type") ?? string.Empty).ToLowerInvariant();
                    double[] start = At("start"), mid = At("mid"), end = At("end");
                    if (type == "line" && start != null)
                        points.Add(start);
                    else if (type == "arc" && start != null && mid != null && end != null)
                        points.AddRange(PropertyLineArc(start, mid, end, mmPerUnit));
                    else
                        throw new BimmuxException(
                            "INVALID_GEOMETRY",
                            $"property_line accepts only lines and arcs, see boundary[{i}] (type '{type}').",
                            hint: "Use {type:'line', start, end} or {type:'arc', start, mid, end}; replace a spline by points [x, y, z].",
                            syncKey: JsonCodec.GetString(el, "sync_key"),
                            field: "boundary");
                }
                else if (Point(items[i]) is double[] point)
                {
                    points.Add(point);
                }
                foreach (var p in points)
                {
                    if (ring.Count == 0 || !SameXy(ring[ring.Count - 1], p, samePoint))
                        ring.Add(p);
                }
            }
            while (ring.Count > 1 && SameXy(ring[0], ring[ring.Count - 1], samePoint))
                ring.RemoveAt(ring.Count - 1);
            return ring;
        }

        /// <summary>
        /// Points of an arc without its end, within 5 mm of the arc. `bimmux verify` builds the expected strip with the
        /// same rule (`arc_points` in crates/bimmux-geom/src/property_line.rs): keep both in step.
        /// </summary>
        private static IEnumerable<double[]> PropertyLineArc(double[] a, double[] mid, double[] b, double mmPerUnit)
        {
            const double tolMm = 5.0;
            yield return a;

            double bx = (mid[0] - a[0]) * mmPerUnit, by = (mid[1] - a[1]) * mmPerUnit;
            double cx = (b[0] - a[0]) * mmPerUnit, cy = (b[1] - a[1]) * mmPerUnit;
            double denom = 2.0 * (bx * cy - by * cx);
            if (Math.Abs(denom) < 1e-6)
                yield break; // the three points lie on one line
            double b2 = bx * bx + by * by, c2 = cx * cx + cy * cy;
            double ux = (cy * b2 - by * c2) / denom, uy = (bx * c2 - cx * b2) / denom;
            double radius = Math.Sqrt(ux * ux + uy * uy);
            if (!(radius >= 1e-3 && radius <= 1e8))
                yield break;

            const double tau = 2.0 * Math.PI;
            double Turn(double angle) => angle - tau * Math.Floor(angle / tau);
            double startAngle = Math.Atan2(-uy, -ux);
            double toMid = Turn(Math.Atan2(by - uy, bx - ux) - startAngle);
            double toEnd = Turn(Math.Atan2(cy - uy, cx - ux) - startAngle);
            double sweep = toMid < toEnd ? toEnd : toEnd - tau;
            if (Math.Abs(sweep) < 1e-6)
                yield break;

            double step = 2.0 * Math.Acos(1.0 - Math.Min(tolMm / radius, 1.0));
            int n = (int)Math.Max(8.0, Math.Min(720.0, Math.Ceiling(Math.Abs(sweep) / step)));
            for (int i = 1; i < n; i++)
            {
                double t = (double)i / n, angle = startAngle + sweep * t;
                yield return new[]
                {
                    a[0] + (ux + radius * Math.Cos(angle)) / mmPerUnit,
                    a[1] + (uy + radius * Math.Sin(angle)) / mmPerUnit,
                    a[2] + (b[2] - a[2]) * t
                };
            }
        }

        private static bool SameXy(double[] a, double[] b, double tol) =>
            Math.Abs(a[0] - b[0]) <= tol && Math.Abs(a[1] - b[1]) <= tol;

        /// <summary>
        /// Rebuilds the boundary ring (lower edge, counter-clockwise) and the height from the triangles of a vertical
        /// strip. Returns false when the triangles are not one closed strip of constant height.
        /// </summary>
        internal static bool TryRebuildPropertyLine(
            IList<double[]> vertices,
            IList<int[]> triangles,
            double tol,
            out List<double[]> ring,
            out double height)
        {
            ring = null;
            height = 0.0;
            if (vertices == null || triangles == null)
                return false;

            // Every vertical edge of the strip is one column: x, y, lowest z, highest z.
            var columns = new List<double[]>();
            var columnOf = new int[vertices.Count];
            for (int i = 0; i < vertices.Count; i++)
            {
                var v = vertices[i];
                int c = columns.FindIndex(k => SameXy(k, v, tol));
                if (c < 0)
                {
                    c = columns.Count;
                    columns.Add(new[] { v[0], v[1], v[2], v[2] });
                }
                columns[c][2] = Math.Min(columns[c][2], v[2]);
                columns[c][3] = Math.Max(columns[c][3], v[2]);
                columnOf[i] = c;
            }
            if (columns.Count < 3)
                return false;

            var next = columns.Select(_ => new HashSet<int>()).ToList();
            foreach (var t in triangles)
            {
                var cs = t.Select(i => columnOf[i]).Distinct().ToList();
                if (cs.Count != 2)
                    return false;
                next[cs[0]].Add(cs[1]);
                next[cs[1]].Add(cs[0]);
            }
            if (next.Any(n => n.Count != 2))
                return false;

            double h = columns[0][3] - columns[0][2];
            if (h <= tol || columns.Any(c => Math.Abs(c[3] - c[2] - h) > 2 * tol))
                return false;

            var order = new List<int> { 0 };
            int prev = 0, cur = next[0].Min();
            while (cur != 0)
            {
                order.Add(cur);
                int step = next[cur].First(n => n != prev);
                prev = cur;
                cur = step;
            }
            if (order.Count != columns.Count)
                return false;

            double area = 0.0;
            for (int i = 0; i < order.Count; i++)
            {
                double[] p = columns[order[i]], q = columns[order[(i + 1) % order.Count]];
                area += p[0] * q[1] - q[0] * p[1];
            }
            if (area < 0.0)
                order.Reverse(1, order.Count - 1);

            ring = order.Select(i => new[] { columns[i][0], columns[i][1], columns[i][2] }).ToList();
            height = h;
            return true;
        }
    }
}
