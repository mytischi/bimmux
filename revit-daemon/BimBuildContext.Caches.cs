using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    internal sealed partial class BimBuildContext
    {
        private Dictionary<long, List<ElementId>> _managedWallSweepsByHostId;
        private List<ElementType> _wallSweepTypes;
        private List<ElementType> _wallRevealTypes;
        private Dictionary<string, List<ElementId>> _bimmuxRoofRefPlanesByName;

        /// <summary>
        /// Clears lazily populated sweep/reference-plane caches after a per-element rollback
        /// so undone deletes or creates cannot leave stale entries.
        /// </summary>
        private void ForgetExtendedCaches()
        {
            _managedWallSweepsByHostId = null;
            _wallSweepTypes = null;
            _wallRevealTypes = null;
            _bimmuxRoofRefPlanesByName = null;
        }

        public List<ElementId> GetManagedWallSweepIds(ElementId hostWallId)
        {
            if (hostWallId == null || hostWallId == ElementId.InvalidElementId)
                return new List<ElementId>();

            EnsureManagedWallSweepCache();
            if (!_managedWallSweepsByHostId.TryGetValue(hostWallId.Value, out var ids) || ids.Count == 0)
                return new List<ElementId>();

            var live = new List<ElementId>(ids.Count);
            for (int i = 0; i < ids.Count; i++)
            {
                var id = ids[i];
                if (id != null && Doc.GetElement(id) is WallSweep ws && ws.IsValidObject)
                    live.Add(id);
            }
            if (live.Count != ids.Count)
                _managedWallSweepsByHostId[hostWallId.Value] = new List<ElementId>(live);
            return live;
        }

        public void RemoveManagedWallSweepIds(ElementId hostWallId, IEnumerable<ElementId> deletedIds)
        {
            if (_managedWallSweepsByHostId == null || hostWallId == null || deletedIds == null)
                return;

            var deletedSet = new HashSet<long>(deletedIds.Where(id => id != null).Select(id => id.Value));
            if (deletedSet.Count == 0)
                return;

            if (_managedWallSweepsByHostId.TryGetValue(hostWallId.Value, out var list))
                list.RemoveAll(id => id == null || deletedSet.Contains(id.Value));
        }

        public void RecordManagedWallSweep(ElementId hostWallId, ElementId sweepId)
        {
            if (_managedWallSweepsByHostId == null || hostWallId == null || sweepId == null || sweepId == ElementId.InvalidElementId)
                return;

            if (!_managedWallSweepsByHostId.TryGetValue(hostWallId.Value, out var list))
            {
                list = new List<ElementId>();
                _managedWallSweepsByHostId[hostWallId.Value] = list;
            }
            if (!list.Any(id => id != null && id.Value == sweepId.Value))
                list.Add(sweepId);
        }

        public void InvalidateManagedWallSweepCache()
        {
            _managedWallSweepsByHostId = null;
        }

        private void EnsureManagedWallSweepCache()
        {
            if (_managedWallSweepsByHostId != null)
                return;

            var map = new Dictionary<long, List<ElementId>>();
            foreach (var ws in new FilteredElementCollector(Doc).OfClass(typeof(WallSweep)).Cast<WallSweep>())
            {
                try
                {
                    var comments = ws.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS)?.AsString();
                    if (string.IsNullOrEmpty(comments) ||
                        !comments.StartsWith(WallSweepHelper.SweepTagPrefix, StringComparison.Ordinal))
                        continue;

                    var hosts = ws.GetHostIds();
                    if (hosts == null)
                        continue;

                    foreach (var hostId in hosts)
                    {
                        if (hostId == null || hostId == ElementId.InvalidElementId)
                            continue;
                        if (!map.TryGetValue(hostId.Value, out var list))
                        {
                            list = new List<ElementId>();
                            map[hostId.Value] = list;
                        }
                        list.Add(ws.Id);
                    }
                }
                catch { }
            }
            _managedWallSweepsByHostId = map;
        }

        public List<ElementType> GetWallSweepTypes(bool isReveal)
        {
            var cached = isReveal ? _wallRevealTypes : _wallSweepTypes;
            if (cached == null)
            {
                BuiltInCategory cat = isReveal ? BuiltInCategory.OST_Reveals : BuiltInCategory.OST_Cornices;
                cached = new FilteredElementCollector(Doc)
                    .OfCategory(cat)
                    .WhereElementIsElementType()
                    .OfType<ElementType>()
                    .ToList();
                if (isReveal)
                    _wallRevealTypes = cached;
                else
                    _wallSweepTypes = cached;
            }
            else
            {
                cached.RemoveAll(t => t == null || !t.IsValidObject);
            }
            return cached;
        }

        public List<ElementId> GetBimmuxRoofRefPlaneIds(string refPlaneName)
        {
            if (string.IsNullOrEmpty(refPlaneName))
                return new List<ElementId>();

            EnsureBimmuxRoofRefPlaneCache();
            if (!_bimmuxRoofRefPlanesByName.TryGetValue(refPlaneName, out var ids) || ids.Count == 0)
                return new List<ElementId>();

            var live = new List<ElementId>(ids.Count);
            for (int i = 0; i < ids.Count; i++)
            {
                var id = ids[i];
                if (id != null &&
                    Doc.GetElement(id) is ReferencePlane rp &&
                    rp.IsValidObject &&
                    string.Equals(rp.Name, refPlaneName, StringComparison.OrdinalIgnoreCase))
                {
                    live.Add(id);
                }
            }
            if (live.Count != ids.Count)
                _bimmuxRoofRefPlanesByName[refPlaneName] = new List<ElementId>(live);
            return live;
        }

        public void RemoveBimmuxRoofRefPlaneIds(string refPlaneName, IEnumerable<ElementId> deletedIds)
        {
            if (_bimmuxRoofRefPlanesByName == null || string.IsNullOrEmpty(refPlaneName) || deletedIds == null)
                return;

            var deletedSet = new HashSet<long>(deletedIds.Where(id => id != null).Select(id => id.Value));
            if (deletedSet.Count == 0)
                return;

            if (_bimmuxRoofRefPlanesByName.TryGetValue(refPlaneName, out var list))
                list.RemoveAll(id => id == null || deletedSet.Contains(id.Value));
        }

        public void RecordBimmuxRoofRefPlane(string refPlaneName, ElementId refPlaneId)
        {
            if (_bimmuxRoofRefPlanesByName == null || string.IsNullOrEmpty(refPlaneName) ||
                refPlaneId == null || refPlaneId == ElementId.InvalidElementId)
                return;

            if (!_bimmuxRoofRefPlanesByName.TryGetValue(refPlaneName, out var list))
            {
                list = new List<ElementId>();
                _bimmuxRoofRefPlanesByName[refPlaneName] = list;
            }
            if (!list.Any(id => id != null && id.Value == refPlaneId.Value))
                list.Add(refPlaneId);
        }

        public void InvalidateBimmuxRoofRefPlaneCache()
        {
            _bimmuxRoofRefPlanesByName = null;
        }

        private void EnsureBimmuxRoofRefPlaneCache()
        {
            if (_bimmuxRoofRefPlanesByName != null)
                return;

            var map = new Dictionary<string, List<ElementId>>(StringComparer.OrdinalIgnoreCase);
            foreach (var rp in new FilteredElementCollector(Doc).OfClass(typeof(ReferencePlane)).Cast<ReferencePlane>())
            {
                try
                {
                    if (!RoofExtrusionHelper.IsBimmuxRoofReferencePlaneName(rp.Name))
                        continue;

                    if (!map.TryGetValue(rp.Name, out var list))
                    {
                        list = new List<ElementId>();
                        map[rp.Name] = list;
                    }
                    list.Add(rp.Id);
                }
                catch { }
            }
            _bimmuxRoofRefPlanesByName = map;
        }
    }
}
