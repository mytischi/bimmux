using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Railing builders and stair-hosted railing side classification helpers.
    /// </summary>
    internal static partial class BimBuilder
    {
        /// <summary>
        /// Pure-managed 2D cross-product side classifier for stair-hosted railings.
        /// Moving along <paramref name="stairDirXy"/> from <paramref name="stairOriginXy"/>:
        /// positive Z-cross means <c>"left"</c>, negative means <c>"right"</c>.
        /// </summary>
        internal static (string Side, double SignedCross) ClassifyRailingSide(
            (double X, double Y) stairOriginXy,
            (double X, double Y) stairDirXy,
            (double X, double Y) railingCentroidXy)
        {
            double len = Math.Sqrt(stairDirXy.X * stairDirXy.X + stairDirXy.Y * stairDirXy.Y);
            double dx = len > 1e-9 ? stairDirXy.X / len : 1.0;
            double dy = len > 1e-9 ? stairDirXy.Y / len : 0.0;
            double cross = dx * (railingCentroidXy.Y - stairOriginXy.Y) - dy * (railingCentroidXy.X - stairOriginXy.X);
            return (cross >= 0.0 ? "left" : "right", cross);
        }

        /// <summary>
        /// Pure-managed selector picking the railing matching <paramref name="requestedSide"/>
        /// (<c>"left"</c>, <c>"right"</c>, or <c>"both"</c>) and returning the remaining candidate IDs
        /// to stash in <c>PendingStairSideRailings</c> (empty when <c>"both"</c> so both sides stay).
        /// </summary>
        internal static (long ChosenId, List<(long Id, string Side)> RemainingToStash) SelectRailingForSide(
            IReadOnlyList<(long Id, double Cross)> candidates,
            string requestedSide)
        {
            if (candidates == null || candidates.Count == 0)
                throw new InvalidOperationException("No candidate stair railings were created.");

            string side = (requestedSide ?? "left").Trim().ToLowerInvariant();
            int chosenIdx = 0;

            if (candidates.Count > 1)
            {
                if (side == "right")
                {
                    double minCross = double.PositiveInfinity;
                    for (int i = 0; i < candidates.Count; i++)
                    {
                        if (candidates[i].Cross < minCross)
                        {
                            minCross = candidates[i].Cross;
                            chosenIdx = i;
                        }
                    }
                }
                else
                {
                    // "left" or "both": pick the left-most (largest positive cross) as primary
                    double maxCross = double.NegativeInfinity;
                    for (int i = 0; i < candidates.Count; i++)
                    {
                        if (candidates[i].Cross > maxCross)
                        {
                            maxCross = candidates[i].Cross;
                            chosenIdx = i;
                        }
                    }
                }
            }

            long chosenId = candidates[chosenIdx].Id;
            var remaining = new List<(long Id, string Side)>();
            if (side != "both")
            {
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (i == chosenIdx) continue;
                    string remSide = candidates[i].Cross >= 0.0 ? "left" : "right";
                    // When both candidates happen to share the same sign, assign opposite side to the remainder
                    if (candidates.Count == 2 && (side == "left" || side == "right"))
                        remSide = side == "left" ? "right" : "left";
                    remaining.Add((candidates[i].Id, remSide));
                }
            }

            return (chosenId, remaining);
        }

        private static ((double X, double Y) Origin, (double X, double Y) Dir) ResolveStairDirectionXy(Document doc, Stairs stairs)
        {
            try
            {
                var runIds = stairs.GetStairsRuns();
                if (runIds != null)
                {
                    foreach (var rid in runIds)
                    {
                        if (doc.GetElement(rid) is StairsRun run)
                        {
                            var path = run.GetStairsPath();
                            if (path != null)
                            {
                                var curves = path.ToList();
                                if (curves.Count > 0)
                                {
                                    var p0 = curves[0].GetEndPoint(0);
                                    var p1 = curves[curves.Count - 1].GetEndPoint(1);
                                    double dx = p1.X - p0.X;
                                    double dy = p1.Y - p0.Y;
                                    double len = Math.Sqrt(dx * dx + dy * dy);
                                    if (len > 1e-6)
                                        return ((p0.X, p0.Y), (dx / len, dy / len));
                                }
                            }
                        }
                    }
                }
            }
            catch { }

            var bb = stairs.get_BoundingBox(null);
            if (bb != null)
            {
                double cx = (bb.Min.X + bb.Max.X) * 0.5;
                double cy = (bb.Min.Y + bb.Max.Y) * 0.5;
                double sx = bb.Max.X - bb.Min.X;
                double sy = bb.Max.Y - bb.Min.Y;
                return sx >= sy ? ((cx, cy), (1.0, 0.0)) : ((cx, cy), (0.0, 1.0));
            }
            return ((0.0, 0.0), (1.0, 0.0));
        }

        private static (double X, double Y) ResolveRailingCentroidXy(Railing railing)
        {
            try
            {
                var path = railing.GetPath();
                if (path != null)
                {
                    double sumX = 0.0, sumY = 0.0;
                    int count = 0;
                    foreach (Curve c in path)
                    {
                        var mid = c.Evaluate(0.5, true);
                        sumX += mid.X;
                        sumY += mid.Y;
                        count++;
                    }
                    if (count > 0)
                        return (sumX / count, sumY / count);
                }
            }
            catch { }

            var bb = railing.get_BoundingBox(null);
            if (bb != null)
                return ((bb.Min.X + bb.Max.X) * 0.5, (bb.Min.Y + bb.Max.Y) * 0.5);
            return (0.0, 0.0);
        }

        private static void TrySetRailingHeightOffset(Railing railing, double offsetFt)
        {
            var p = railing?.get_Parameter(BuiltInParameter.STAIRS_RAILING_HEIGHT_OFFSET);
            if (p != null && !p.IsReadOnly)
                p.Set(offsetFt);
        }

        private static BimApplyItemResult UpsertRailing(BimBuildContext b, Dictionary<string, object> el, TrackRecord existing)
        {
            var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
            var railingType = ResolveRailingTypeForElement(b, el, syncKey);
            double baseOffsetFt = b.Ctx.ToFeet(GetDouble(el, "base_offset", 0.0));
            WarnRailingPartEditsIfPresent(b, el, syncKey);

            Element hostElem = null;
            var hostKey = JsonCodec.GetString(el, "host_sync_key");
            if (!string.IsNullOrWhiteSpace(hostKey))
            {
                if (!b.ElementsBySyncKey.TryGetValue(hostKey.Trim(), out hostElem))
                {
                    throw new BimmuxException(
                        "MISSING_HOST",
                        $"Railing host_sync_key '{hostKey}' not found in document.",
                        hint: "Ensure the host stair, floor, ramp, or roof exists in the same IR or is already tracked.",
                        retryable: false,
                        syncKey: syncKey,
                        field: "host_sync_key");
                }
            }

            bool hasPath = el.TryGetValue("path", out var pathObj) && pathObj is IList<object> rawPath && rawPath.Count > 0;

            // Mode 1: Stair-hosted railing (host is Stairs and no explicit freestanding path)
            if (!hasPath && hostElem is Stairs hostStairs)
            {
                string requestedSide = (JsonCodec.GetString(el, "side", "left") ?? "left").Trim().ToLowerInvariant();
                string placementStr = (JsonCodec.GetString(el, "placement_position", "treads") ?? "treads").Trim().ToLowerInvariant();
                var placementPos = placementStr == "stringer"
                    ? RailingPlacementPosition.Stringer
                    : RailingPlacementPosition.Treads;

                long stairsIdVal = hostStairs.Id.Value;

                if (existing?.Element is Railing existingStairRail && existingStairRail.IsValidObject && existingStairRail.HostId == hostStairs.Id)
                {
                    if (existingStairRail.GetTypeId() != railingType.Id)
                        existingStairRail.ChangeTypeId(railingType.Id);
                    TrySetRailingHeightOffset(existingStairRail, baseOffsetFt);
                    ApplyStairRailingInset(b, existingStairRail, el);
                    ApplyRailingFlip(existingStairRail, el);
                    return new BimApplyItemResult { Element = existingStairRail, Action = "updated_in_place" };
                }

                bool recreated = false;
                if (existing?.Element != null)
                {
                    if (b.Doc.GetElement(existing.Element.Id) != null)
                    {
                        WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                        b.Doc.Delete(existing.Element.Id);
                    }
                    recreated = true;
                }

                // 1) Try claiming a sibling side railing cached from an earlier Railing.Create on the same stair
                if (b.PendingStairSideRailings.TryGetValue(stairsIdVal, out var pendingList) && pendingList.Count > 0)
                {
                    int matchIdx = pendingList.FindIndex(p =>
                        (requestedSide == "both" || string.Equals(p.Side, requestedSide, StringComparison.OrdinalIgnoreCase)) &&
                        b.Doc.GetElement(p.Id) is Railing r && r.IsValidObject);
                    if (matchIdx < 0)
                        matchIdx = pendingList.FindIndex(p => b.Doc.GetElement(p.Id) is Railing r && r.IsValidObject);

                    if (matchIdx >= 0)
                    {
                        var claimed = pendingList[matchIdx];
                        pendingList.RemoveAt(matchIdx);
                        if (pendingList.Count == 0)
                            b.PendingStairSideRailings.Remove(stairsIdVal);

                        var claimedRailing = b.Doc.GetElement(claimed.Id) as Railing;
                        if (claimedRailing != null && claimedRailing.IsValidObject)
                        {
                            if (claimedRailing.GetTypeId() != railingType.Id)
                                claimedRailing.ChangeTypeId(railingType.Id);
                            TrySetRailingHeightOffset(claimedRailing, baseOffsetFt);
                            ApplyStairRailingInset(b, claimedRailing, el);
                            ApplyRailingFlip(claimedRailing, el);
                            return new BimApplyItemResult { Element = claimedRailing, Action = recreated ? "recreated" : "created" };
                        }
                    }
                }

                // 2) Collect any untracked railings already associated with hostStairs, else invoke Railing.Create(doc, stairsId, ...)
                var candidateIds = new List<ElementId>();
                try
                {
                    var assoc = hostStairs.GetAssociatedRailings();
                    if (assoc != null)
                    {
                        foreach (var rid in assoc)
                        {
                            if (b.Doc.GetElement(rid) is Railing r && r.IsValidObject && ElementTracker.TryRead(r) == null)
                                candidateIds.Add(rid);
                        }
                    }
                }
                catch { }

                if (candidateIds.Count == 0)
                {
                    var createdIds = Railing.Create(b.Doc, hostStairs.Id, railingType.Id, placementPos);
                    b.Doc.Regenerate();
                    if (createdIds != null)
                    {
                        foreach (var rid in createdIds)
                        {
                            if (b.Doc.GetElement(rid) is Railing r && r.IsValidObject)
                                candidateIds.Add(rid);
                        }
                    }
                }

                if (candidateIds.Count == 0)
                    throw new InvalidOperationException($"Revit created 0 railings for stair '{hostKey}'.");

                var (stairOrig, stairDir) = ResolveStairDirectionXy(b.Doc, hostStairs);
                var scored = new List<(long Id, double Cross)>();
                foreach (var cid in candidateIds)
                {
                    if (b.Doc.GetElement(cid) is Railing r)
                    {
                        var centroid = ResolveRailingCentroidXy(r);
                        var (_, cross) = ClassifyRailingSide(stairOrig, stairDir, centroid);
                        scored.Add((cid.Value, cross));
                    }
                }

                var (chosenIdVal, remainingToStash) = SelectRailingForSide(scored, requestedSide);
                var chosenRailing = b.Doc.GetElement(new ElementId(chosenIdVal)) as Railing
                    ?? throw new InvalidOperationException($"Selected stair railing {chosenIdVal} could not be resolved.");

                if (chosenRailing.GetTypeId() != railingType.Id)
                    chosenRailing.ChangeTypeId(railingType.Id);
                TrySetRailingHeightOffset(chosenRailing, baseOffsetFt);
                ApplyStairRailingInset(b, chosenRailing, el);
                ApplyRailingFlip(chosenRailing, el);

                if (remainingToStash.Count > 0)
                {
                    if (!b.PendingStairSideRailings.TryGetValue(stairsIdVal, out var stash))
                    {
                        stash = new List<(ElementId Id, string Side)>();
                        b.PendingStairSideRailings[stairsIdVal] = stash;
                    }
                    foreach (var rem in remainingToStash)
                        stash.Add((new ElementId(rem.Id), rem.Side));
                }
                else if (requestedSide == "both")
                {
                    // Ensure all created sides share the requested type and base offset
                    foreach (var cid in candidateIds)
                    {
                        if (cid.Value == chosenIdVal) continue;
                        if (b.Doc.GetElement(cid) is Railing otherR && otherR.IsValidObject)
                        {
                            if (otherR.GetTypeId() != railingType.Id)
                                otherR.ChangeTypeId(railingType.Id);
                            TrySetRailingHeightOffset(otherR, baseOffsetFt);
                            ApplyStairRailingInset(b, otherR, el);
                        }
                    }
                }

                return new BimApplyItemResult { Element = chosenRailing, Action = recreated ? "recreated" : "created" };
            }

            // Mode 2: Path-based railing (freestanding or hosted on Floor / RoofBase / sloped-floor Ramp)
            if (!hasPath)
                throw new ArgumentException($"Railing '{syncKey}' requires 'path' curves (or 'host_sync_key' referencing a stair).");

            var level = ResolveLevel(b, JsonCodec.GetString(el, "level"), syncKey);
            var curveLoop = BuildOpenOrClosedHorizontalCurveLoop(
                (IList<object>)el["path"],
                b.Ctx,
                level.ProjectElevation,
                b.ShortCurveTol,
                requireClosed: false);

            bool recreatedPath = false;
            if (existing?.Element is Railing existingRailing && existingRailing.IsValidObject)
            {
                try
                {
                    if (existingRailing.GetTypeId() != railingType.Id)
                        existingRailing.ChangeTypeId(railingType.Id);
                    existingRailing.SetPath(curveLoop);
                    TrySetRailingHeightOffset(existingRailing, baseOffsetFt);
                    if ((hostElem is Floor || hostElem is RoofBase) && existingRailing.HostId != hostElem.Id)
                    {
                        if (existingRailing.RailingCanBeHostedByElement(hostElem.Id))
                            existingRailing.HostId = hostElem.Id;
                    }
                    ApplyRailingFlip(existingRailing, el);
                    return new BimApplyItemResult { Element = existingRailing, Action = "updated_in_place" };
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "railing_builder",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Railing.SetPath failed ({ex.Message}); recreating railing."
                    });
                    if (b.Doc.GetElement(existingRailing.Id) != null)
                    {
                        WarnIfHostedAnnotationsWillBeLost(b, existingRailing, syncKey);
                        b.Doc.Delete(existingRailing.Id);
                    }
                    recreatedPath = true;
                }
            }
            else if (existing?.Element != null)
            {
                if (b.Doc.GetElement(existing.Element.Id) != null)
                {
                    WarnIfHostedAnnotationsWillBeLost(b, existing.Element, syncKey);
                    b.Doc.Delete(existing.Element.Id);
                }
                recreatedPath = true;
            }

            var createdRailing = Railing.Create(b.Doc, curveLoop, railingType.Id, level.Id)
                ?? throw new BimmuxException(
                    RailingPatternHelper.RailingTypeUnsupportedCode,
                    $"Revit Railing.Create returned null for railing '{syncKey}' using type '{railingType.Name}'.",
                    hint: "Verify the railing type has at least one continuous rail/panel or valid baluster.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "type_name");
            TrySetRailingHeightOffset(createdRailing, baseOffsetFt);
            ApplyRailingFlip(createdRailing, el);

            if (hostElem is Floor || hostElem is RoofBase)
            {
                try
                {
                    if (createdRailing.RailingCanBeHostedByElement(hostElem.Id))
                        createdRailing.HostId = hostElem.Id;
                }
                catch (Exception ex)
                {
                    b.Warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "railing_builder",
                        ["severity"] = "warning",
                        ["sync_key"] = syncKey,
                        ["message"] = $"Could not host railing '{syncKey}' on '{hostKey}': {ex.Message}"
                    });
                }
            }

            return new BimApplyItemResult { Element = createdRailing, Action = recreatedPath ? "recreated" : "created" };
        }
    }
}
