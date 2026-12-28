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

        private static string RestoreText(string ifc, Dictionary<string, string> tags, int expected)
        {
            string path = Path.Combine(Path.GetTempPath(), "bimmux_plot_" + Guid.NewGuid().ToString("N") + ".ifc");
            try
            {
                File.WriteAllText(path, ifc, new UTF8Encoding(false));
                Assert.Equal(expected, IfcExternalSpatialElements.Restore(path, tags));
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
        public void Mapping_GivesProxiesThePropertiesOfTheBoundary()
        {
            string mapping =
                "PropertySet:\tCommon\tI\tIfcBuildingElementProxy\r\n\tName\tText\tP_Name\r\n\r\n" +
                "PropertySet:\tCommon\tI\tIfcExternalSpatialElement\r\n\tName\tText\tP_Name\r\n\tCode\tText\tP_Code\r\n" +
                "PropertySet:\tPermit\tI\tIfcSite\r\n\tDate\tText\tP_Date\r\n" +
                "PropertySet:\tPermit\tI\tIfcExternalSpatialElement\r\n\tNumber\tText\tP_Number\r\n";
            string mapped = IfcExternalSpatialElements.MapPropertySetsToProxies(mapping);
            Assert.StartsWith("PropertySet:\tCommon\tI\tIfcBuildingElementProxy\r\n\tCode\tText\tP_Code\r\n\tName\tText\tP_Name\r\n", mapped);
            Assert.Contains("PropertySet:\tCommon\tI\tIfcExternalSpatialElement\r\n", mapped);
            Assert.Contains("PropertySet:\tPermit\tI\tIfcSite\r\n", mapped);
            Assert.Contains("PropertySet:\tPermit\tI\tIfcExternalSpatialElement,IfcBuildingElementProxy\r\n\tNumber", mapped);
            Assert.Same(mapped, IfcExternalSpatialElements.MapPropertySetsToProxies(mapped));
            const string plain = "PropertySet:\tCommon\tI\tIfcWall\n\tName\tText\tP_Name\n";
            Assert.Same(plain, IfcExternalSpatialElements.MapPropertySetsToProxies(plain));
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
