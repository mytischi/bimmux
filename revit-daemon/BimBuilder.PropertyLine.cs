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

        /// <summary>True for a site boundary built by bimmux (a native Revit property line has no 3D geometry).</summary>
        internal static bool IsPropertyLine(Element elem) =>
            elem is DirectShape ds && string.Equals(ds.ApplicationId, PropertyLineApplicationId, StringComparison.Ordinal);

        private static BimApplyItemResult UpsertPropertyLine(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var ring = ParsePropertyLineRing(el);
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
                    b.Doc.Delete(existing.Element.Id);
                    action = "recreated";
                }
                ds = DirectShape.CreateElement(b.Doc, new ElementId(BuiltInCategory.OST_Site));
                ds.ApplicationId = PropertyLineApplicationId;
                ds.ApplicationDataId = syncKey;
            }
            ds.SetShape(geom);
            ds.Name = JsonCodec.GetString(el, "name") ?? syncKey;
            return new BimApplyItemResult { Element = ds, Action = action };
        }

        /// <summary>Boundary corners in document units: points or curves of a closed loop, without the repeated last point.</summary>
        internal static List<double[]> ParsePropertyLineRing(Dictionary<string, object> el)
        {
            var ring = new List<double[]>();
            if (el == null || !el.TryGetValue("boundary", out var raw) || !(raw is IList<object> items))
                return ring;
            foreach (var item in items)
            {
                var pt = item as IList<object>;
                if (item is Dictionary<string, object> curve && curve.TryGetValue("start", out var start))
                    pt = start as IList<object>;
                if (pt == null || pt.Count < 3)
                    continue;
                var p = pt.Take(3).Select(Convert.ToDouble).ToArray();
                if (ring.Count == 0 || !SameXy(ring[ring.Count - 1], p, 1e-6))
                    ring.Add(p);
            }
            while (ring.Count > 1 && SameXy(ring[0], ring[ring.Count - 1], 1e-6))
                ring.RemoveAt(ring.Count - 1);
            return ring;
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
