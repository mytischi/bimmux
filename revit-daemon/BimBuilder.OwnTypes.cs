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
        /// document. Returns null when the document has no such type, or when the type is missing and
        /// <paramref name="create"/> is false.
        /// </summary>
        private static StairsType EnsureOwnStairsType(
            BimBuildContext b,
            string typeName,
            double waistFt,
            double riserFt,
            double treadFt,
            double widthFt,
            bool create)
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
            if (type == null && !create)
                return null;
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
        internal const string OwnRoundStructuralColumnFamily = "bimmux Round Structural Column";
        internal const string OwnRoundColumnFamily = "bimmux Round Column";

        internal static string OwnColumnFamilyName(bool structural, bool round) => round
            ? (structural ? OwnRoundStructuralColumnFamily : OwnRoundColumnFamily)
            : (structural ? OwnStructuralColumnFamily : OwnColumnFamily);

        internal static bool IsOwnColumnFamily(string familyName) =>
            string.Equals(familyName, OwnStructuralColumnFamily, StringComparison.OrdinalIgnoreCase) ||
            string.Equals(familyName, OwnColumnFamily, StringComparison.OrdinalIgnoreCase) ||
            IsOwnRoundColumnFamily(familyName);

        private static bool IsOwnRoundColumnFamily(string familyName) =>
            string.Equals(familyName, OwnRoundStructuralColumnFamily, StringComparison.OrdinalIgnoreCase) ||
            string.Equals(familyName, OwnRoundColumnFamily, StringComparison.OrdinalIgnoreCase);

        /// <summary>
        /// A BIMCraft round column carries its diameter in <c>width_mm</c> and the shape in
        /// <c>extensions.bimcraft_round</c>. A column pulled from Revit names the round family instead.
        /// </summary>
        internal static bool IsRoundColumn(Dictionary<string, object> el) =>
            (el != null && el.TryGetValue("extensions", out var ext) && ext is Dictionary<string, object> map &&
                JsonCodec.GetBool(map, "bimcraft_round", false)) ||
            IsOwnRoundColumnFamily(JsonCodec.GetString(el, "family_name"));

        /// <summary>
        /// Type of the generated column family with the section of the IR column: a rectangle, or a circle with the
        /// diameter <paramref name="widthMm"/>. Returns null when the family cannot be built, e.g. Revit is installed
        /// without family templates, or when the type is missing and <paramref name="create"/> is false.
        /// </summary>
        private static FamilySymbol EnsureOwnColumnSymbol(
            BimBuildContext b,
            string typeName,
            bool structural,
            bool round,
            double widthMm,
            double depthMm,
            string syncKey,
            bool create)
        {
            string famName = OwnColumnFamilyName(structural, round);
            List<FamilySymbol> Symbols() => b.FamilySymbols
                .Where(s => s != null && s.IsValidObject && string.Equals(s.FamilyName, famName, StringComparison.OrdinalIgnoreCase))
                .ToList();

            var symbols = Symbols();
            if (symbols.Count == 0)
            {
                if (!create || b.FailedOwnFamilies.Contains(famName))
                    return null;
                try
                {
                    LoadOwnColumnFamily(b, famName, structural, round);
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
            bool Fits(string n) => Find(n) is FamilySymbol s && OwnColumnHasSection(s, widthMm, depthMm);

            string size = round ? "D" + FormatSizeMm(widthMm) : FormatSizeMm(widthMm) + "x" + FormatSizeMm(depthMm);
            string name = PickOwnTypeName(OwnTypeName(typeName, size), size, n => Find(n) != null, Fits);
            var symbol = Find(name);
            if (symbol == null && create)
            {
                symbol = (FamilySymbol)symbols[0].Duplicate(name);
                symbol.LookupParameter("b").Set(widthFt);
                // In the round family "h" follows "b" by a formula.
                if (!round)
                    symbol.LookupParameter("h").Set(depthFt);
                b.FamilySymbols.Add(symbol);
            }
            return symbol;
        }

        /// <summary>
        /// Section of a column built by bimmux in the terms <see cref="IsRoundColumn"/> reads: sizes in mm, and the
        /// round flag next to them.
        /// </summary>
        internal static void AddOwnColumnSection(FamilySymbol symbol, Dictionary<string, object> fields)
        {
            if (symbol == null || !IsOwnColumnFamily(symbol.FamilyName) ||
                !(symbol.LookupParameter("b")?.AsDouble() is double b) || !(symbol.LookupParameter("h")?.AsDouble() is double h))
                return;
            fields["width_mm"] = Math.Round(b * 304.8, 3);
            fields["depth_mm"] = Math.Round(h * 304.8, 3);
            if (IsOwnRoundColumnFamily(symbol.FamilyName))
                fields["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["bimcraft_round"] = true };
        }

        private static bool OwnColumnHasSection(FamilySymbol symbol, double widthMm, double depthMm) =>
            Math.Abs((symbol.LookupParameter("b")?.AsDouble() ?? 0.0) - widthMm / 304.8) < OwnTypeTolFt &&
            Math.Abs((symbol.LookupParameter("h")?.AsDouble() ?? 0.0) - depthMm / 304.8) < OwnTypeTolFt;

        private static void LoadOwnColumnFamily(BimBuildContext b, string famName, bool structural, bool round)
        {
            string category = structural ? "OST_StructuralColumns" : "OST_Columns";
            string rftPath = ResolveFamilyTemplatePathForDef(b, new Dictionary<string, object>(), category, string.Empty);
            // The resolver falls back to Generic Model, which has no column levels.
            if (string.IsNullOrEmpty(rftPath) ||
                !CategoryTemplateBaseNames[category].Contains(Path.GetFileName(rftPath), StringComparer.OrdinalIgnoreCase))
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
                            BuildColumn(famDoc, round);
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
        /// Fills the column template with a body locked to its levels: a box locked to the reference planes, or a
        /// cylinder with the diameter "b". The width along X becomes parameter "b" and the depth along Y becomes "h"
        /// in every Revit language.
        /// </summary>
        private static void BuildColumn(Document famDoc, bool round)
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

            if (round)
            {
                fm.SetFormula(fm.get_Parameter("h"), "b");
                famDoc.Regenerate();
            }

            var levels = new FilteredElementCollector(famDoc).OfClass(typeof(Level)).Cast<Level>().OrderBy(l => l.Elevation).ToList();
            if (levels.Count < 2)
                throw new InvalidOperationException("The column template has no upper reference level.");
            Level bottom = levels[0], top = levels[levels.Count - 1];

            var loop = new CurveArray();
            if (round)
            {
                var centre = new XYZ((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0);
                double radius = (x1 - x0) / 2.0;
                loop.Append(Arc.Create(centre, radius, 0, Math.PI, XYZ.BasisX, XYZ.BasisY));
                loop.Append(Arc.Create(centre, radius, Math.PI, 2.0 * Math.PI, XYZ.BasisX, XYZ.BasisY));
            }
            else
            {
                var corners = new[] { new XYZ(x0, y0, 0), new XYZ(x1, y0, 0), new XYZ(x1, y1, 0), new XYZ(x0, y1, 0) };
                for (int i = 0; i < 4; i++)
                    loop.Append(Line.CreateBound(corners[i], corners[(i + 1) % 4]));
            }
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
            if (round)
            {
                // One dimension drives both arcs; a second one would overconstrain the sketch.
                var arc = body.Sketch.Profile.get_Item(0).get_Item(0);
                famDoc.FamilyCreate.NewDiameterDimension(plan, arc.Reference, arc.Evaluate(0.3, true)).FamilyLabel = fm.get_Parameter("b");
            }
            else
            {
                for (int i = 0; i < 4; i++)
                    famDoc.FamilyCreate.NewAlignment(plan, sidePlanes[i].GetReference(), FaceOf(sides[i])).IsLocked = true;
            }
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

        // ---------------------------------------------------------------- toposolids

        /// <summary>
        /// Pure-managed thickness reader for a toposolid element in mm:
        /// checks <c>thickness_mm</c>/<c>depth_mm</c>, then <c>thickness</c>/<c>depth</c> in document units.
        /// Returns null when no positive thickness (&gt; 0.1 mm) is given on the element.
        /// </summary>
        internal static double? ResolveToposolidThicknessMm(Dictionary<string, object> el, double docUnitsToMm)
        {
            if (el == null)
                return null;

            double? rawMm = TryGetOptionalDouble(el, "thickness_mm") ?? TryGetOptionalDouble(el, "depth_mm");
            if (rawMm.HasValue && !double.IsNaN(rawMm.Value) && !double.IsInfinity(rawMm.Value) && rawMm.Value > 0.1)
                return rawMm.Value;

            double? rawDoc = TryGetOptionalDouble(el, "thickness") ?? TryGetOptionalDouble(el, "depth");
            if (rawDoc.HasValue && !double.IsNaN(rawDoc.Value) && !double.IsInfinity(rawDoc.Value) && docUnitsToMm > 0.0)
            {
                double mm = rawDoc.Value * docUnitsToMm;
                if (mm > 0.1)
                    return mm;
            }

            return null;
        }

        /// <summary>
        /// Toposolid type with the thickness (and optional material) of the IR toposolid, duplicated from a compound
        /// toposolid type of the document and marked as own type (<see cref="OwnTypeMark"/>). Returns null when the
        /// document has no compound toposolid type, when the type is missing and <paramref name="create"/> is false,
        /// or when Revit rejects the compound structure.
        /// </summary>
        private static ToposolidType EnsureOwnToposolidType(
            BimBuildContext b,
            string typeName,
            double thicknessMm,
            string materialName,
            string syncKey,
            bool create)
        {
            double thicknessFt = thicknessMm / 304.8;
            string size = FormatSizeMm(thicknessMm);
            string baseName = OwnTypeName(typeName, "bimmux Toposolid " + size);
            ElementId desiredMatId = ElementId.InvalidElementId;
            if (!string.IsNullOrWhiteSpace(materialName) && b.MaterialsByName.TryGetValue(materialName.Trim(), out var foundMat))
                desiredMatId = foundMat.Id;

            ToposolidType Find(string n) =>
                b.ToposolidTypes.FirstOrDefault(t => string.Equals(t.Name, n, StringComparison.OrdinalIgnoreCase));

            bool Fits(string n)
            {
                var t = Find(n);
                if (!IsOwnType(t))
                    return false;
                var cs = t.GetCompoundStructure();
                if (cs == null || Math.Abs(cs.GetWidth() - thicknessFt) >= OwnTypeTolFt)
                    return false;
                if (desiredMatId != ElementId.InvalidElementId)
                {
                    var layers = cs.GetLayers();
                    if (layers == null || layers.Count != 1 || layers[0].MaterialId != desiredMatId)
                        return false;
                }
                return true;
            }

            string name = PickOwnTypeName(baseName, size, n => Find(n) != null, Fits);
            var type = Find(name);
            if (type != null)
                return Fits(name) ? type : null;
            if (!create)
                return null;

            var seed = b.ToposolidTypes.FirstOrDefault(t => t.GetCompoundStructure() != null);
            if (seed == null)
                return null;

            var dup = seed.Duplicate(name) as ToposolidType;
            if (dup == null)
                return null;

            var layer = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["function"] = "structure",
                ["thickness_mm"] = thicknessMm,
                ["is_core"] = true
            };
            if (!string.IsNullOrWhiteSpace(materialName))
                layer["material"] = materialName.Trim();

            if (!ApplyCompoundStructureLayers(b, dup, new List<Dictionary<string, object>> { layer }, name, syncKey))
            {
                try { b.Doc.Delete(dup.Id); } catch { }
                return null;
            }

            dup.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.Set(OwnTypeMark);
            b.ToposolidTypes.Add(dup);
            return dup;
        }

        /// <summary>
        /// Thickness of an own toposolid type built by bimmux, emitted on pull so re-applying to a fresh
        /// document without <c>system_types</c> recreates the same thickness.
        /// </summary>
        internal static void AddOwnToposolidThickness(ToposolidType type, Dictionary<string, object> fields)
        {
            if (type == null || !IsOwnType(type))
                return;
            var cs = type.GetCompoundStructure();
            if (cs == null)
                return;
            double widthMm = cs.GetWidth() * 304.8;
            if (widthMm > 0.1)
                fields["thickness_mm"] = Math.Round(widthMm, 3);
        }
    }
}
