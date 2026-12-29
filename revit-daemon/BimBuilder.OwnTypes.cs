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

        private static ParameterResolutionResult<Parameter> ResolveLocalizedElementParameter(
            Element elem,
            LocalizedParameterKind kind,
            StorageType expectedStorageType,
            bool forWrite,
            Func<Parameter, bool> isPreferredForRead = null)
        {
            if (elem == null || !elem.IsValidObject)
                return new ParameterResolutionResult<Parameter>(ParameterResolutionStatus.NotFound, null, null, false);

            List<Parameter> allParams = null;
            List<Parameter> GetAllParams()
            {
                if (allParams != null)
                    return allParams;
                allParams = new List<Parameter>();
                try
                {
                    foreach (Parameter p in elem.Parameters)
                    {
                        if (p != null && p.StorageType == expectedStorageType)
                            allParams.Add(p);
                    }
                }
                catch { }
                return allParams;
            }

            IEnumerable<Parameter> LookupByBuiltIn(string bipName)
            {
                var p = TryGetBuiltInParameter(elem, bipName);
                if (p != null && p.StorageType == expectedStorageType)
                    yield return p;
            }

            IEnumerable<Parameter> LookupByAlias(string alias)
            {
                var seen = new HashSet<ElementId>();
                IList<Parameter> exact = null;
                try { exact = elem.GetParameters(alias); } catch { }
                if (exact != null)
                {
                    foreach (var p in exact)
                    {
                        if (p != null && p.StorageType == expectedStorageType && p.Id != null && seen.Add(p.Id))
                            yield return p;
                    }
                }

                foreach (var p in LocalizedParameterResolver.MatchByNameCaseInsensitive(
                    GetAllParams(),
                    x => x.Definition?.Name,
                    alias))
                {
                    if (p.Id != null && seen.Add(p.Id))
                        yield return p;
                }
            }

            return LocalizedParameterResolver.Resolve(
                kind,
                LookupByBuiltIn,
                LookupByAlias,
                forWrite: forWrite,
                isReadOnly: p => p.IsReadOnly,
                isPreferredForRead: isPreferredForRead);
        }

        private static bool TrySetLocalizedDoubleParameter(
            Element elem,
            LocalizedParameterKind kind,
            double value,
            out ParameterResolutionStatus status,
            out string matchedKey)
        {
            var res = ResolveLocalizedElementParameter(elem, kind, StorageType.Double, forWrite: true);
            status = res.Status;
            matchedKey = res.MatchedKey;
            if (res.Status != ParameterResolutionStatus.Found || res.Parameter == null)
                return false;
            try
            {
                return res.Parameter.Set(value);
            }
            catch
            {
                return false;
            }
        }

        private static bool TryReadLocalizedDoubleParameter(
            Element elem,
            LocalizedParameterKind kind,
            out double value)
        {
            value = 0.0;
            var res = ResolveLocalizedElementParameter(
                elem,
                kind,
                StorageType.Double,
                forWrite: false,
                isPreferredForRead: p => p.HasValue);
            if (res.Status != ParameterResolutionStatus.Found || res.Parameter == null || !res.Parameter.HasValue)
                return false;
            value = res.Parameter.AsDouble();
            return true;
        }

        private static bool TrySetLocalizedElementIdParameter(
            Element elem,
            LocalizedParameterKind kind,
            ElementId value,
            out ParameterResolutionStatus status,
            out string matchedKey)
        {
            var res = ResolveLocalizedElementParameter(elem, kind, StorageType.ElementId, forWrite: true);
            status = res.Status;
            matchedKey = res.MatchedKey;
            if (res.Status != ParameterResolutionStatus.Found || res.Parameter == null)
                return false;
            try
            {
                return res.Parameter.Set(value);
            }
            catch
            {
                return false;
            }
        }

        private static bool TryReadLocalizedElementIdParameter(
            Element elem,
            LocalizedParameterKind kind,
            out ElementId value)
        {
            value = ElementId.InvalidElementId;
            var res = ResolveLocalizedElementParameter(
                elem,
                kind,
                StorageType.ElementId,
                forWrite: false,
                isPreferredForRead: p =>
                {
                    if (!p.HasValue)
                        return false;
                    var id = p.AsElementId();
                    return id != null && id != ElementId.InvalidElementId;
                });
            if (res.Status != ParameterResolutionStatus.Found || res.Parameter == null || !res.Parameter.HasValue)
                return false;
            value = res.Parameter.AsElementId();
            return value != null && value != ElementId.InvalidElementId;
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
                var widthKind = round ? LocalizedParameterKind.ColumnRoundDiameter : LocalizedParameterKind.ColumnWidth;
                if (!TrySetLocalizedDoubleParameter(symbol, widthKind, widthFt, out var widthStatus, out var widthKey))
                {
                    AddOwnTypeWarning(b, syncKey, LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"Column type '{famName}: {name}'", round ? "diameter/width" : "width", widthStatus, widthKey));
                }
                // In the round family "h" follows "b" by a formula.
                if (!round && !TrySetLocalizedDoubleParameter(symbol, LocalizedParameterKind.ColumnDepth, depthFt, out var depthStatus, out var depthKey))
                {
                    AddOwnTypeWarning(b, syncKey, LocalizedParameterResolver.FormatParameterSetFailureMessage(
                        $"Column type '{famName}: {name}'", "depth", depthStatus, depthKey));
                }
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
            if (symbol == null || fields == null || !IsOwnColumnFamily(symbol.FamilyName))
                return;
            bool isRound = IsOwnRoundColumnFamily(symbol.FamilyName);
            var widthKind = isRound ? LocalizedParameterKind.ColumnRoundDiameter : LocalizedParameterKind.ColumnWidth;
            if (!TryReadLocalizedDoubleParameter(symbol, widthKind, out double b))
                return;
            double h;
            if (isRound)
            {
                if (!TryReadLocalizedDoubleParameter(symbol, LocalizedParameterKind.ColumnDepth, out h))
                    h = b;
            }
            else if (!TryReadLocalizedDoubleParameter(symbol, LocalizedParameterKind.ColumnDepth, out h))
            {
                return;
            }
            fields["width_mm"] = Math.Round(b * 304.8, 3);
            fields["depth_mm"] = Math.Round(h * 304.8, 3);
            if (isRound)
                fields["extensions"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["bimcraft_round"] = true };
        }

        private static bool OwnColumnHasSection(FamilySymbol symbol, double widthMm, double depthMm)
        {
            if (symbol == null)
                return false;
            bool isRound = IsOwnRoundColumnFamily(symbol.FamilyName);
            var widthKind = isRound ? LocalizedParameterKind.ColumnRoundDiameter : LocalizedParameterKind.ColumnWidth;
            if (!TryReadLocalizedDoubleParameter(symbol, widthKind, out double b))
                return false;
            double h;
            if (isRound)
            {
                if (!TryReadLocalizedDoubleParameter(symbol, LocalizedParameterKind.ColumnDepth, out h))
                    h = b;
            }
            else if (!TryReadLocalizedDoubleParameter(symbol, LocalizedParameterKind.ColumnDepth, out h))
            {
                return false;
            }
            return Math.Abs(b - widthMm / 304.8) < OwnTypeTolFt &&
                   Math.Abs(h - depthMm / 304.8) < OwnTypeTolFt;
        }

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
                var pH = fm.get_Parameter("h")
                    ?? throw new InvalidOperationException("The column template has no depth parameter 'h'.");
                fm.SetFormula(pH, "b");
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
                var pB = fm.get_Parameter("b")
                    ?? throw new InvalidOperationException("The column template has no width parameter 'b'.");
                var arc = body.Sketch.Profile.get_Item(0).get_Item(0);
                famDoc.FamilyCreate.NewDiameterDimension(plan, arc.Reference, arc.Evaluate(0.3, true)).FamilyLabel = pB;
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
            var bodyMat = body.get_Parameter(BuiltInParameter.MATERIAL_ID_PARAM);
            if (bodyMat != null && param != null)
                fm.AssociateElementParameterToFamilyParameter(bodyMat, param);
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
        /// Whether an unchanged terrain or ramp has to be applied again because its type still has another thickness.
        /// It happens when the first apply ran without <c>--fallback-types</c> and kept the type of the document.
        /// </summary>
        internal static bool IsTypeThicknessOutdated(bool fallbackTypes, double? wantedMm, double? currentMm) =>
            fallbackTypes && wantedMm.HasValue && currentMm.HasValue && Math.Abs(wantedMm.Value - currentMm.Value) >= 0.05;

        /// <summary>Thickness that the IR asks for a terrain or a ramp. A ramp can keep it in its only run.</summary>
        internal static double? WantedTypeThicknessMm(string kind, Dictionary<string, object> el, double docUnitsToMm)
        {
            if (el == null)
                return null;
            if (kind == "toposolid")
                return ResolveToposolidThicknessMm(el, docUnitsToMm);
            if (kind != "ramp")
                return null;

            double? raw = TryGetOptionalDouble(el, "thickness");
            if (!(raw > 1e-6) && !el.ContainsKey("curve") && !el.ContainsKey("boundary") &&
                el.TryGetValue("runs", out var runsObj) && runsObj is IList<object> runs && runs.Count == 1 &&
                runs[0] is Dictionary<string, object> run)
                raw = TryGetOptionalDouble(run, "thickness");
            return raw > 1e-6 ? raw * docUnitsToMm : null;
        }

        internal static bool NeedsThicknessTypeRebind(
            Document doc, Element element, string kind, Dictionary<string, object> el, bool fallbackTypes, double docUnitsToMm)
        {
            if (!fallbackTypes || element == null || !element.IsValidObject)
                return false;
            if (!(kind == "toposolid" && element is Toposolid) && !(kind == "ramp" && element is Floor))
                return false;
            double? currentMm = (doc.GetElement(element.GetTypeId()) as HostObjAttributes)?.GetCompoundStructure()?.GetWidth() * 304.8;
            return IsTypeThicknessOutdated(fallbackTypes, WantedTypeThicknessMm(kind, el, docUnitsToMm), currentMm);
        }

        /// <summary>
        /// Whether <c>apply</c> will create an own toposolid type when the requested name is absent from the document.
        /// Used by <c>plan</c> so types that will be built are not reported as missing.
        /// </summary>
        internal static bool WillCreateOwnToposolidType(bool fallbackTypes, string requestedType, double? thicknessMm, bool hasSeed) =>
            (fallbackTypes || string.IsNullOrWhiteSpace(requestedType)) && thicknessMm.HasValue && hasSeed;

        /// <summary>Compares the toposolid types of the document with the thickness and material of the IR toposolid.</summary>
        private static List<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)> ReadToposolidTypeThicknesses(
            BimBuildContext b,
            string materialName)
        {
            ElementId desiredMatId = ElementId.InvalidElementId;
            if (!string.IsNullOrWhiteSpace(materialName) && b.MaterialsByName.TryGetValue(materialName.Trim(), out var foundMat))
                desiredMatId = foundMat.Id;

            return b.ToposolidTypes.Select(t =>
            {
                var cs = t.GetCompoundStructure();
                var layers = cs?.GetLayers();
                bool materialMatches = desiredMatId == ElementId.InvalidElementId ||
                    (layers != null && layers.Count == 1 && layers[0].MaterialId == desiredMatId);
                return (t.Name, cs != null ? (double?)(cs.GetWidth() * 304.8) : null, IsOwnType(t), materialMatches);
            }).ToList();
        }

        /// <summary>Toposolid type with one layer of the given thickness. Returns null when it cannot be built.</summary>
        private static ToposolidType CreateOwnToposolidType(
            BimBuildContext b,
            string name,
            double thicknessMm,
            string materialName,
            string syncKey)
        {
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

        // ---------------------------------------------------------------- ramps

        internal enum ThicknessTypeDecisionKind
        {
            UseExisting,
            CreateOwn,
            WarnAndUseExisting,
            FallbackOrMissing
        }

        internal sealed class ThicknessTypeDecision
        {
            public ThicknessTypeDecisionKind Kind { get; set; }
            public string TargetTypeName { get; set; }
            public double? ExistingThicknessMm { get; set; }
        }

        /// <summary>
        /// Whether <c>apply</c> will create an own floor type for a sloped-floor ramp when the requested name is
        /// absent from the document. Used by <c>plan</c> so types that will be built are not reported as missing.
        /// </summary>
        internal static bool WillCreateOwnRampFloorType(bool fallbackTypes, string requestedType, bool hasCompoundFloorSeed) =>
            (fallbackTypes || string.IsNullOrWhiteSpace(requestedType)) && hasCompoundFloorSeed;

        /// <summary>
        /// Pure decision for selecting or creating a ramp floor type or a toposolid type with the IR thickness.
        /// An existing type with the requested name and matching thickness is always used as-is; a type that bimmux did
        /// not create is never modified. When the name is taken by another thickness, <see cref="PickOwnTypeName"/>
        /// appends the thickness in mm.
        /// </summary>
        internal static ThicknessTypeDecision DecideTypeByThickness(
            string requestedName,
            double? requestedThicknessMm,
            double defaultThicknessMm,
            bool allowCreate,
            bool hasSeed,
            IReadOnlyList<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)> existingTypes,
            string unnamedPrefix = "bimmux Ramp ")
        {
            const double tolMm = 0.05;
            var list = existingTypes ?? Array.Empty<(string Name, double? ThicknessMm, bool IsOwn, bool MaterialMatches)>();
            bool hasReqName = !string.IsNullOrWhiteSpace(requestedName);
            string trimmedReq = hasReqName ? requestedName.Trim() : string.Empty;

            int FindIndex(string name)
            {
                for (int i = 0; i < list.Count; i++)
                {
                    if (string.Equals(list[i].Name, name, StringComparison.OrdinalIgnoreCase))
                        return i;
                }
                return -1;
            }

            int exactIdx = hasReqName ? FindIndex(trimmedReq) : -1;

            if (!requestedThicknessMm.HasValue)
            {
                if (exactIdx >= 0)
                {
                    return new ThicknessTypeDecision
                    {
                        Kind = ThicknessTypeDecisionKind.UseExisting,
                        TargetTypeName = list[exactIdx].Name
                    };
                }

                string defSize = FormatSizeMm(defaultThicknessMm);
                string defBase = OwnTypeName(trimmedReq, unnamedPrefix + defSize);
                bool DefFits(string n)
                {
                    int idx = FindIndex(n);
                    return idx >= 0 && list[idx].IsOwn &&
                        list[idx].ThicknessMm.HasValue &&
                        Math.Abs(list[idx].ThicknessMm.Value - defaultThicknessMm) < tolMm &&
                        list[idx].MaterialMatches;
                }
                string defPicked = PickOwnTypeName(defBase, defSize, n => FindIndex(n) >= 0, DefFits);
                int defPickedIdx = FindIndex(defPicked);
                if (defPickedIdx >= 0)
                {
                    return new ThicknessTypeDecision
                    {
                        Kind = ThicknessTypeDecisionKind.UseExisting,
                        TargetTypeName = list[defPickedIdx].Name
                    };
                }
                if (allowCreate && hasSeed)
                {
                    return new ThicknessTypeDecision
                    {
                        Kind = ThicknessTypeDecisionKind.CreateOwn,
                        TargetTypeName = defPicked
                    };
                }
                return new ThicknessTypeDecision { Kind = ThicknessTypeDecisionKind.FallbackOrMissing };
            }

            double reqMm = requestedThicknessMm.Value;
            bool ThicknessFits(double? mm) => mm.HasValue && Math.Abs(mm.Value - reqMm) < tolMm;

            if (exactIdx >= 0 && ThicknessFits(list[exactIdx].ThicknessMm) &&
                (!list[exactIdx].IsOwn || list[exactIdx].MaterialMatches))
            {
                return new ThicknessTypeDecision
                {
                    Kind = ThicknessTypeDecisionKind.UseExisting,
                    TargetTypeName = list[exactIdx].Name
                };
            }

            string size = FormatSizeMm(reqMm);
            string baseName = OwnTypeName(trimmedReq, unnamedPrefix + size);
            bool Fits(string n)
            {
                int idx = FindIndex(n);
                return idx >= 0 && list[idx].IsOwn && ThicknessFits(list[idx].ThicknessMm) && list[idx].MaterialMatches;
            }

            string picked = PickOwnTypeName(baseName, size, n => FindIndex(n) >= 0, Fits);
            int pickedIdx = FindIndex(picked);
            if (pickedIdx >= 0)
            {
                return new ThicknessTypeDecision
                {
                    Kind = ThicknessTypeDecisionKind.UseExisting,
                    TargetTypeName = list[pickedIdx].Name
                };
            }

            if (allowCreate && hasSeed)
            {
                return new ThicknessTypeDecision
                {
                    Kind = ThicknessTypeDecisionKind.CreateOwn,
                    TargetTypeName = picked
                };
            }

            if (exactIdx >= 0)
            {
                return new ThicknessTypeDecision
                {
                    Kind = ThicknessTypeDecisionKind.WarnAndUseExisting,
                    TargetTypeName = list[exactIdx].Name,
                    ExistingThicknessMm = list[exactIdx].ThicknessMm
                };
            }

            return new ThicknessTypeDecision { Kind = ThicknessTypeDecisionKind.FallbackOrMissing };
        }

        internal static double? GetFloorTypeThicknessFt(FloorType ft)
        {
            if (ft == null) return null;
            try
            {
                var cs = ft.GetCompoundStructure();
                if (cs != null)
                {
                    double w = cs.GetWidth();
                    if (w > 1e-6) return w;
                }
            }
            catch { }
            var p = ft.get_Parameter(BuiltInParameter.FLOOR_ATTR_THICKNESS_PARAM);
            if (p != null && p.HasValue)
            {
                double w = p.AsDouble();
                if (w > 1e-6) return w;
            }
            return null;
        }

        private static ElementId GetFloorTypeMaterialId(FloorType ft)
        {
            if (ft == null) return ElementId.InvalidElementId;
            try
            {
                var cs = ft.GetCompoundStructure();
                var layers = cs?.GetLayers();
                if (layers == null || layers.Count == 0)
                    return ElementId.InvalidElementId;
                int smIdx = cs.StructuralMaterialIndex;
                if (smIdx >= 0 && smIdx < layers.Count && layers[smIdx].MaterialId != ElementId.InvalidElementId)
                    return layers[smIdx].MaterialId;
                foreach (var layer in layers)
                {
                    if (layer.Function == MaterialFunctionAssignment.Structure && layer.MaterialId != ElementId.InvalidElementId)
                        return layer.MaterialId;
                }
                foreach (var layer in layers)
                {
                    if (layer.MaterialId != ElementId.InvalidElementId)
                        return layer.MaterialId;
                }
            }
            catch { }
            return ElementId.InvalidElementId;
        }

        /// <summary>
        /// Single-layer structural floor type with the perpendicular thickness of the IR ramp, duplicated from a
        /// compound floor type of the document and marked with <see cref="OwnTypeMark"/>.
        /// </summary>
        private static FloorType CreateOwnRampFloorType(
            BimBuildContext b,
            string name,
            double thicknessFt,
            ElementId materialId,
            FloorType preferredSeed,
            string syncKey)
        {
            var seed = (preferredSeed != null && preferredSeed.GetCompoundStructure() != null)
                ? preferredSeed
                : b.FloorTypes.FirstOrDefault(t => t.GetCompoundStructure() != null);
            if (seed == null)
                return null;

            var created = seed.Duplicate(name) as FloorType;
            if (created == null)
                return null;

            try
            {
                double clampedFt = Math.Max(thicknessFt, 0.001 / 304.8);
                var cs = created.GetCompoundStructure();
                var matId = materialId ?? ElementId.InvalidElementId;
                cs.SetLayers(new List<CompoundStructureLayer>
                {
                    new CompoundStructureLayer(clampedFt, MaterialFunctionAssignment.Structure, matId)
                });
                if (matId != ElementId.InvalidElementId)
                {
                    try { cs.StructuralMaterialIndex = 0; } catch { }
                }
                if (!cs.IsValid(b.Doc, out var errMap, out _))
                {
                    AddOwnTypeWarning(b, syncKey,
                        $"Own ramp floor type '{name}' failed CompoundStructure validation ({errMap?.Count ?? 0} issues).");
                    try { b.Doc.Delete(created.Id); } catch { }
                    return null;
                }
                created.SetCompoundStructure(cs);
                created.get_Parameter(BuiltInParameter.ALL_MODEL_TYPE_COMMENTS)?.Set(OwnTypeMark);
                b.FloorTypes.Add(created);
                return created;
            }
            catch (Exception ex)
            {
                AddOwnTypeWarning(b, syncKey, $"Own ramp floor type '{name}' could not be built: {ex.Message}");
                try { b.Doc.Delete(created.Id); } catch { }
                return null;
            }
        }

        private static FloorType ResolveRampFloorType(
            BimBuildContext b,
            Dictionary<string, object> el,
            string typeName,
            double thicknessFt,
            bool thicknessIsKnown,
            string syncKey)
        {
            var exact = string.IsNullOrWhiteSpace(typeName)
                ? null
                : b.FloorTypes.FirstOrDefault(t => string.Equals(t.Name, typeName.Trim(), StringComparison.OrdinalIgnoreCase));

            string elMatName = JsonCodec.GetString(el, "material");
            ElementId explicitMatId = !string.IsNullOrWhiteSpace(elMatName)
                ? ResolveMaterialId(b, elMatName, syncKey)
                : ElementId.InvalidElementId;
            bool hasExplicitMat = explicitMatId != ElementId.InvalidElementId;
            ElementId targetMatId = hasExplicitMat
                ? explicitMatId
                : GetFloorTypeMaterialId(exact);

            bool hasSeed = b.FloorTypes.Any(t => t.GetCompoundStructure() != null);
            bool allowCreate = b.FallbackTypes || string.IsNullOrWhiteSpace(typeName);
            double? reqMm = thicknessIsKnown ? (double?)(thicknessFt * 304.8) : null;
            double defaultMm = thicknessFt * 304.8;

            var existing = b.FloorTypes
                .Select(ft =>
                {
                    double? ftFt = GetFloorTypeThicknessFt(ft);
                    ElementId ftMat = GetFloorTypeMaterialId(ft);
                    bool matMatches = !hasExplicitMat || ftMat == explicitMatId;
                    return (ft.Name, ftFt.HasValue ? (double?)(ftFt.Value * 304.8) : null, IsOwnType(ft), matMatches);
                })
                .ToList();

            var decision = DecideTypeByThickness(typeName, reqMm, defaultMm, allowCreate, hasSeed, existing);
            switch (decision.Kind)
            {
                case ThicknessTypeDecisionKind.UseExisting:
                    return b.FloorTypes.First(t => string.Equals(t.Name, decision.TargetTypeName, StringComparison.OrdinalIgnoreCase));

                case ThicknessTypeDecisionKind.CreateOwn:
                {
                    var created = CreateOwnRampFloorType(b, decision.TargetTypeName, thicknessFt, targetMatId, exact, syncKey);
                    if (created != null)
                        return created;
                    break;
                }

                case ThicknessTypeDecisionKind.WarnAndUseExisting:
                {
                    var existingType = b.FloorTypes.First(t => string.Equals(t.Name, decision.TargetTypeName, StringComparison.OrdinalIgnoreCase));
                    string gotStr = decision.ExistingThicknessMm.HasValue
                        ? FormatSizeMm(decision.ExistingThicknessMm.Value) + " mm"
                        : "unknown thickness";
                    AddOwnTypeWarning(b, syncKey,
                        $"Ramp floor type '{existingType.Name}' has {gotStr} instead of {FormatSizeMm(thicknessFt * 304.8)} mm of the ramp. " +
                        "Pass --fallback-types to build the exact type.");
                    return existingType;
                }
            }

            var fb = b.FloorTypes.FirstOrDefault();
            if (allowCreate && fb != null)
            {
                if (!string.IsNullOrWhiteSpace(typeName))
                    AddFallbackWarning(b, syncKey, "FloorType", typeName, fb.Name);
                else if (thicknessIsKnown)
                    AddOwnTypeWarning(b, syncKey,
                        $"Could not build a {FormatSizeMm(thicknessFt * 304.8)} mm floor type for ramp; fell back to '{fb.Name}'.");
                return fb;
            }
            throw MissingTypeEx("FloorType", typeName, syncKey, b.FloorTypes.Select(t => t.Name));
        }
    }
}
