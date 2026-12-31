using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Curtain walls as an editable Revit assembly: grid from cell sizes, mullions and panels driven by the wall type,
    /// per-cell exceptions, and curtain wall doors/windows that keep their element id across repeated applies.
    ///
    /// IR contract (all positions follow the wall curve from its start, rows go from the base up):
    ///   wall.curtain = { columns:[...], rows:[...], panels:[{column,row,type}], remove_mullions:[{column,row,side}] }
    ///   family_instance.cell = { column, row }  (0-based, with host_sync_key = the curtain wall)
    ///   system_types: kind "mullion", kind "curtain_panel", and kind "wall" with a "curtain" object.
    /// </summary>
    /// <summary>
    /// Aggregates unmatched <c>curtain.panel_parameters_by_type</c> keys to one warning per type name.
    /// </summary>
    internal sealed class CurtainPanelTypeWarningAggregator
    {
        private sealed class Bucket
        {
            public string PanelTypeName;
            public readonly HashSet<string> WallSyncKeys = new HashSet<string>(StringComparer.Ordinal);
            public readonly List<string> SampleSyncKeys = new List<string>(5);
        }

        private readonly Dictionary<string, Bucket> _buckets = new Dictionary<string, Bucket>(StringComparer.OrdinalIgnoreCase);

        public void Record(string panelTypeName, string wallSyncKey)
        {
            if (string.IsNullOrWhiteSpace(panelTypeName))
                return;
            string key = panelTypeName.Trim();
            if (!_buckets.TryGetValue(key, out var b))
            {
                b = new Bucket { PanelTypeName = key };
                _buckets[key] = b;
            }
            string sk = string.IsNullOrWhiteSpace(wallSyncKey) ? "(unnamed)" : wallSyncKey.Trim();
            if (b.WallSyncKeys.Add(sk) && b.SampleSyncKeys.Count < 5)
                b.SampleSyncKeys.Add(sk);
        }

        public int Count => _buckets.Count;

        public void FlushTo(List<Dictionary<string, object>> warnings)
        {
            if (warnings == null || _buckets.Count == 0)
                return;

            foreach (var key in _buckets.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
            {
                var b = _buckets[key];
                int n = b.WallSyncKeys.Count;
                string wallWord = n == 1 ? "wall" : "walls";
                string samplePart = b.SampleSyncKeys.Count == 0
                    ? string.Empty
                    : (n > b.SampleSyncKeys.Count
                        ? $" (e.g. {string.Join(", ", b.SampleSyncKeys)}, ...)"
                        : $" ({string.Join(", ", b.SampleSyncKeys)})");

                var w = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "curtain_wall",
                    ["severity"] = "warning",
                    ["code"] = "CURTAIN_PANEL_TYPE_NOT_FOUND",
                    ["panel_type"] = b.PanelTypeName,
                    ["count"] = n,
                    ["sync_keys"] = b.SampleSyncKeys.Cast<object>().ToList(),
                    ["message"] = $"Panel type '{b.PanelTypeName}' in 'curtain.panel_parameters_by_type' matched no panel on {n} {wallWord}{samplePart}."
                };
                if (b.SampleSyncKeys.Count > 0)
                    w["sync_key"] = b.SampleSyncKeys[0];
                warnings.Add(w);
            }

            _buckets.Clear();
        }
    }

    internal static partial class BimBuilder
    {
        internal const double CurtainGridTolMm = 1.0;

        // ------------------------------------------------------------------
        // Pure-managed helpers (unit-tested without Revit)
        // ------------------------------------------------------------------

        /// <summary>
        /// Converts cell sizes to inner grid line positions. Throws when the sizes do not fill <paramref name="totalMm"/>:
        /// silently stretching the last cell would give the door another width than the IR says.
        /// </summary>
        internal static List<double> CurtainLinePositionsMm(IList<double> cellsMm, double totalMm, string axisName, string syncKey)
        {
            var lines = new List<double>();
            if (cellsMm == null || cellsMm.Count == 0)
                return lines;

            double at = 0.0;
            for (int i = 0; i < cellsMm.Count; i++)
            {
                if (!(cellsMm[i] > CurtainGridTolMm))
                    throw CurtainEx("CURTAIN_GRID_INVALID", $"Curtain wall '{syncKey}': {axisName}[{i}] is {cellsMm[i]:F1} mm; a cell size must be positive.", syncKey);
                at += cellsMm[i];
                if (i < cellsMm.Count - 1)
                    lines.Add(at);
            }
            if (Math.Abs(at - totalMm) > CurtainGridTolMm)
            {
                throw CurtainEx(
                    "CURTAIN_GRID_MISMATCH",
                    $"Curtain wall '{syncKey}': {axisName} add up to {at:F1} mm, but the wall measures {totalMm:F1} mm.",
                    syncKey);
            }
            return lines;
        }

        /// <summary>
        /// Pairs existing grid lines with wanted positions so that as many lines as possible are moved rather than replaced
        /// (a moved line keeps the ids of the panels and doors beside it).
        /// Equal counts pair in order; otherwise nearest pairs are taken first.
        /// Returns wanted index per existing line (-1 = delete the line).
        /// </summary>
        internal static int[] MatchCurtainLines(IList<double> existing, IList<double> wanted)
        {
            var result = Enumerable.Repeat(-1, existing.Count).ToArray();
            if (existing.Count == wanted.Count)
            {
                var eo = Enumerable.Range(0, existing.Count).OrderBy(i => existing[i]).ToArray();
                var wo = Enumerable.Range(0, wanted.Count).OrderBy(i => wanted[i]).ToArray();
                for (int k = 0; k < eo.Length; k++)
                    result[eo[k]] = wo[k];
                return result;
            }

            var used = new HashSet<int>();
            var pairs = from e in Enumerable.Range(0, existing.Count)
                        from w in Enumerable.Range(0, wanted.Count)
                        orderby Math.Abs(existing[e] - wanted[w]), e, w
                        select new { e, w };
            foreach (var p in pairs)
            {
                if (result[p.e] >= 0 || used.Contains(p.w))
                    continue;
                // Keep the order of the lines: a crossing pair would turn cells inside out.
                bool crosses = false;
                for (int i = 0; i < existing.Count && !crosses; i++)
                {
                    if (result[i] < 0) continue;
                    crosses = (existing[i] - existing[p.e]) * (wanted[result[i]] - wanted[p.w]) < 0;
                }
                if (crosses)
                    continue;
                result[p.e] = p.w;
                used.Add(p.w);
            }
            return result;
        }

        /// <summary>Index of the cell that holds <paramref name="at"/>, or -1 outside the wall.</summary>
        internal static int CurtainCellAt(IList<double> innerLines, double total, double at, double tol)
        {
            if (at < -tol || at > total + tol)
                return -1;
            int idx = 0;
            foreach (var line in innerLines.OrderBy(x => x))
            {
                if (at < line - tol)
                    return idx;
                idx++;
            }
            return idx;
        }

        internal static bool TryReadCell(Dictionary<string, object> obj, out int column, out int row)
        {
            column = row = -1;
            if (obj == null || !obj.TryGetValue("column", out var c) || !obj.TryGetValue("row", out var r) || c == null || r == null)
                return false;
            try
            {
                column = Convert.ToInt32(c);
                row = Convert.ToInt32(r);
            }
            catch
            {
                return false;
            }
            return column >= 0 && row >= 0;
        }

        private static List<double> ReadNumberList(Dictionary<string, object> obj, string name)
        {
            var list = new List<double>();
            if (obj != null && obj.TryGetValue(name, out var raw) && raw is IList<object> items)
                list.AddRange(items.Select(Convert.ToDouble));
            return list;
        }

        private static BimmuxException CurtainEx(string code, string message, string syncKey, string hint = null)
        {
            return new BimmuxException(
                code,
                message,
                hint: hint ?? "Column sizes must add up to the wall length and row sizes to its height; cells are numbered from 0 at the start of the wall curve and at its base.",
                retryable: false,
                syncKey: syncKey,
                field: "curtain",
                context: new Dictionary<string, object>(StringComparer.Ordinal));
        }

        private static void AddCurtainWarning(BimBuildContext b, string code, string syncKey, string message)
        {
            b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "curtain_wall",
                ["severity"] = "warning",
                ["code"] = code,
                ["sync_key"] = syncKey,
                ["message"] = message
            });
        }

        // ------------------------------------------------------------------
        // Grid of one wall
        // ------------------------------------------------------------------

        private sealed class CurtainFrame
        {
            public Wall Wall;
            public Curve Curve;
            public double BaseZ;
            public double Height;
            public double Length => Curve.Length;

            /// <summary>Distance from the start of the wall curve, ft.</summary>
            public double Along(XYZ p)
            {
                var flat = new XYZ(p.X, p.Y, Curve.GetEndPoint(0).Z);
                if (Curve is Line line)
                    return (flat - line.GetEndPoint(0)).DotProduct(line.Direction);
                var hit = Curve.Project(flat);
                return hit == null ? 0.0 : Curve.ComputeNormalizedParameter(hit.Parameter) * Curve.Length;
            }

            public XYZ PointAt(double along, double up)
            {
                var p = Curve.Evaluate(along / Curve.Length, true);
                return new XYZ(p.X, p.Y, BaseZ + up);
            }
        }

        private static CurtainFrame ReadCurtainFrame(Wall wall)
        {
            var curve = (wall?.Location as LocationCurve)?.Curve;
            if (curve == null || wall.CurtainGrid == null)
                return null;
            var level = wall.Document.GetElement(wall.LevelId) as Level;
            double baseZ = (level?.ProjectElevation ?? 0.0) + (wall.get_Parameter(BuiltInParameter.WALL_BASE_OFFSET)?.AsDouble() ?? 0.0);
            double height = wall.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.AsDouble() ?? 0.0;
            return new CurtainFrame { Wall = wall, Curve = curve, BaseZ = baseZ, Height = height };
        }

        private static double LinePosition(CurtainFrame f, CurtainGridLine line)
        {
            var mid = line.FullCurve.Evaluate(0.5, true);
            return line.IsUGridLine ? mid.Z - f.BaseZ : f.Along(mid);
        }

        private static List<(CurtainGridLine Line, double At)> GridLines(CurtainFrame f, bool horizontal)
        {
            var ids = horizontal ? f.Wall.CurtainGrid.GetUGridLineIds() : f.Wall.CurtainGrid.GetVGridLineIds();
            return ids.Select(id => f.Wall.Document.GetElement(id) as CurtainGridLine)
                .Where(l => l != null)
                .Select(l => (l, LinePosition(f, l)))
                .OrderBy(x => x.Item2)
                .ToList();
        }

        private static void SyncGridLines(BimBuildContext b, CurtainFrame f, bool horizontal, List<double> wantedFt, bool ownsTypeLines, string syncKey)
        {
            var present = GridLines(f, horizontal);
            if (!ownsTypeLines)
            {
                // Legacy offsets lists only add to what the wall type lays out itself.
                var typeDriven = present.Where(p => p.Line.Lock).Select(p => p.At).ToList();
                present = present.Where(p => !p.Line.Lock).ToList();
                wantedFt = wantedFt.Where(w => !typeDriven.Any(t => Math.Abs(t - w) < CurtainGridTolMm / 304.8)).ToList();
            }

            var match = MatchCurtainLines(present.Select(p => p.At).ToList(), wantedFt);
            var toAdd = new HashSet<int>(Enumerable.Range(0, wantedFt.Count));
            var moves = new List<(CurtainGridLine Line, double From, double To, int Wanted)>();
            for (int i = 0; i < present.Count; i++)
            {
                if (match[i] < 0)
                {
                    if (present[i].Line.Lock) present[i].Line.Lock = false;
                    b.Doc.Delete(present[i].Line.Id);
                    continue;
                }
                toAdd.Remove(match[i]);
                double to = wantedFt[match[i]];
                if (Math.Abs(to - present[i].At) > 1e-5)
                    moves.Add((present[i].Line, present[i].At, to, match[i]));
            }

            // Outermost first, so that a line never has to pass its neighbour.
            foreach (var m in moves.Where(m => m.To > m.From).OrderByDescending(m => m.From)
                         .Concat(moves.Where(m => m.To < m.From).OrderBy(m => m.From)))
            {
                try
                {
                    if (m.Line.Lock) m.Line.Lock = false;
                    ElementTransformUtils.MoveElement(b.Doc, m.Line.Id, horizontal
                        ? XYZ.BasisZ * (m.To - m.From)
                        : f.PointAt(m.To, 0) - f.PointAt(m.From, 0));
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException)
                {
                    // Lines of a curved wall can refuse to move: replace this one.
                    b.Doc.Delete(m.Line.Id);
                    toAdd.Add(m.Wanted);
                }
            }

            foreach (int w in toAdd.OrderBy(x => x))
            {
                try
                {
                    f.Wall.CurtainGrid.AddGridLine(horizontal, horizontal
                        ? f.PointAt(f.Length / 2.0, wantedFt[w])
                        : f.PointAt(wantedFt[w], f.Height / 2.0), false);
                }
                catch (Exception ex)
                {
                    AddCurtainWarning(b, "CURTAIN_GRID_LINE_FAILED", syncKey,
                        $"{(horizontal ? "Horizontal" : "Vertical")} grid line at {wantedFt[w] * 304.8:F1} mm was not added: {ex.Message}");
                }
            }
            b.Doc.Regenerate();

            var got = GridLines(f, horizontal).Select(x => x.At).ToList();
            foreach (double w in wantedFt)
            {
                if (!got.Any(g => Math.Abs(g - w) < CurtainGridTolMm / 304.8))
                {
                    AddCurtainWarning(b, "CURTAIN_GRID_DRIFT", syncKey,
                        $"{(horizontal ? "Horizontal" : "Vertical")} grid line should be at {w * 304.8:F1} mm; the wall has lines at {string.Join(", ", got.Select(g => (g * 304.8).ToString("F1")))} mm.");
                }
            }
        }

        internal static Dictionary<string, object> GetCurtainMullionParameters(Dictionary<string, object> el)
        {
            var spec = JsonCodec.FindObject(el, "curtain");
            return JsonCodec.FindObject(spec, "mullion_parameters");
        }

        internal static Dictionary<string, object> GetCurtainPanelParameters(Dictionary<string, object> el)
        {
            var spec = JsonCodec.FindObject(el, "curtain");
            return JsonCodec.FindObject(spec, "panel_parameters");
        }

        internal static Dictionary<string, Dictionary<string, object>> GetCurtainPanelParametersByType(Dictionary<string, object> el)
        {
            var spec = JsonCodec.FindObject(el, "curtain");
            var raw = JsonCodec.FindObject(spec, "panel_parameters_by_type");
            if (raw == null || raw.Count == 0)
                return null;

            var result = new Dictionary<string, Dictionary<string, object>>(StringComparer.Ordinal);
            foreach (var kv in raw)
            {
                if (!string.IsNullOrWhiteSpace(kv.Key) && kv.Value is Dictionary<string, object> map)
                    result[kv.Key] = map;
            }
            return result.Count > 0 ? result : null;
        }

        internal static bool HasAnyCurtainPanelParameters(Dictionary<string, object> el)
        {
            var common = GetCurtainPanelParameters(el);
            if (common != null && common.Count > 0)
                return true;
            var byType = GetCurtainPanelParametersByType(el);
            return byType != null && byType.Values.Any(m => m != null && m.Count > 0);
        }

        /// <summary>
        /// Pure-managed overlay computing effective instance parameters for one curtain panel:
        /// <c>curtain.panel_parameters</c> overlaid per parameter name by the matching entry of
        /// <c>curtain.panel_parameters_by_type</c> (matched exact, then case-insensitively on trimmed type name).
        /// </summary>
        internal static Dictionary<string, object> GetEffectiveCurtainPanelParameters(
            Dictionary<string, object> el,
            string panelTypeName)
        {
            var effective = new Dictionary<string, object>(StringComparer.Ordinal);
            var common = GetCurtainPanelParameters(el);
            if (common != null)
            {
                foreach (var kv in common)
                    effective[kv.Key] = kv.Value;
            }

            var byType = GetCurtainPanelParametersByType(el);
            if (byType != null && !string.IsNullOrWhiteSpace(panelTypeName))
            {
                string trimmed = panelTypeName.Trim();
                if (!byType.TryGetValue(trimmed, out var overlay))
                {
                    foreach (var kv in byType)
                    {
                        if (string.Equals(kv.Key.Trim(), trimmed, StringComparison.OrdinalIgnoreCase))
                        {
                            overlay = kv.Value;
                            break;
                        }
                    }
                }
                if (overlay != null)
                {
                    foreach (var kv in overlay)
                        effective[kv.Key] = kv.Value;
                }
            }

            return effective;
        }

        /// <summary>
        /// Pure-managed check returning any keys in <c>curtain.panel_parameters_by_type</c>
        /// that match no panel type present on the wall.
        /// </summary>
        internal static List<string> FindUnmatchedCurtainPanelParameterTypes(
            Dictionary<string, object> el,
            IEnumerable<string> presentPanelTypeNames)
        {
            var unmatched = new List<string>();
            var byType = GetCurtainPanelParametersByType(el);
            if (byType == null || byType.Count == 0)
                return unmatched;

            var present = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (presentPanelTypeNames != null)
            {
                foreach (var name in presentPanelTypeNames)
                {
                    if (!string.IsNullOrWhiteSpace(name))
                        present.Add(name.Trim());
                }
            }

            foreach (var key in byType.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
            {
                if (!present.Contains(key.Trim()))
                    unmatched.Add(key);
            }
            return unmatched;
        }

        /// <summary>
        /// Pure-managed collector mapping each curtain wall sync_key to the set of (column, row) cells
        /// claimed by own IR elements (doors, windows, or custom panels with host_sync_key + cell).
        /// </summary>
        internal static Dictionary<string, HashSet<(int Column, int Row)>> CollectCurtainInsertCellsByWall(
            IEnumerable<Dictionary<string, object>> elements)
        {
            var map = new Dictionary<string, HashSet<(int Column, int Row)>>(StringComparer.Ordinal);
            if (elements == null)
                return map;

            foreach (var el in elements)
            {
                if (el == null) continue;
                string hostKey = JsonCodec.GetString(el, "host_sync_key")?.Trim();
                if (string.IsNullOrEmpty(hostKey)) continue;
                var cellObj = JsonCodec.FindObject(el, "cell");
                if (!TryReadCell(cellObj, out int col, out int row)) continue;
                if (!map.TryGetValue(hostKey, out var set))
                {
                    set = new HashSet<(int Column, int Row)>();
                    map[hostKey] = set;
                }
                set.Add((col, row));
            }
            return map;
        }

        /// <summary>
        /// Pure-managed guard deciding whether a curtain panel must be skipped when applying
        /// wall-level <c>curtain.panel_parameters</c> or aggregating them on pull.
        /// Doors, windows, own tracked IR elements, and cells claimed by an IR insert keep their own parameters.
        /// </summary>
        internal static bool ShouldExcludeCurtainPanelFromWallParams(
            bool isDoorOrWindowCategory,
            bool isOwnTrackedIrElement,
            bool isCellClaimedByIrInsert)
        {
            return isDoorOrWindowCategory || isOwnTrackedIrElement || isCellClaimedByIrInsert;
        }

        /// <summary>
        /// Pure-managed enumerator of shared parameter binding requests implied by
        /// <c>curtain.mullion_parameters</c>, <c>curtain.panel_parameters</c>, and
        /// <c>curtain.panel_parameters_by_type</c> before a wall exists in Revit.
        /// </summary>
        internal static IEnumerable<(string Name, object Value, string CategoryKey)> EnumerateCurtainPartSharedParamRequests(
            Dictionary<string, object> el,
            bool hasBasicWallPanel = false)
        {
            var basicSet = hasBasicWallPanel ? new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "__any_basic__" } : null;
            return EnumerateCurtainPartSharedParamRequests(el, basicSet, defaultPanelTypeName: null, forceBasicForCommon: hasBasicWallPanel);
        }

        internal static IEnumerable<(string Name, object Value, string CategoryKey)> EnumerateCurtainPartSharedParamRequests(
            Dictionary<string, object> el,
            ISet<string> basicWallTypeNames,
            string defaultPanelTypeName = null,
            bool forceBasicForCommon = false)
        {
            var mullionParams = GetCurtainMullionParameters(el);
            if (mullionParams != null)
            {
                foreach (var kv in mullionParams)
                {
                    if (kv.Value != null)
                        yield return (kv.Key, kv.Value, "OST_CurtainWallMullions");
                }
            }

            if (!HasAnyCurtainPanelParameters(el))
                yield break;

            var candidateTypes = new List<string>();
            var seenTypes = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            void AddType(string name)
            {
                if (!string.IsNullOrWhiteSpace(name) && seenTypes.Add(name.Trim()))
                    candidateTypes.Add(name.Trim());
            }

            AddType(defaultPanelTypeName);
            var curtainSpec = JsonCodec.FindObject(el, "curtain");
            if (curtainSpec != null && curtainSpec.TryGetValue("panels", out var panelsRaw) && panelsRaw is IList<object> panelsList)
            {
                foreach (var item in panelsList.OfType<Dictionary<string, object>>())
                    AddType(JsonCodec.GetString(item, "type"));
            }
            var byType = GetCurtainPanelParametersByType(el);
            if (byType != null)
            {
                foreach (var key in byType.Keys.OrderBy(k => k, StringComparer.OrdinalIgnoreCase))
                    AddType(key);
            }

            bool yieldedNonBasicCommon = false;
            foreach (var pType in candidateTypes)
            {
                bool isBasic = basicWallTypeNames != null && basicWallTypeNames.Contains(pType);
                string catKey = isBasic ? "OST_Walls" : "OST_CurtainWallPanels";
                if (!isBasic)
                    yieldedNonBasicCommon = true;
                foreach (var kv in GetEffectiveCurtainPanelParameters(el, pType))
                {
                    if (kv.Value != null)
                        yield return (kv.Key, kv.Value, catKey);
                }
            }

            var commonParams = GetCurtainPanelParameters(el);
            if (commonParams != null && commonParams.Count > 0)
            {
                if (!yieldedNonBasicCommon)
                {
                    foreach (var kv in commonParams)
                    {
                        if (kv.Value != null)
                            yield return (kv.Key, kv.Value, "OST_CurtainWallPanels");
                    }
                }
                if (forceBasicForCommon)
                {
                    foreach (var kv in commonParams)
                    {
                        if (kv.Value != null)
                            yield return (kv.Key, kv.Value, "OST_Walls");
                    }
                }
            }
        }

        /// <summary>
        /// Pure-managed equality check for pulled parameter values (strings, bools, numbers, and unit objects).
        /// </summary>
        internal static bool PulledParamValuesEqual(object a, object b)
        {
            if (ReferenceEquals(a, b))
                return true;
            if (a == null || b == null)
                return false;

            if (a is string sa && b is string sb)
                return string.Equals(sa, sb, StringComparison.Ordinal);

            if (a is bool ba && b is bool bb)
                return ba == bb;

            if (IsNumericValue(a) && IsNumericValue(b))
            {
                double da = Convert.ToDouble(a, System.Globalization.CultureInfo.InvariantCulture);
                double db = Convert.ToDouble(b, System.Globalization.CultureInfo.InvariantCulture);
                return Math.Abs(da - db) <= 1e-6;
            }

            if (a is Dictionary<string, object> dictA && b is Dictionary<string, object> dictB)
            {
                if (dictA.Count != dictB.Count)
                    return false;
                foreach (var kv in dictA)
                {
                    if (!dictB.TryGetValue(kv.Key, out var bv) || !PulledParamValuesEqual(kv.Value, bv))
                        return false;
                }
                return true;
            }

            return Equals(a, b);
        }

        private static bool IsNumericValue(object v) =>
            v is int || v is long || v is short || v is byte || v is sbyte ||
            v is uint || v is ulong || v is ushort || v is double || v is float || v is decimal;

        /// <summary>
        /// Pure-managed intersection returning only parameters present with equal values across every part.
        /// Returns null when <paramref name="perPartParams"/> is empty or no parameter is uniform.
        /// </summary>
        internal static Dictionary<string, object> IntersectUniformParameters(
            IReadOnlyList<Dictionary<string, object>> perPartParams)
        {
            if (perPartParams == null || perPartParams.Count == 0)
                return null;

            var first = perPartParams[0];
            if (first == null || first.Count == 0)
                return null;

            var uniform = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (var kv in first)
            {
                if (kv.Value == null)
                    continue;
                bool allEqual = true;
                for (int i = 1; i < perPartParams.Count; i++)
                {
                    var other = perPartParams[i];
                    if (other == null || !other.TryGetValue(kv.Key, out var otherVal) || !PulledParamValuesEqual(kv.Value, otherVal))
                    {
                        allEqual = false;
                        break;
                    }
                }
                if (allEqual)
                    uniform[kv.Key] = kv.Value;
            }

            return uniform.Count > 0 ? uniform : null;
        }

        /// <summary>
        /// Pure-managed pull splitter for curtain panels:
        /// parameters uniform over all panels go to <c>Common</c> (<c>panel_parameters</c>);
        /// parameters uniform only within a single panel type go to <c>ByType</c> (<c>panel_parameters_by_type</c>).
        /// </summary>
        internal static (Dictionary<string, object> Common, Dictionary<string, Dictionary<string, object>> ByType)
            SplitUniformCurtainPanelParameters(
                IReadOnlyList<(string TypeName, Dictionary<string, object> Parameters)> panels)
        {
            if (panels == null || panels.Count == 0)
                return (null, null);

            var common = IntersectUniformParameters(panels.Select(p => p.Parameters).ToList());

            var groups = new Dictionary<string, List<Dictionary<string, object>>>(StringComparer.Ordinal);
            foreach (var (typeName, paramMap) in panels)
            {
                if (string.IsNullOrWhiteSpace(typeName))
                    continue;
                string key = typeName.Trim();
                if (!groups.TryGetValue(key, out var list))
                {
                    list = new List<Dictionary<string, object>>();
                    groups[key] = list;
                }
                list.Add(paramMap);
            }

            Dictionary<string, Dictionary<string, object>> byType = null;
            if (groups.Count > 0)
            {
                foreach (var typeName in groups.Keys.OrderBy(k => k, StringComparer.Ordinal))
                {
                    var uniform = IntersectUniformParameters(groups[typeName]);
                    if (uniform == null || uniform.Count == 0)
                        continue;

                    var specific = new Dictionary<string, object>(StringComparer.Ordinal);
                    foreach (var kv in uniform)
                    {
                        if (common != null && common.TryGetValue(kv.Key, out var commonVal) && PulledParamValuesEqual(commonVal, kv.Value))
                            continue;
                        specific[kv.Key] = kv.Value;
                    }
                    if (specific.Count > 0)
                    {
                        byType ??= new Dictionary<string, Dictionary<string, object>>(StringComparer.Ordinal);
                        byType[typeName] = specific;
                    }
                }
            }

            return (common, byType);
        }

        internal static bool HasCurtainSpec(Dictionary<string, object> el)
        {
            return JsonCodec.FindObject(el, "curtain") != null
                || ReadNumberList(el, "curtain_u_offsets").Count > 0
                || ReadNumberList(el, "curtain_v_offsets").Count > 0;
        }

        /// <summary>Brings the grid, panels and mullions of a curtain wall to what the IR says, in place.</summary>
        private static void SyncCurtainWall(BimBuildContext b, Wall wall, Dictionary<string, object> el, string syncKey)
        {
            b.Doc.Regenerate();
            var f = ReadCurtainFrame(wall);
            if (f == null)
            {
                AddCurtainWarning(b, "CURTAIN_GRID_MISSING", syncKey,
                    $"Wall type '{wall.WallType?.Name}' has no curtain grid; choose a curtain wall type.");
                return;
            }

            var spec = JsonCodec.FindObject(el, "curtain");
            if (spec == null)
            {
                double edge = 0.05;
                SyncGridLines(b, f, true, ReadNumberList(el, "curtain_u_offsets").Select(b.Ctx.ToFeet).Where(u => u > edge && u < f.Height - edge).ToList(), false, syncKey);
                SyncGridLines(b, f, false, ReadNumberList(el, "curtain_v_offsets").Select(b.Ctx.ToFeet).Where(v => v > edge && v < f.Length - edge).ToList(), false, syncKey);
                return;
            }

            bool hasColumns = spec.TryGetValue("columns", out var colRaw) && colRaw != null;
            bool hasRows = spec.TryGetValue("rows", out var rowRaw) && rowRaw != null;
            bool hasPanels = CurtainFidelityHelper.ShouldSyncCellPanels(spec);
            bool hasRemoved = spec.TryGetValue("remove_mullions", out var remRaw) && remRaw != null;
            bool hasMullionTypes = spec.TryGetValue("mullion_types", out var mtRaw) && mtRaw != null;
            bool hasRemovedGrid = (spec.TryGetValue("removed_grid_segments", out var rgsRaw) && rgsRaw != null)
                || (spec.TryGetValue("merged_cells", out var mcRaw) && mcRaw != null);
            bool hasMullionJoins = spec.TryGetValue("mullion_joins", out var mjRaw) && mjRaw != null;

            List<double> Lines(string axis, double totalFt) =>
                CurtainLinePositionsMm(ReadNumberList(spec, axis).Select(x => b.Ctx.ToFeet(x) * 304.8).ToList(), totalFt * 304.8, axis, syncKey)
                    .Select(mm => mm / 304.8).ToList();
            if (hasColumns)
                SyncGridLines(b, f, false, Lines("columns", f.Length), true, syncKey);
            if (hasRows)
                SyncGridLines(b, f, true, Lines("rows", f.Height), true, syncKey);

            // Remove/restore interior grid segments BEFORE panels and mullions so merged cells form first.
            if (hasColumns || hasRows || hasRemovedGrid)
                SyncRemovedGridSegments(b, f, spec, syncKey);

            // Only override cell panels when `curtain.panels` is explicitly supplied; omitting it preserves existing panels on update.
            if (hasPanels)
                SyncCellPanels(b, f, spec, syncKey);
            if (hasColumns || hasRows || hasRemoved || hasRemovedGrid)
                SyncRemovedMullions(b, f, spec, syncKey);
            if (hasColumns || hasRows || hasMullionTypes)
                SyncMullionTypes(b, f, spec, hasMullionTypes, syncKey);
            if (hasMullionJoins)
                SyncMullionJoins(b, f, spec, syncKey);
        }

        // ------------------------------------------------------------------
        // Curtain mullions & panels parameter application
        // ------------------------------------------------------------------

        internal static List<Element> GetCurtainWallMullionElements(Wall wall)
        {
            var result = new List<Element>();
            if (wall?.CurtainGrid == null)
                return result;
            var doc = wall.Document;
            var seen = new HashSet<long>();
            foreach (var id in wall.CurtainGrid.GetMullionIds())
            {
                var elem = doc.GetElement(id);
                if (elem != null && elem.IsValidObject && seen.Add(elem.Id.Value))
                    result.Add(elem);
            }
            return result;
        }

        private static Element ResolveCurtainPanelElement(Document doc, Element rawElem)
        {
            if (rawElem == null || !rawElem.IsValidObject)
                return null;
            if (rawElem is Panel panel)
            {
                try
                {
                    var hostPanelId = panel.FindHostPanel();
                    if (hostPanelId != null && hostPanelId != ElementId.InvalidElementId)
                    {
                        var hostPanel = doc.GetElement(hostPanelId);
                        if (hostPanel != null && hostPanel.IsValidObject)
                            return hostPanel;
                    }
                }
                catch { }
            }
            return rawElem;
        }

        private static bool IsOwnTrackedCurtainPart(Element elem, string wallSyncKey)
        {
            var tr = ElementTracker.TryRead(elem);
            if (tr == null || string.IsNullOrEmpty(tr.SyncKey))
                return false;
            return string.IsNullOrEmpty(wallSyncKey) || !string.Equals(tr.SyncKey, wallSyncKey, StringComparison.Ordinal);
        }

        /// <summary>
        /// Returns all panel elements of a curtain wall (including basic walls embedded in cells)
        /// excluding doors, windows, own tracked IR elements, and cells claimed by IR inserts.
        /// </summary>
        internal static List<Element> GetCurtainWallPanelsExcludingOwn(
            Wall wall,
            string wallSyncKey,
            HashSet<(int Column, int Row)> claimedCells = null)
        {
            var result = new List<Element>();
            if (wall?.CurtainGrid == null)
                return result;

            var doc = wall.Document;
            HashSet<long> claimedPanelIds = null;
            if (claimedCells != null && claimedCells.Count > 0)
            {
                var f = ReadCurtainFrame(wall);
                if (f != null)
                {
                    claimedPanelIds = new HashSet<long>();
                    foreach (var cell in ReadCells(f))
                    {
                        if (cell.Filling != null && claimedCells.Contains((cell.Column, cell.Row)))
                            claimedPanelIds.Add(cell.Filling.Id.Value);
                    }
                }
            }

            var seen = new HashSet<long>();
            foreach (var id in wall.CurtainGrid.GetPanelIds())
            {
                var rawElem = doc.GetElement(id);
                var elem = ResolveCurtainPanelElement(doc, rawElem);
                if (elem == null || !elem.IsValidObject)
                    continue;

                bool isDoorOrWindow = IsCurtainInsert(elem) || (rawElem != elem && IsCurtainInsert(rawElem));
                bool isOwnTracked = IsOwnTrackedCurtainPart(elem, wallSyncKey)
                    || (rawElem != elem && IsOwnTrackedCurtainPart(rawElem, wallSyncKey));
                bool isClaimedCell = claimedPanelIds != null
                    && (claimedPanelIds.Contains(id.Value) || claimedPanelIds.Contains(elem.Id.Value));

                if (ShouldExcludeCurtainPanelFromWallParams(isDoorOrWindow, isOwnTracked, isClaimedCell))
                    continue;

                if (seen.Add(elem.Id.Value))
                    result.Add(elem);
            }
            return result;
        }

        internal static string GetCurtainPanelTypeName(Element panel)
        {
            if (panel == null || !panel.IsValidObject)
                return null;
            if (panel is Wall wall)
                return wall.WallType?.Name;
            if (panel is FamilyInstance fi && fi.Symbol != null)
                return fi.Symbol.Name;
            var tid = panel.GetTypeId();
            if (tid != null && tid != ElementId.InvalidElementId)
                return (panel.Document?.GetElement(tid) as ElementType)?.Name;
            return null;
        }

        internal static void ApplyCurtainPartParameters(BimBuildContext b, Wall wall, Dictionary<string, object> el, string syncKey)
        {
            if (b == null || wall?.CurtainGrid == null || el == null)
                return;

            var mullionParams = GetCurtainMullionParameters(el);
            bool hasMullionParams = mullionParams != null && mullionParams.Count > 0;
            bool hasPanelParams = HasAnyCurtainPanelParameters(el);
            bool hasByTypeKeys = GetCurtainPanelParametersByType(el) != null;
            if (!hasMullionParams && !hasPanelParams && !hasByTypeKeys)
                return;

            if (hasMullionParams)
            {
                string mullionKey = string.IsNullOrEmpty(syncKey) ? "#mullions" : syncKey + "#mullions";
                foreach (var mullion in GetCurtainWallMullionElements(wall))
                {
                    foreach (var kv in mullionParams)
                        TrySetParameter(b, mullion, kv.Key, kv.Value, mullionKey, isInstance: true);
                }
            }

            if (hasPanelParams || hasByTypeKeys)
            {
                string panelKey = string.IsNullOrEmpty(syncKey) ? "#panels" : syncKey + "#panels";
                HashSet<(int Column, int Row)> claimedCells = null;
                if (!string.IsNullOrEmpty(syncKey))
                    b.CurtainInsertCellsByWall.TryGetValue(syncKey, out claimedCells);

                var panels = GetCurtainWallPanelsExcludingOwn(wall, syncKey, claimedCells);
                var presentTypeNames = new List<string>(panels.Count);
                foreach (var panel in panels)
                {
                    string pTypeName = GetCurtainPanelTypeName(panel);
                    if (!string.IsNullOrWhiteSpace(pTypeName))
                        presentTypeNames.Add(pTypeName);
                    var effective = GetEffectiveCurtainPanelParameters(el, pTypeName);
                    foreach (var kv in effective)
                        TrySetParameter(b, panel, kv.Key, kv.Value, panelKey, isInstance: true);
                }

                foreach (var unmatched in FindUnmatchedCurtainPanelParameterTypes(el, presentTypeNames))
                    b.UnmatchedCurtainPanelTypes.Record(unmatched, syncKey);
            }
        }
    }
}
