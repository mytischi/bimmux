using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Void cuts in Tier-2 families. A Revit <c>GeomCombination</c> has a single material, so one void may only be
    /// combined with solids of the same material; every further material gets its own copy of the void (ARC-127).
    /// </summary>
    internal static partial class BimBuilder
    {
        /// <summary>Marks a queued copy of a void form that cuts the targets of one more material.</summary>
        internal const string VoidMaterialCopyKey = "_void_material_copy";

        internal sealed class VoidCutOutcome
        {
            public GeomCombination Result;
            public List<string> CutFormIds = new List<string>();
            public List<List<string>> RemainingGroups = new List<List<string>>();

            public void RegisterResult(Dictionary<string, CombinableElement> formsById)
            {
                if (Result == null || !Result.IsValidObject)
                    return;
                foreach (var id in CutFormIds)
                    formsById[id] = Result;
            }
        }

        /// <summary>
        /// Groups cut target form ids by material key, keeping the order in which materials first appear.
        /// </summary>
        internal static List<List<string>> GroupVoidTargetsByMaterial(
            IEnumerable<string> targetFormIds,
            IDictionary<string, string> materialKeyByFormId)
        {
            var groups = new List<List<string>>();
            var indexByMaterial = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase);
            foreach (var id in targetFormIds ?? Enumerable.Empty<string>())
            {
                string mat = materialKeyByFormId != null && materialKeyByFormId.TryGetValue(id, out var mk) ? (mk ?? string.Empty) : string.Empty;
                if (!indexByMaterial.TryGetValue(mat, out int idx))
                {
                    idx = groups.Count;
                    indexByMaterial[mat] = idx;
                    groups.Add(new List<string>());
                }
                groups[idx].Add(id);
            }
            return groups;
        }

        /// <summary>Copies of a void form definition, one per remaining material group, each with explicit targets.</summary>
        internal static List<Dictionary<string, object>> SplitVoidForRemainingMaterials(
            Dictionary<string, object> voidForm,
            List<List<string>> remainingGroups)
        {
            var copies = new List<Dictionary<string, object>>();
            foreach (var group in remainingGroups ?? new List<List<string>>())
            {
                copies.Add(new Dictionary<string, object>(voidForm, StringComparer.Ordinal)
                {
                    ["cuts_form_ids"] = group.Cast<object>().ToList(),
                    [VoidMaterialCopyKey] = true
                });
            }
            return copies;
        }

        /// <summary>
        /// True when a void of this family may cut solids of more than one material. Such families were merged into one
        /// material by older compilers, so their definition hash is versioned separately.
        /// </summary>
        internal static bool HasVoidAcrossMaterials(Dictionary<string, object> def)
        {
            var parametric = JsonCodec.GetObject(def, "parametric");
            if (parametric == null || !parametric.TryGetValue("forms", out var fObj) || !(fObj is IList<object> raw))
                return false;

            var matById = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            foreach (var form in raw.OfType<Dictionary<string, object>>())
            {
                string id = JsonCodec.GetString(form, "id", "form") ?? "form";
                if (!JsonCodec.GetBool(form, "is_void", false))
                {
                    matById[id] = FormMaterialKey(JsonCodec.GetString(form, "material_param"), JsonCodec.GetString(form, "material"));
                    continue;
                }
                IEnumerable<string> targets = form.TryGetValue("cuts_form_ids", out var cObj) && cObj is IList<object> cuts && cuts.Count > 0
                    ? cuts.Select(c => Convert.ToString(c)?.Trim()).Where(c => !string.IsNullOrEmpty(c) && matById.ContainsKey(c))
                    : matById.Keys;
                if (GroupVoidTargetsByMaterial(targets.ToList(), matById).Count > 1)
                    return true;
            }
            return false;
        }

        internal static string FormMaterialKey(string materialParam, string fixedMaterial) =>
            !string.IsNullOrWhiteSpace(materialParam) ? "param:" + materialParam : (fixedMaterial ?? string.Empty);

        /// <summary>
        /// Combines a void with its targets of the first material (listed in <c>cuts_form_ids</c>, otherwise every earlier
        /// solid whose bounding box overlaps the void) and returns the target groups of the other materials.
        /// </summary>
        private static VoidCutOutcome CombineVoidWithTargets(
            Document famDoc,
            Dictionary<string, object> voidForm,
            CombinableElement voidElement,
            Dictionary<string, CombinableElement> formsById,
            Dictionary<string, string> materialKeyByFormId)
        {
            var outcome = new VoidCutOutcome();
            var targetIds = new List<string>();
            if (voidForm.TryGetValue("cuts_form_ids", out var cutsObj) && cutsObj is IList<object> cuts && cuts.Count > 0)
            {
                foreach (var raw in cuts)
                {
                    string id = Convert.ToString(raw)?.Trim();
                    if (!string.IsNullOrEmpty(id) && formsById.TryGetValue(id, out var ce) && ce != null && ce.IsValidObject)
                        targetIds.Add(id);
                }
            }
            else
            {
                var vBb = voidElement.get_BoundingBox(null);
                foreach (var kv in formsById)
                {
                    if (vBb == null || kv.Value == null || !kv.Value.IsValidObject)
                        continue;
                    var sBb = kv.Value.get_BoundingBox(null);
                    if (sBb != null &&
                        sBb.Min.X < vBb.Max.X && sBb.Max.X > vBb.Min.X &&
                        sBb.Min.Y < vBb.Max.Y && sBb.Max.Y > vBb.Min.Y &&
                        sBb.Min.Z < vBb.Max.Z && sBb.Max.Z > vBb.Min.Z)
                    {
                        targetIds.Add(kv.Key);
                    }
                }
            }

            var groups = GroupVoidTargetsByMaterial(targetIds, materialKeyByFormId);
            if (groups.Count == 0)
                return outcome;

            var seen = new HashSet<long>();
            var toCombine = new CombinableElementArray();
            foreach (var id in groups[0])
            {
                if (seen.Add(formsById[id].Id.Value))
                    toCombine.Append(formsById[id]);
            }
            // Forms that already share one of these combinations move to the new one together with it.
            outcome.CutFormIds = formsById.Where(kv => kv.Value != null && kv.Value.IsValidObject && seen.Contains(kv.Value.Id.Value))
                .Select(kv => kv.Key).ToList();
            toCombine.Append(voidElement);
            outcome.Result = famDoc.CombineElements(toCombine);
            famDoc.Regenerate();
            outcome.RemainingGroups = groups.Skip(1).ToList();
            return outcome;
        }
    }
}
