using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// <c>apply --colors</c>: shows <c>annotations[].color_rgb</c> as graphic overrides in one view and takes the color
    /// off again when the annotation is gone (ARC-212).
    /// </summary>
    internal static partial class BimBuilder
    {
        /// <summary>
        /// Severity order shared with <c>severity_rank</c> in <c>crates/bimmux-ir/src/annotations.rs</c>.
        /// </summary>
        internal static int AnnotationSeverityRank(string label)
        {
            switch ((label ?? string.Empty).Trim().ToLowerInvariant())
            {
                case "critical":
                case "fatal":
                case "error":
                case "fail":
                    return 4;
                case "warn":
                case "warning":
                    return 3;
                case "info":
                case "notice":
                    return 2;
                case "ok":
                case "pass":
                    return 1;
                default:
                    return 0;
            }
        }

        /// <summary>Rank of one annotation: a known <c>severity</c> wins, else <c>status</c> decides.</summary>
        internal static int AnnotationSeverityRank(Dictionary<string, object> annotation)
        {
            int bySeverity = AnnotationSeverityRank(annotation != null && annotation.TryGetValue("severity", out var sev) ? sev as string : null);
            if (bySeverity > 0)
                return bySeverity;
            return AnnotationSeverityRank(annotation != null && annotation.TryGetValue("status", out var st) ? st as string : null);
        }

        /// <summary>
        /// Color of the most severe annotation that has a valid <c>color_rgb</c>, the first one on ties.
        /// Channels are rounded and clamped to 0..255. Returns null when no annotation has a usable color.
        /// </summary>
        internal static (byte R, byte G, byte B)? ResolveWinningAnnotationColor(Dictionary<string, object> el)
        {
            if (el == null || !el.TryGetValue("annotations", out var aObj) || !(aObj is IList<object> annList))
                return null;

            (byte R, byte G, byte B)? best = null;
            int bestRank = -1;
            foreach (var item in annList)
            {
                if (!(item is Dictionary<string, object> ann) ||
                    !ann.TryGetValue("color_rgb", out var cObj) ||
                    !(cObj is IList<object> rgb) ||
                    rgb.Count != 3)
                {
                    continue;
                }
                int rank = AnnotationSeverityRank(ann);
                if (rank <= bestRank)
                    continue;
                if (TryColorChannel(rgb[0], out byte r) && TryColorChannel(rgb[1], out byte g) && TryColorChannel(rgb[2], out byte b))
                {
                    best = (r, g, b);
                    bestRank = rank;
                }
            }
            return best;
        }

        private static bool TryColorChannel(object raw, out byte channel)
        {
            channel = 0;
            double v;
            switch (raw)
            {
                case string s:
                    if (!double.TryParse(s, NumberStyles.Float, CultureInfo.InvariantCulture, out v))
                        return false;
                    break;
                case byte _:
                case short _:
                case int _:
                case long _:
                case ulong _:
                case float _:
                case double _:
                case decimal _:
                    v = Convert.ToDouble(raw, CultureInfo.InvariantCulture);
                    break;
                default:
                    return false;
            }
            if (double.IsNaN(v))
                return false;
            channel = (byte)Math.Round(Math.Max(0.0, Math.Min(255.0, v)));
            return true;
        }

        /// <summary>
        /// Ids colored by an earlier apply that must lose the color now: no annotation color any more
        /// (<paramref name="keepIds"/>) and inside the part of the model this apply speaks for.
        /// </summary>
        internal static List<long> ComputeStaleColoredIds(
            IEnumerable<long> previouslyColored,
            ICollection<long> keepIds,
            Func<long, bool> isInScope)
        {
            return (previouslyColored ?? Enumerable.Empty<long>())
                .Distinct()
                .Where(id => !keepIds.Contains(id) && isInScope(id))
                .OrderBy(id => id)
                .ToList();
        }

        /// <summary>
        /// True when an element colored earlier belongs to this apply. With <c>--only</c> just the filtered elements and
        /// those matching a pattern do; without it, everything of the source.
        /// </summary>
        internal static bool IsInColorScope(string syncKey, ICollection<string> irKeys, IList<string> onlyPatterns)
        {
            if (onlyPatterns == null || onlyPatterns.Count == 0)
                return true;
            if (string.IsNullOrEmpty(syncKey))
                return false;
            return irKeys.Contains(syncKey) || SyncEngine.MatchesAnySyncKeyGlob(syncKey, onlyPatterns);
        }

        private static bool HasColor(Color current, Color wanted) =>
            current != null && current.IsValid &&
            current.Red == wanted.Red && current.Green == wanted.Green && current.Blue == wanted.Blue;

        /// <summary>
        /// True when the view does not show the element in this color yet. A repeated <c>apply --colors</c> with the same
        /// colors therefore stays a no-op.
        /// </summary>
        internal static bool NeedsAnnotationColor(BimBuildContext b, Element elem, (byte R, byte G, byte B) rgb)
        {
            var view = b.GetColorOverrideView();
            if (view == null || elem == null || !elem.IsValidObject)
                return false;

            var ogs = view.GetElementOverrides(elem.Id);
            var color = new Color(rgb.R, rgb.G, rgb.B);
            if (!HasColor(ogs.ProjectionLineColor, color) ||
                !HasColor(ogs.SurfaceForegroundPatternColor, color) ||
                !HasColor(ogs.CutForegroundPatternColor, color))
            {
                return true;
            }
            var solidId = b.GetSolidFillPatternId();
            return !ogs.IsSurfaceForegroundPatternVisible
                || !ogs.IsCutForegroundPatternVisible
                || (solidId != ElementId.InvalidElementId &&
                    (ogs.SurfaceForegroundPatternId != solidId || ogs.CutForegroundPatternId != solidId));
        }

        /// <summary>Colors one element. Halftone, transparency and line weights set by the user stay as they are.</summary>
        private static void ApplyAnnotationColor(BimBuildContext b, Element elem, Dictionary<string, object> el, string syncKey)
        {
            var rgb = ResolveWinningAnnotationColor(el);
            if (rgb == null)
                return;
            var view = b.GetColorOverrideView();
            if (view == null)
                return;

            try
            {
                var color = new Color(rgb.Value.R, rgb.Value.G, rgb.Value.B);
                var ogs = new OverrideGraphicSettings(view.GetElementOverrides(elem.Id));
                ogs.SetProjectionLineColor(color);
                ogs.SetSurfaceForegroundPatternColor(color);
                ogs.SetSurfaceForegroundPatternVisible(true);
                ogs.SetCutForegroundPatternColor(color);
                ogs.SetCutForegroundPatternVisible(true);
                var solidId = b.GetSolidFillPatternId();
                if (solidId != ElementId.InvalidElementId)
                {
                    ogs.SetSurfaceForegroundPatternId(solidId);
                    ogs.SetCutForegroundPatternId(solidId);
                }
                view.SetElementOverrides(elem.Id, ogs);
                b.ColoredElementIds.Add(elem.Id.Value);
            }
            catch (Exception ex)
            {
                b.Warnings.Add(ColorWarning(
                    "COLOR_OVERRIDE_FAILED",
                    $"Failed coloring element {elem.Id.Value} in view '{view.Name}': {ex.Message}",
                    syncKey));
            }
        }

        /// <summary>
        /// Pure-managed guard around view ExtensibleStorage writes so a non-editable workshared view emits a
        /// structured warning instead of rolling back the entire apply batch.
        /// </summary>
        internal static bool TryRunViewColorStorageWrite(
            string viewName,
            Action writeAction,
            List<Dictionary<string, object>> warnings)
        {
            try
            {
                writeAction?.Invoke();
                return true;
            }
            catch (Exception ex)
            {
                warnings?.Add(ColorWarning(
                    "VIEW_COLOR_STORAGE_WRITE_FAILED",
                    $"Could not update bimmux color tracking metadata on view '{viewName ?? string.Empty}' (e.g. workshared view cannot be edited): {ex.Message}"));
                return false;
            }
        }

        /// <summary>
        /// Updates the list of colored elements kept on the view and, in the last part of an apply, takes the color off
        /// elements that no longer have one. Writes to the view only when something changed.
        /// </summary>
        internal static void FinishAnnotationColors(
            BimBuildContext b,
            string sourceId,
            IEnumerable<Dictionary<string, object>> irElements,
            ICollection<string> irKeys,
            IList<string> onlyPatterns,
            IDictionary<long, string> syncKeyByElementId,
            bool lastPart)
        {
            var view = b.GetColorOverrideView();
            if (view == null)
                return;

            try
            {
                var previous = ElementTracker.ReadColoredElementIds(view, sourceId);
                var next = new HashSet<long>(previous);
                next.UnionWith(b.ColoredElementIds);

                if (lastPart)
                {
                    // Elements of earlier parts are not in ColoredElementIds, so take the wanted ones from the whole IR.
                    var keep = new HashSet<long>(b.ColoredElementIds);
                    foreach (var el in irElements)
                    {
                        if (ResolveWinningAnnotationColor(el) != null &&
                            b.ElementsBySyncKey.TryGetValue(JsonCodec.GetString(el, "sync_key", string.Empty) ?? string.Empty, out var kept) &&
                            kept != null && kept.IsValidObject)
                        {
                            keep.Add(kept.Id.Value);
                        }
                    }

                    string KeyOf(long id) => syncKeyByElementId.TryGetValue(id, out var sk) ? sk : null;
                    foreach (var id in ComputeStaleColoredIds(previous, keep, id => IsInColorScope(KeyOf(id), irKeys, onlyPatterns)))
                    {
                        if (ClearAnnotationColor(b, view, new ElementId(id), KeyOf(id)))
                            next.Remove(id);
                    }
                }

                next.RemoveWhere(id => b.Doc.GetElement(new ElementId(id)) == null);
                if (!next.SetEquals(previous))
                {
                    TryRunViewColorStorageWrite(
                        view.Name,
                        () => ElementTracker.WriteColoredElementIds(view, sourceId, next),
                        b.Warnings);
                }
            }
            catch (Exception ex)
            {
                b.Warnings.Add(ColorWarning(
                    "COLOR_FINISH_FAILED",
                    $"Failed finalizing annotation colors in view '{view.Name}': {ex.Message}"));
            }
        }

        private static bool ClearAnnotationColor(BimBuildContext b, View view, ElementId id, string syncKey)
        {
            if (b.Doc.GetElement(id) == null)
                return true;
            try
            {
                var ogs = new OverrideGraphicSettings(view.GetElementOverrides(id));
                ogs.SetProjectionLineColor(Color.InvalidColorValue);
                ogs.SetSurfaceForegroundPatternColor(Color.InvalidColorValue);
                ogs.SetSurfaceForegroundPatternId(ElementId.InvalidElementId);
                ogs.SetCutForegroundPatternColor(Color.InvalidColorValue);
                ogs.SetCutForegroundPatternId(ElementId.InvalidElementId);
                view.SetElementOverrides(id, ogs);
                return true;
            }
            catch (Exception ex)
            {
                b.Warnings.Add(ColorWarning(
                    "COLOR_OVERRIDE_FAILED",
                    $"Failed clearing the color of element {id.Value} in view '{view.Name}': {ex.Message}",
                    syncKey));
                return false;
            }
        }

        internal static Dictionary<string, object> ColorWarning(string code, string message, string syncKey = null)
        {
            var warning = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["source"] = "color_applier",
                ["severity"] = "warning",
                ["code"] = code,
                ["message"] = message
            };
            if (!string.IsNullOrEmpty(syncKey))
                warning["sync_key"] = syncKey;
            return warning;
        }
    }
}
