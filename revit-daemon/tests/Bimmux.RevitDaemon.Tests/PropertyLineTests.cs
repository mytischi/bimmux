using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class PropertyLineTests
    {
        private static List<object> P(params double[] v) => v.Cast<object>().ToList();

        private static Dictionary<string, object> Curve(List<object> start, List<object> end) =>
            new Dictionary<string, object> { ["type"] = "line", ["start"] = start, ["end"] = end };

        /// <summary>Strip triangles the way Revit returns them: every triangle with its own vertices.</summary>
        private static (List<double[]> Verts, List<int[]> Faces) Strip(double[][] ring, double h)
        {
            var verts = new List<double[]>();
            var faces = new List<int[]>();
            void Tri(params double[][] t)
            {
                faces.Add(new[] { verts.Count, verts.Count + 1, verts.Count + 2 });
                verts.AddRange(t);
            }
            for (int i = 0; i < ring.Length; i++)
            {
                double[] a = ring[i], b = ring[(i + 1) % ring.Length];
                double[] up(double[] p) => new[] { p[0], p[1], p[2] + h };
                Tri(a, b, up(b));
                Tri(a, up(b), up(a));
            }
            return (verts, faces);
        }

        [Fact]
        public void ParseRing_AcceptsPointsAndCurves_AndDropsTheRepeatedPoint()
        {
            var points = new Dictionary<string, object>
            {
                ["boundary"] = new List<object> { P(0, 0, 1), P(10, 0, 2), P(10, 10, 3), P(0, 0, 1) }
            };
            var curves = new Dictionary<string, object>
            {
                ["boundary"] = new List<object>
                {
                    Curve(P(0, 0, 1), P(10, 0, 2)), Curve(P(10, 0, 2), P(10, 10, 3)), Curve(P(10, 10, 3), P(0, 0, 1))
                }
            };
            foreach (var el in new[] { points, curves })
            {
                var ring = BimBuilder.ParsePropertyLineRing(el);
                Assert.Equal(3, ring.Count);
                Assert.Equal(new[] { 10.0, 10.0, 3.0 }, ring[2]);
            }
            Assert.Empty(BimBuilder.ParsePropertyLineRing(new Dictionary<string, object>()));
        }

        private static Dictionary<string, object> ArcCurve(List<object> start, List<object> mid, List<object> end) =>
            new Dictionary<string, object> { ["type"] = "arc", ["start"] = start, ["mid"] = mid, ["end"] = end };

        private static List<double[]> Ring(double mmPerUnit, params object[] curves) => BimBuilder.ParsePropertyLineRing(
            new Dictionary<string, object> { ["boundary"] = curves.ToList() }, mmPerUnit);

        /// <summary>The same cases as `arcs_are_followed_and_other_curves_are_refused` in bimmux-geom.</summary>
        [Fact]
        public void ParseRing_FollowsArcs()
        {
            var ring = Ring(1.0,
                Curve(P(0, 0, 0), P(10000, 0, 0)),
                ArcCurve(P(10000, 0, 0), P(15000, 5000, 400), P(10000, 10000, 800)),
                Curve(P(10000, 10000, 800), P(0, 10000, 0)),
                Curve(P(0, 10000, 0), P(0, 0, 0)));
            Assert.Equal(39, ring.Count);
            var top = ring.Single(p => Math.Abs(p[0] - 15000) < 1e-6);
            Assert.Equal(5000, top[1], 6);
            Assert.Equal(400, top[2], 6);

            // A circle of two arcs, in metres; the second one is clockwise when seen from its chord.
            var circle = Ring(1000.0,
                ArcCurve(P(0, 0, 0), P(5, 5, 0), P(10, 0, 0)), ArcCurve(P(10, 0, 0), P(5, -5, 0), P(0, 0, 0)));
            Assert.Equal(72, circle.Count);
            Assert.All(circle, p => Assert.Equal(5.0, Math.Sqrt((p[0] - 5) * (p[0] - 5) + p[1] * p[1]), 6));
        }

        [Fact]
        public void ParseRing_RefusesSplinesAndIncompleteArcs()
        {
            var spline = new Dictionary<string, object>
            {
                ["type"] = "nurbs", ["degree"] = 1.0, ["control_points"] = new List<object> { P(0, 0, 0), P(10, 0, 0) }
            };
            var noMid = new Dictionary<string, object> { ["type"] = "arc", ["start"] = P(0, 0, 0), ["end"] = P(10, 0, 0) };
            foreach (var bad in new[] { spline, noMid })
            {
                var ex = Assert.Throws<BimmuxException>(() => Ring(1.0, bad, Curve(P(10, 0, 0), P(0, 0, 0))));
                Assert.Equal("INVALID_GEOMETRY", ex.ErrorCode);
                Assert.Contains("boundary[0]", ex.Message);
            }
        }

        [Fact]
        public void Rebuild_ReturnsLowerEdgeAndHeight_CounterClockwise()
        {
            // Clockwise input with a point in the middle of an edge.
            var src = new[] { new[] { 0.0, 0, 5 }, new[] { 0.0, 100, 7 }, new[] { 50.0, 100, 9 }, new[] { 100.0, 100, 7 }, new[] { 100.0, 0, 5 } };
            var (v, f) = Strip(src, 1000);
            Assert.True(BimBuilder.TryRebuildPropertyLine(v, f, 0.5, out var ring, out double h));
            Assert.Equal(1000, h, 6);
            Assert.Equal(5, ring.Count);
            Assert.Equal(new[] { 0.0, 0, 5 }, ring[0]);
            Assert.Equal(new[] { 100.0, 0, 5 }, ring[1]);
            Assert.Equal(new[] { 50.0, 100, 9 }, ring[3]);
        }

        [Fact]
        public void Rebuild_RejectsShapesThatAreNotOneClosedStrip()
        {
            var ring = new[] { new[] { 0.0, 0, 0 }, new[] { 100.0, 0, 0 }, new[] { 100.0, 100, 0 }, new[] { 0.0, 100, 0 } };
            var (v, f) = Strip(ring, 1000);
            Assert.False(BimBuilder.TryRebuildPropertyLine(v, f.Take(6).ToList(), 0.5, out _, out _)); // open strip
            var lid = f.Concat(new[] { new[] { 0, 1, 7 } }).ToList();
            Assert.False(BimBuilder.TryRebuildPropertyLine(v, lid, 0.5, out _, out _)); // horizontal face
            var uneven = v.Select(p => p[2] > 0 && p[0] > 50 ? new[] { p[0], p[1], p[2] + 40 } : p).ToList();
            Assert.False(BimBuilder.TryRebuildPropertyLine(uneven, f, 0.5, out _, out _)); // height is not constant
        }

        [Fact]
        public void PropertyLine_HasSpatialClassByDefault_AndExplicitClassWins()
        {
            var el = new Dictionary<string, object> { ["kind"] = "property_line" };
            Assert.Equal("IfcExternalSpatialElement", BimBuilder.ExtractIfcExportSpec(el).ElementClass);
            el["ifc_class"] = "IfcGeographicElement";
            Assert.Equal("IfcGeographicElement", BimBuilder.ExtractIfcExportSpec(el).ElementClass);
        }

        private static string RestoreText(string ifc, Dictionary<string, string> tags, int expected, params string[] userSets)
        {
            string path = Path.Combine(Path.GetTempPath(), "bimmux_plot_" + Guid.NewGuid().ToString("N") + ".ifc");
            try
            {
                File.WriteAllText(path, ifc, new UTF8Encoding(false));
                Assert.Equal(expected, IfcExternalSpatialElements.Restore(path, tags, userSets));
                return File.ReadAllText(path, Encoding.UTF8);
            }
            finally { File.Delete(path); }
        }

        private const string Header = "ISO-10303-21;\r\nHEADER;\r\nFILE_SCHEMA(('IFC4'));\r\nENDSEC;\r\nDATA;\r\n";

        [Fact]
        public void Restore_ChangesOnlyTheTaggedProxy_AndCleansItsRelations()
        {
            string ifc = Header +
                "#1=IFCBUILDINGELEMENTPROXY('g1',#9,'Plot (A, ''B''), граница',$,$,#5,#6,'100',.NOTDEFINED.);\r\n" +
                "#2=IFCBUILDINGELEMENTPROXY('g2',#9,'Bench',$,$,#5,#6,'200',.NOTDEFINED.);\r\n" +
                "#3=IFCBUILDINGELEMENTPROXYTYPE('t1',#9,'Plot type',$,$,$,$,$,$,.NOTDEFINED.);\r\n" +
                "#4=IFCRELDEFINESBYTYPE('r1',#9,$,$,(#1),#3);\r\n" +
                "#7=IFCRELASSOCIATESMATERIAL('r2',#9,$,$,(#1,#2),#8);\r\n" +
                "#10=IFCRELCONTAINEDINSPATIALSTRUCTURE('r3',#9,$,$,(#1,#2),#11);\r\nENDSEC;\r\n";
            string result = RestoreText(ifc, new Dictionary<string, string> { ["100"] = "external" }, 1);
            Assert.Contains("#1=IFCEXTERNALSPATIALELEMENT('g1',#9,'Plot (A, ''B''), граница',$,$,#5,#6,$,.EXTERNAL.);\r\n", result);
            Assert.Contains("#2=IFCBUILDINGELEMENTPROXY('g2',#9,'Bench',$,$,#5,#6,'200',.NOTDEFINED.);\r\n", result);
            Assert.DoesNotContain("#3=", result);
            Assert.DoesNotContain("#4=", result);
            Assert.Contains("#7=IFCRELASSOCIATESMATERIAL('r2',#9,$,$,(#2),#8);\r\n", result);
            Assert.Contains("(#1,#2),#11);\r\nENDSEC;\r\n", result);
        }

        [Fact]
        public void Restore_KeepsATypeThatOtherElementsUse_AndUnknownPredefinedTypeBecomesNotDefined()
        {
            string ifc = Header +
                "#1=IFCBUILDINGELEMENTPROXY('g1',#9,$,$,$,#5,#6,'100',$);\r\n" +
                "#2=IFCBUILDINGELEMENTPROXY('g2',#9,$,$,$,#5,#6,'200',$);\r\n" +
                "#3=IFCBUILDINGELEMENTPROXYTYPE('t1',#9,$,$,$,$,$,$,$,.NOTDEFINED.);\r\n" +
                "#4=IFCRELDEFINESBYTYPE('r1',#9,$,$,(#1,#2),#3);\r\n";
            string result = RestoreText(ifc, new Dictionary<string, string> { ["100"] = "plot" }, 1);
            Assert.Contains("#6,$,.NOTDEFINED.);", result);
            Assert.Contains("#3=IFCBUILDINGELEMENTPROXYTYPE", result);
            Assert.Contains("#4=IFCRELDEFINESBYTYPE('r1',#9,$,$,(#2),#3);", result);
        }

        [Fact]
        public void Mapping_AddsBoundarySetsUnderATemporaryName_AndKeepsTheUserSets()
        {
            string mapping =
                "PropertySet:\tCommon\tI\tIfcBuildingElementProxy\r\n\tName\tText\tP_Name\r\n\r\n" +
                "PropertySet:\tCommon\tI\tIfcWall, IfcExternalSpatialElement\r\n#\tcomment\r\n\tName\tText\tP_Name\r\n\tCode\tText\tP_Code\r\n" +
                "PropertySet:\tCommon\tI\tIfcProduct\r\n\tName\tText\tP_Other\r\n\tStage\tText\tP_Stage\r\n" +
                "PropertySet:\tTypes\tT\tIfcExternalSpatialElement\r\n\tMark\tText\tP_Mark\r\n" +
                "PropertySet:\tPermit\tI\tIfcSite\r\n\tDate\tText\tP_Date";
            string mapped = IfcExternalSpatialElements.MapBoundarySets(mapping);
            Assert.Equal(mapping +
                "\r\nPropertySet:\tbimmux_boundary_Common\tI\tIfcBuildingElementProxy\r\n" +
                "\tName\tText\tP_Name\r\n\tCode\tText\tP_Code\r\n\tStage\tText\tP_Stage\r\n", mapped);
            const string plain = "PropertySet:\tCommon\tI\tIfcWall\n\tName\tText\tP_Name\n";
            Assert.Same(plain, IfcExternalSpatialElements.MapBoundarySets(plain));
        }

        /// <summary>A boundary (#1) and a bench (#2) as Revit writes them with the extended mapping.</summary>
        private const string BoundaryAndBench =
            "#1=IFCBUILDINGELEMENTPROXY('g1',#9,'Plot',$,$,#5,#6,'100',.NOTDEFINED.);\r\n" +
            "#2=IFCBUILDINGELEMENTPROXY('g2',#9,'Bench',$,$,#5,#6,'200',.NOTDEFINED.);\r\n" +
            "#20=IFCPROPERTYSINGLEVALUE('Name',$,IFCTEXT('same'),$);\r\n" +
            "#21=IFCPROPERTYSINGLEVALUE('Code',$,IFCTEXT('plot'),$);\r\n" +
            "#22=IFCPROPERTYSINGLEVALUE('Code',$,IFCTEXT('bench'),$);\r\n" +
            "#23=IFCPROPERTYSINGLEVALUE('Mark',$,IFCTEXT('M1'),$);\r\n" +
            // The set of the user mapping for proxies.
            "#30=IFCPROPERTYSET('p1',#9,'\\X2\\041E0431\\X0\\',$,(#20,#23));\r\n" +
            "#31=IFCRELDEFINESBYPROPERTIES('q1',#9,$,$,(#1),#30);\r\n" +
            "#32=IFCPROPERTYSET('p2',#9,'\\X2\\041E0431\\X0\\',$,(#20));\r\n" +
            "#33=IFCRELDEFINESBYPROPERTIES('q2',#9,$,$,(#2),#32);\r\n" +
            // The set for the boundary under its temporary name.
            "#34=IFCPROPERTYSET('p3',#9,'bimmux_boundary_\\X2\\041E0431\\X0\\',$,(#20,#21));\r\n" +
            "#35=IFCRELDEFINESBYPROPERTIES('q3',#9,$,$,(#1),#34);\r\n" +
            "#36=IFCPROPERTYSET('p4',#9,'bimmux_boundary_\\X2\\041E0431\\X0\\',$,(#20,#22));\r\n" +
            "#37=IFCRELDEFINESBYPROPERTIES('q4',#9,$,$,(#2),#36);\r\n" +
            // Revit's own set.
            "#38=IFCPROPERTYSET('p5',#9,'Pset_Common',$,(#20));\r\n" +
            "#39=IFCRELDEFINESBYPROPERTIES('q5',#9,$,$,(#1,#2),#38);\r\nENDSEC;\r\n";

        [Fact]
        public void Restore_GivesTheBoundaryItsSets_AndLeavesTheOtherProxyAsMapped()
        {
            string result = RestoreText(Header + BoundaryAndBench, new Dictionary<string, string> { ["100"] = null }, 1, "Об");
            Assert.DoesNotContain("bimmux_boundary_", result);
            // Boundary: its own set with the real name, not the proxy set.
            Assert.Contains("#34=IFCPROPERTYSET('p3',#9,'\\X2\\041E0431\\X0\\',$,(#20,#21));\r\n", result);
            Assert.Contains("#35=IFCRELDEFINESBYPROPERTIES('q3',#9,$,$,(#1),#34);\r\n", result);
            foreach (string gone in new[] { "#23=", "#30=", "#31=" })
                Assert.DoesNotContain(gone, result);
            // Bench: exactly the lines of the user mapping, nothing of the boundary set.
            foreach (string gone in new[] { "#22=", "#36=", "#37=" })
                Assert.DoesNotContain(gone, result);
            Assert.Contains("#2=IFCBUILDINGELEMENTPROXY('g2'", result);
            Assert.Contains("#32=IFCPROPERTYSET('p2',#9,'\\X2\\041E0431\\X0\\',$,(#20));\r\n", result);
            Assert.Contains("#33=IFCRELDEFINESBYPROPERTIES('q2',#9,$,$,(#2),#32);\r\n", result);
            Assert.Contains("#20=", result);
            Assert.Contains("#39=IFCRELDEFINESBYPROPERTIES('q5',#9,$,$,(#1,#2),#38);\r\n", result);
        }

        [Fact]
        public void Restore_RemovesTemporarySets_WhenTheBoundaryIsNotInTheFile()
        {
            string result = RestoreText(Header + BoundaryAndBench, new Dictionary<string, string> { ["7"] = null }, 0, "Об");
            foreach (string gone in new[] { "bimmux_boundary_", "#21=", "#22=", "#34=", "#35=", "#36=", "#37=" })
                Assert.DoesNotContain(gone, result);
            foreach (string kept in new[] { "#1=IFCBUILDINGELEMENTPROXY", "#23=", "#30=", "#31=", "#32=", "#33=", "#39=" })
                Assert.Contains(kept, result);
        }

        [Fact]
        public void Restore_LeavesIfc2x3AndFilesWithoutTheElementUntouched()
        {
            string old = Header.Replace("IFC4", "IFC2X3") + "#1=IFCBUILDINGELEMENTPROXY('g1',#9,$,$,$,#5,#6,'100',$);\n";
            Assert.Equal(old, RestoreText(old, new Dictionary<string, string> { ["100"] = null }, 0));
            string other = Header + "#1=IFCBUILDINGELEMENTPROXY('g1',#9,$,$,$,#5,#6,'100',$);\n";
            Assert.Equal(other, RestoreText(other, new Dictionary<string, string> { ["7"] = null }, 0));
        }
    }
}
