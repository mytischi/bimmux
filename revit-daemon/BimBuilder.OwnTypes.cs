using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Own types for elements whose type is missing in the document. The IR knows the section of a column and the
    /// waist of a stair, so an exact type is built instead of borrowing a foreign one with another shape.
    /// </summary>
    internal static partial class BimBuilder
    {
        /// <summary>Type Comments value of the types built here: only these may be changed by a later element.</summary>
        internal const string OwnTypeMark = "bimmux";

        private const double OwnTypeTolFt = 0.05 / 304.8;

        private static readonly char[] ForbiddenTypeNameChars = "\\:{}[]|;<>?`~".ToCharArray();

        internal static string OwnTypeName(string requested, string fallback)
        {
            var clean = new string((requested ?? string.Empty)
                .Select(c => char.IsControl(c) || Array.IndexOf(ForbiddenTypeNameChars, c) >= 0 ? '_' : c)
                .ToArray()).Trim();
            return clean.Length == 0 ? fallback : clean;
        }

        internal static string FormatSizeMm(double mm) =>
            Math.Round(mm, 1).ToString("0.#", CultureInfo.InvariantCulture);

        /// <summary>
        /// First name that is free, or is taken by a type that <paramref name="fits"/>. The size is added to the name
        /// only when the plain name belongs to a type of another size.
        /// </summary>
        internal static string PickOwnTypeName(string name, string size, Func<string, bool> exists, Func<string, bool> fits)
        {
            if (!exists(name) || fits(name))
                return name;
            string sized = $"{name} ({size})";
            for (int i = 2; exists(sized) && !fits(sized); i++)
                sized = $"{name} ({size}) {i}";
            return sized;
        }

        private static void AddOwnTypeWarning(BimBuildContext b, string syncKey, string message)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "own_types",
                ["severity"] = "warning",
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        // ---------------------------------------------------------------- stairs

        private static bool IsOwnType(Element type) =>
            type?.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.AsString() == OwnTypeMark;

        /// <summary>
        /// Monolithic stairs type with the waist of the IR stair, duplicated from the cast-in-place type of the
        /// document. Returns null when the document has no such type.
        /// </summary>
        private static StairsType EnsureOwnStairsType(
            BimBuildContext b,
            string typeName,
            double waistFt,
            double riserFt,
            double treadFt,
            double widthFt)
        {
            StairsRunType RunOf(StairsType t) => b.Doc.GetElement(t.RunType) as StairsRunType;

            string size = FormatSizeMm(waistFt * 304.8);
            string baseName = OwnTypeName(typeName, "bimmux Stair " + size);
            StairsType Find(string n) =>
                b.StairsTypes.FirstOrDefault(t => string.Equals(t.Name, n, StringComparison.OrdinalIgnoreCase));
            bool Fits(string n)
            {
                var t = Find(n);
                return IsOwnType(t) && RunOf(t) is StairsRunType r && Math.Abs(r.StructuralDepth - waistFt) < OwnTypeTolFt;
            }

            string name = PickOwnTypeName(baseName, size, n => Find(n) != null, Fits);
            var type = Find(name);
            if (type == null)
            {
                var seed = b.StairsTypes.FirstOrDefault(t =>
                    t.ConstructionMethod == StairsConstructionMethod.CastInPlace && RunOf(t)?.IsMonolithic == true);
                if (seed == null)
                    return null;

                type = (StairsType)seed.Duplicate(name);
                var runNames = new HashSet<string>(
                    new FilteredElementCollector(b.Doc).OfClass(typeof(StairsRunType)).Select(e => e.Name),
                    StringComparer.OrdinalIgnoreCase);
                var run = (StairsRunType)RunOf(seed).Duplicate(PickOwnTypeName(name, size, runNames.Contains, _ => false));
                run.HasTreads = false;
                run.HasRisers = false;
                run.StructuralDepth = waistFt;
                type.RunType = run.Id;

                if (b.Doc.GetElement(seed.LandingType) is StairsLandingType seedLanding && seedLanding.IsMonolithic)
                {
                    var landingNames = new HashSet<string>(
                        new FilteredElementCollector(b.Doc).OfClass(typeof(StairsLandingType)).Select(e => e.Name),
                        StringComparer.OrdinalIgnoreCase);
                    var landing = (StairsLandingType)seedLanding.Duplicate(
                        PickOwnTypeName(name, size, landingNames.Contains, _ => false));
                    landing.Thickness = waistFt;
                    type.LandingType = landing.Id;
                }

                type.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.Set(OwnTypeMark);
                b.StairsTypes.Add(type);
            }

            // The rules of the type must allow the stair: otherwise Revit changes the number or the size of its steps.
            const double slackFt = 0.5 / 304.8;
            if (type.MaxRiserHeight < riserFt + slackFt) type.MaxRiserHeight = riserFt + slackFt;
            if (type.MinTreadDepth > treadFt - slackFt) type.MinTreadDepth = Math.Max(slackFt, treadFt - slackFt);
            if (type.MinRunWidth > widthFt - slackFt) type.MinRunWidth = Math.Max(slackFt, widthFt - slackFt);
            return type;
        }

        // ---------------------------------------------------------------- columns

        internal const string OwnStructuralColumnFamily = "bimmux Structural Column";
        internal const string OwnColumnFamily = "bimmux Column";

        private static readonly Dictionary<string, string[]> OwnColumnTemplates =
            new Dictionary<string, string[]>(StringComparer.Ordinal)
            {
                [OwnStructuralColumnFamily] = CategoryTemplateBaseNames["OST_StructuralColumns"],
                [OwnColumnFamily] = CategoryTemplateBaseNames["OST_Columns"]
            };

        /// <summary>
        /// Type of the generated rectangular column family with the section of the IR column. Returns null when the
        /// family cannot be built, e.g. Revit is installed without family templates.
        /// </summary>
        private static FamilySymbol EnsureOwnColumnSymbol(
            BimBuildContext b,
            string typeName,
            bool structural,
            double widthMm,
            double depthMm,
            string syncKey)
        {
            string famName = structural ? OwnStructuralColumnFamily : OwnColumnFamily;
            List<FamilySymbol> Symbols() => b.FamilySymbols
                .Where(s => s != null && s.IsValidObject && string.Equals(s.FamilyName, famName, StringComparison.OrdinalIgnoreCase))
                .ToList();

            var symbols = Symbols();
            if (symbols.Count == 0)
            {
                if (b.FailedOwnFamilies.Contains(famName))
                    return null;
                try
                {
                    LoadOwnColumnFamily(b, famName, structural);
                    symbols = Symbols();
                }
                catch (Exception ex)
                {
                    AddOwnTypeWarning(b, syncKey, $"Family '{famName}' could not be built: {ex.Message}");
                }
                if (symbols.Count == 0)
                {
                    b.FailedOwnFamilies.Add(famName);
                    return null;
                }
            }

            double widthFt = widthMm / 304.8;
            double depthFt = depthMm / 304.8;
            FamilySymbol Find(string n) =>
                symbols.FirstOrDefault(s => string.Equals(s.Name, n, StringComparison.OrdinalIgnoreCase));
            bool Fits(string n)
            {
                var s = Find(n);
                return s != null
                    && Math.Abs((s.LookupParameter("b")?.AsDouble() ?? 0.0) - widthFt) < OwnTypeTolFt
                    && Math.Abs((s.LookupParameter("h")?.AsDouble() ?? 0.0) - depthFt) < OwnTypeTolFt;
            }

            string size = FormatSizeMm(widthMm) + "x" + FormatSizeMm(depthMm);
            string name = PickOwnTypeName(OwnTypeName(typeName, size), size, n => Find(n) != null, Fits);
            var symbol = Find(name);
            if (symbol == null)
            {
                symbol = (FamilySymbol)symbols[0].Duplicate(name);
                symbol.LookupParameter("b").Set(widthFt);
                symbol.LookupParameter("h").Set(depthFt);
                b.FamilySymbols.Add(symbol);
            }
            return symbol;
        }

        private static void LoadOwnColumnFamily(BimBuildContext b, string famName, bool structural)
        {
            string category = structural ? "OST_StructuralColumns" : "OST_Columns";
            string rftPath = ResolveFamilyTemplatePathForDef(b, new Dictionary<string, object>(), category, string.Empty);
            // The resolver falls back to Generic Model, which has no column levels.
            if (string.IsNullOrEmpty(rftPath) ||
                !OwnColumnTemplates[famName].Contains(Path.GetFileName(rftPath), StringComparer.OrdinalIgnoreCase))
                throw new InvalidOperationException($"No metric family template for {category} was found.");

            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_rfa_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);
            string rfaPath = Path.Combine(tempDir, famName + ".rfa");
            try
            {
                bool Build()
                {
                    var famDoc = OpenFreshFamilyDocument(b.Doc.Application, rftPath, out string tempRftCopy);
                    bool saved = false;
                    try
                    {
                        using (var tx = new Transaction(famDoc, "bimmux: build column family"))
                        {
                            var prep = new BimmuxFailuresPreprocessor(autoResolveErrors: false);
                            var opts = tx.GetFailureHandlingOptions();
                            opts.SetFailuresPreprocessor(prep);
                            opts.SetClearAfterRollback(true);
                            tx.SetFailureHandlingOptions(opts);
                            tx.Start();
                            BuildRectangularColumn(famDoc);
                            if (tx.Commit() != TransactionStatus.Committed)
                                throw new InvalidOperationException("Revit did not accept the column body.");
                        }
                        famDoc.SaveAs(rfaPath, new SaveAsOptions { OverwriteExistingFile = true });
                        saved = true;
                    }
                    finally
                    {
                        CloseFamilyDocumentSafe(famDoc, saved, tempRftCopy);
                    }
                    return true;
                }

                if (b.TxContext != null)
                    b.TxContext.RunOutsideTransaction(Build);
                else
                    Build();

                b.Doc.LoadFamily(rfaPath, new BimmuxFamilyLoadOptions(false), out Family family);
                b.RegisterFamilySymbols(family ?? FindLoadedFamilyByName(b.Doc, famName));
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }
        }

        /// <summary>
        /// Fills the column template with a box locked to its reference planes and levels. The width along X becomes
        /// parameter "b" and the depth along Y becomes "h" in every Revit language.
        /// </summary>
        private static void BuildRectangularColumn(Document famDoc)
        {
            var fm = famDoc.FamilyManager;
            var planes = new FilteredElementCollector(famDoc).OfClass(typeof(ReferencePlane)).Cast<ReferencePlane>().ToList();
            ReferencePlane Outermost(XYZ dir) => planes
                .Where(p => Math.Abs(p.Normal.DotProduct(dir)) > 0.99)
                .OrderByDescending(p => p.GetPlane().Origin.DotProduct(dir))
                .First();

            var sides = new[] { XYZ.BasisX.Negate(), XYZ.BasisX, XYZ.BasisY.Negate(), XYZ.BasisY };
            var sidePlanes = sides.Select(Outermost).ToArray();
            double x0 = sidePlanes[0].GetPlane().Origin.X, x1 = sidePlanes[1].GetPlane().Origin.X;
            double y0 = sidePlanes[2].GetPlane().Origin.Y, y1 = sidePlanes[3].GetPlane().Origin.Y;

            int renamed = 0;
            foreach (var dim in new FilteredElementCollector(famDoc).OfClass(typeof(Dimension)).Cast<Dimension>().ToList())
            {
                FamilyParameter label = null;
                try { label = dim.FamilyLabel; } catch { }
                if (label == null || !(dim.Curve is Line line))
                    continue;
                fm.RenameParameter(label, Math.Abs(line.Direction.X) > 0.9 ? "b" : "h");
                renamed++;
            }
            if (renamed != 2)
                throw new InvalidOperationException("The column template has no width and depth dimensions.");

            var levels = new FilteredElementCollector(famDoc).OfClass(typeof(Level)).Cast<Level>().OrderBy(l => l.Elevation).ToList();
            if (levels.Count < 2)
                throw new InvalidOperationException("The column template has no upper reference level.");
            Level bottom = levels[0], top = levels[levels.Count - 1];

            var corners = new[] { new XYZ(x0, y0, 0), new XYZ(x1, y0, 0), new XYZ(x1, y1, 0), new XYZ(x0, y1, 0) };
            var loop = new CurveArray();
            for (int i = 0; i < 4; i++)
                loop.Append(Line.CreateBound(corners[i], corners[(i + 1) % 4]));
            var profile = new CurveArrArray();
            profile.Append(loop);
            var body = famDoc.FamilyCreate.NewExtrusion(true, profile, SketchPlane.Create(famDoc, bottom.Id), top.Elevation - bottom.Elevation);
            famDoc.Regenerate();

            Reference FaceOf(XYZ normal) => body
                .get_Geometry(new Options { ComputeReferences = true })
                .OfType<Solid>()
                .SelectMany(s => s.Faces.Cast<Face>())
                .OfType<PlanarFace>()
                .First(f => f.FaceNormal.IsAlmostEqualTo(normal))
                .Reference;

            var views = new FilteredElementCollector(famDoc).OfClass(typeof(View)).Cast<View>().Where(v => !v.IsTemplate).ToList();
            var plan = views.First(v => v.ViewType == ViewType.FloorPlan);
            var elevation = views.First(v => v.ViewType == ViewType.Elevation);
            for (int i = 0; i < 4; i++)
                famDoc.FamilyCreate.NewAlignment(plan, sidePlanes[i].GetReference(), FaceOf(sides[i])).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(elevation, top.GetPlaneReference(), FaceOf(XYZ.BasisZ)).IsLocked = true;
            famDoc.FamilyCreate.NewAlignment(elevation, bottom.GetPlaneReference(), FaceOf(XYZ.BasisZ.Negate())).IsLocked = true;

            LinkColumnMaterial(famDoc, body);
        }

        private static void LinkColumnMaterial(Document famDoc, Extrusion body)
        {
            var fm = famDoc.FamilyManager;
            var param = fm.get_Parameter(BuiltInParameter.STRUCTURAL_MATERIAL_PARAM)
                ?? fm.AddParameter("Material", GroupTypeId.Materials, SpecTypeId.Reference.Material, true);
            // Revit refuses to link the structural material while the parameter is empty.
            if (param.StorageType == StorageType.ElementId && fm.CurrentType?.AsElementId(param) == ElementId.InvalidElementId)
            {
                var material = new FilteredElementCollector(famDoc).OfClass(typeof(Material)).FirstElementId();
                if (material == null || material == ElementId.InvalidElementId)
                    material = Material.Create(famDoc, "bimmux Column");
                fm.Set(param, material);
                famDoc.Regenerate();
            }
            fm.AssociateElementParameterToFamilyParameter(body.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM), param);
        }
    }
}
