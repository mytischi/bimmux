using System;
using System.Collections.Generic;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Architecture;

namespace Bimpipe.RevitDaemon
{
    /// <summary>
    /// Terraform-style plan / apply / pull engine backed by ExtensibleStorage Element Tracking.
    /// </summary>
    internal static class SyncEngine
    {
        private static readonly Dictionary<string, int> KindOrder = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase)
        {
            ["level"] = 10,
            ["grid"] = 20,
            ["toposolid"] = 25,
            ["wall"] = 30,
            ["floor"] = 35,
            ["roof"] = 35,
            ["ceiling"] = 35,
            ["column"] = 40,
            ["beam"] = 45,
            ["direct_shape"] = 50,
            ["component_family"] = 52,
            ["opening"] = 60,
            ["family_instance"] = 70
        };

        public static Dictionary<string, object> Plan(
            Document doc,
            Dictionary<string, object> ir,
            bool prune,
            bool fallbackTypes)
        {
            var elements = ExtractElements(ir);
            var sourceObj = JsonCodec.GetObject(ir, "source");
            var sourceId = JsonCodec.GetString(sourceObj, "id", string.Empty) ?? string.Empty;

            var planWarnings = new List<Dictionary<string, object>>();
            var tracked = ElementTracker.ScanTrackedElements(doc, planWarnings);
            var existingLevels = new HashSet<string>(
                new FilteredElementCollector(doc).OfClass(typeof(Level)).Cast<Level>().Select(l => l.Name),
                StringComparer.OrdinalIgnoreCase);
            foreach (var el in elements)
            {
                if (string.Equals(JsonCodec.GetString(el, "kind"), "level", StringComparison.OrdinalIgnoreCase))
                {
                    var lvlName = JsonCodec.GetString(el, "name");
                    if (!string.IsNullOrEmpty(lvlName)) existingLevels.Add(lvlName);
                    var sk = JsonCodec.GetString(el, "sync_key");
                    if (!string.IsNullOrEmpty(sk)) existingLevels.Add(sk);
                }
            }

            var wallTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(WallType)).Cast<WallType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var floorTypes = new HashSet<string>(new FilteredElementCollector(doc).OfClass(typeof(FloorType)).Cast<FloorType>().Select(t => t.Name), StringComparer.OrdinalIgnoreCase);
            var famSymbols = new FilteredElementCollector(doc).OfClass(typeof(FamilySymbol)).Cast<FamilySymbol>().ToList();

            var changes = new List<object>();
            var missingTypes = new List<object>();
            var missingLevels = new List<string>();
            var seenKeys = new HashSet<string>(StringComparer.Ordinal);

            int createCount = 0, updateCount = 0, noopCount = 0, deleteCount = 0;

            foreach (var el in SortElementsTopologically(elements))
            {
                var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: true);
                seenKeys.Add(syncKey);

                // Preflight level/type checks
                var reqLevel = JsonCodec.GetString(el, "level");
                if (!string.IsNullOrEmpty(reqLevel) && !existingLevels.Contains(reqLevel) && !missingLevels.Contains(reqLevel))
                    missingLevels.Add(reqLevel);

                var reqTopLevel = JsonCodec.GetString(el, "top_level");
                if (!string.IsNullOrEmpty(reqTopLevel) && !existingLevels.Contains(reqTopLevel) && !missingLevels.Contains(reqTopLevel))
                    missingLevels.Add(reqTopLevel);

                var reqType = JsonCodec.GetString(el, "type_name");
                var reqFamily = JsonCodec.GetString(el, "family_name");
                if (kind == "wall" && !string.IsNullOrEmpty(reqType) && !wallTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "wall_type", ["requested"] = reqType });
                else if (kind == "floor" && !string.IsNullOrEmpty(reqType) && !floorTypes.Contains(reqType))
                    missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "floor_type", ["requested"] = reqType });
                else if ((kind == "column" || kind == "beam" || kind == "family_instance") && !string.IsNullOrEmpty(reqType))
                {
                    bool found = famSymbols.Any(s =>
                        string.Equals(s.Name, reqType, StringComparison.OrdinalIgnoreCase) &&
                        (string.IsNullOrEmpty(reqFamily) || string.Equals(s.FamilyName, reqFamily, StringComparison.OrdinalIgnoreCase)));
                    if (!found)
                        missingTypes.Add(new Dictionary<string, object> { ["sync_key"] = syncKey, ["kind"] = "family_symbol", ["requested"] = $"{reqFamily}:{reqType}" });
                }

                string action;
                long? existingId = null;
                if (!tracked.TryGetValue(syncKey, out var rec) || rec.Element == null)
                {
                    action = "create";
                    createCount++;
                }
                else
                {
                    existingId = rec.ElementId;
                    var stored = ElementTracker.ParseStoredHash(rec.ContentHash);
                    if (stored.IsV2)
                    {
                        if (string.Equals(stored.GeometryHash, hashes.GeometryHash, StringComparison.OrdinalIgnoreCase))
                        {
                            if (string.Equals(stored.MetaHash, hashes.MetaHash, StringComparison.OrdinalIgnoreCase))
                            {
                                action = "noop";
                                noopCount++;
                            }
                            else
                            {
                                action = "update_params";
                                updateCount++;
                            }
                        }
                        else
                        {
                            action = "update";
                            updateCount++;
                        }
                    }
                    else
                    {
                        if (string.Equals(stored.FullHash, hashes.FullHash, StringComparison.OrdinalIgnoreCase))
                        {
                            if (ElementTracker.HasWriteParameters(el))
                            {
                                action = "update_params";
                                updateCount++;
                            }
                            else
                            {
                                action = "noop";
                                noopCount++;
                            }
                        }
                        else
                        {
                            action = "update";
                            updateCount++;
                        }
                    }
                }

                changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["sync_key"] = syncKey,
                    ["kind"] = kind,
                    ["action"] = action,
                    ["element_id"] = existingId,
                    ["content_hash"] = hashes.FullHash
                });
            }

            if (prune && !string.IsNullOrEmpty(sourceId))
            {
                foreach (var kv in tracked)
                {
                    if (string.Equals(kv.Value.SourceId, sourceId, StringComparison.Ordinal) && !seenKeys.Contains(kv.Key))
                    {
                        deleteCount++;
                        changes.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = kv.Key,
                            ["kind"] = kv.Value.Element?.Category?.Name ?? "tracked",
                            ["action"] = "delete",
                            ["element_id"] = kv.Value.ElementId
                        });
                    }
                }
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["source_id"] = sourceId,
                ["prune"] = prune,
                ["fallback_types"] = fallbackTypes,
                ["has_changes"] = (createCount + updateCount + deleteCount) > 0,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["create"] = createCount,
                    ["update"] = updateCount,
                    ["delete"] = deleteCount,
                    ["noop"] = noopCount,
                    ["total"] = elements.Count
                },
                ["missing_levels"] = missingLevels,
                ["missing_types"] = missingTypes,
                ["warnings"] = planWarnings,
                ["changes"] = changes
            };
        }

        public static Dictionary<string, object> Apply(
            Document doc,
            Dictionary<string, object> ir,
            bool prune,
            bool fallbackTypes,
            bool applyAnnotations,
            bool applyColors,
            string baseDir,
            List<Dictionary<string, object>> warnings)
        {
            var elements = SortElementsTopologically(ExtractElements(ir));
            var sourceObj = JsonCodec.GetObject(ir, "source");
            var sourceId = JsonCodec.GetString(sourceObj, "id", "default") ?? "default";

            var ctx = new CoordContext(doc, ir);
            var tracked = ElementTracker.ScanTrackedElements(doc, warnings);
            var builder = new BimBuilder(doc, ctx, fallbackTypes, baseDir, tracked, warnings);

            var results = new List<object>();
            var seenKeys = new HashSet<string>(StringComparer.Ordinal);
            int created = 0, updated = 0, recreated = 0, skipped = 0, deleted = 0, failed = 0;

            RevitExecutor.RunBatchTransaction(doc, "bimpipe apply (" + sourceId + ")", (d, txWarnings) =>
            {
                foreach (var el in elements)
                {
                    var syncKey = JsonCodec.GetString(el, "sync_key", string.Empty);
                    var kind = (JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty).ToLowerInvariant();
                    var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                    seenKeys.Add(syncKey);

                    tracked.TryGetValue(syncKey, out var existing);
                    var stored = existing != null ? ElementTracker.ParseStoredHash(existing.ContentHash) : null;
                    bool colorsRequested = applyColors && ElementTracker.HasAnnotationColors(el);

                    // Case A — True No-Op
                    bool isNoop = false;
                    if (existing != null && existing.Element != null && stored != null)
                    {
                        if (stored.IsV2)
                        {
                            isNoop = string.Equals(stored.GeometryHash, hashes.GeometryHash, StringComparison.OrdinalIgnoreCase)
                                && string.Equals(stored.MetaHash, hashes.MetaHash, StringComparison.OrdinalIgnoreCase)
                                && !colorsRequested;
                        }
                        else
                        {
                            isNoop = string.Equals(stored.FullHash, hashes.FullHash, StringComparison.OrdinalIgnoreCase)
                                && !(applyAnnotations && ElementTracker.HasWriteParameters(el))
                                && !colorsRequested;
                        }
                    }

                    if (isNoop)
                    {
                        skipped++;
                        results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = "noop",
                            ["element_id"] = existing.ElementId,
                            ["unique_id"] = existing.UniqueId
                        });
                        continue;
                    }

                    try
                    {
                        // Case B — Params / Annotations / Colors Only In-Place Update (NO Geometry Rebuild!)
                        bool isParamsOnlyUpdate = existing != null
                            && existing.Element != null
                            && stored != null
                            && ((stored.IsV2 && string.Equals(stored.GeometryHash, hashes.GeometryHash, StringComparison.OrdinalIgnoreCase))
                                || (!stored.IsV2 && string.Equals(stored.FullHash, hashes.FullHash, StringComparison.OrdinalIgnoreCase)));

                        if (isParamsOnlyUpdate)
                        {
                            builder.ApplyParametersAndAnnotations(existing.Element, el, applyAnnotations, applyColors);
                            ElementTracker.Write(existing.Element, syncKey, sourceId, hashes.Encoded);
                            existing.ContentHash = hashes.Encoded;
                            updated++;

                            results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["sync_key"] = syncKey,
                                ["kind"] = kind,
                                ["action"] = "updated_params_only",
                                ["element_id"] = existing.ElementId,
                                ["unique_id"] = existing.UniqueId,
                                ["used_mesh_fallback"] = false
                            });
                            continue;
                        }

                        // Case C — Create or Full Upsert
                        var itemRes = builder.Upsert(el, existing, applyAnnotations, applyColors);
                        ElementTracker.Write(itemRes.Element, syncKey, sourceId, hashes.Encoded);

                        if (itemRes.Action == "created") created++;
                        else if (itemRes.Action == "updated_in_place") updated++;
                        else if (itemRes.Action == "recreated") recreated++;

                        results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = itemRes.Action,
                            ["element_id"] = itemRes.Element.Id.Value,
                            ["unique_id"] = itemRes.Element.UniqueId,
                            ["used_mesh_fallback"] = itemRes.UsedMeshFallback
                        });
                    }
                    catch (Exception ex)
                    {
                        failed++;
                        var be = BimpipeException.Classify(ex, syncKey);
                        var warnRec = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["source"] = "bim_builder",
                            ["severity"] = "error",
                            ["code"] = be.ErrorCode,
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["message"] = be.Message,
                            ["retryable"] = be.Retryable
                        };
                        if (!string.IsNullOrWhiteSpace(be.Hint)) warnRec["hint"] = be.Hint;
                        if (be.Context != null && be.Context.Count > 0) warnRec["context"] = be.Context;
                        txWarnings.Add(warnRec);

                        var resRec = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["sync_key"] = syncKey,
                            ["kind"] = kind,
                            ["action"] = "failed",
                            ["error_code"] = be.ErrorCode,
                            ["error"] = be.Message,
                            ["retryable"] = be.Retryable
                        };
                        if (!string.IsNullOrWhiteSpace(be.Hint)) resRec["hint"] = be.Hint;
                        if (be.Context != null && be.Context.Count > 0) resRec["context"] = be.Context;
                        results.Add(resRec);
                    }
                }

                if (prune && !string.IsNullOrEmpty(sourceId))
                {
                    var toDelete = new List<TrackRecord>();
                    foreach (var kv in tracked)
                    {
                        if (string.Equals(kv.Value.SourceId, sourceId, StringComparison.Ordinal) && !seenKeys.Contains(kv.Key))
                            toDelete.Add(kv.Value);
                    }

                    foreach (var rec in toDelete)
                    {
                        try
                        {
                            if (d.GetElement(new ElementId(rec.ElementId)) != null)
                            {
                                d.Delete(new ElementId(rec.ElementId));
                                deleted++;
                                results.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                                {
                                    ["sync_key"] = rec.SyncKey,
                                    ["action"] = "deleted",
                                    ["element_id"] = rec.ElementId
                                });
                            }
                        }
                        catch (Exception ex)
                        {
                            txWarnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                            {
                                ["source"] = "prune",
                                ["severity"] = "warning",
                                ["sync_key"] = rec.SyncKey,
                                ["message"] = "Failed deleting pruned element: " + ex.Message
                            });
                        }
                    }
                }
            }, warnings);

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["document"] = doc.Title ?? string.Empty,
                ["source_id"] = sourceId,
                ["summary"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["created"] = created,
                    ["updated"] = updated,
                    ["recreated"] = recreated,
                    ["deleted"] = deleted,
                    ["skipped"] = skipped,
                    ["failed"] = failed,
                    ["total"] = elements.Count
                },
                ["results"] = results
            };
        }

        public static Dictionary<string, object> Pull(Document doc, Dictionary<string, object> paramObj)
        {
            var units = (JsonCodec.GetString(paramObj, "units", "mm") ?? "mm").Trim().ToLowerInvariant();
            var origin = (JsonCodec.GetString(paramObj, "origin", "project_base") ?? "project_base").Trim().ToLowerInvariant();
            bool trackedOnly = JsonCodec.GetBool(paramObj, "tracked_only", false);
            bool includeInserts = JsonCodec.GetBool(paramObj, "include_inserts", false);
            bool includeLinks = JsonCodec.GetBool(paramObj, "include_links", false);

            var cats = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (paramObj.TryGetValue("categories", out var catObj) && catObj is IList<object> catList && catList.Count > 0)
            {
                foreach (var c in catList)
                {
                    var s = Convert.ToString(c)?.Trim();
                    if (!string.IsNullOrEmpty(s)) cats.Add(s);
                }
            }
            else
            {
                cats.UnionWith(new[] { "Levels", "Grids", "Walls", "Floors", "Toposolids", "Columns", "Beams", "DirectShapes", "FamilyInstances", "Rooms" });
            }

            var headerIr = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["units"] = units,
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal) { ["origin"] = origin }
            };
            var ctx = new CoordContext(doc, headerIr);
            var outElements = new List<object>();

            PullFromDocument(doc, ctx, null, null, cats, trackedOnly, includeInserts, outElements);

            int linksIncluded = 0;
            if (includeLinks)
            {
                foreach (RevitLinkInstance linkInst in new FilteredElementCollector(doc).OfClass(typeof(RevitLinkInstance)))
                {
                    var linkDoc = linkInst.GetLinkDocument();
                    if (linkDoc == null) continue;
                    var xf = linkInst.GetTotalTransform();
                    var linkMeta = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["link_name"] = linkDoc.Title ?? linkInst.Name ?? string.Empty,
                        ["link_path"] = linkDoc.PathName ?? string.Empty,
                        ["link_instance_id"] = linkInst.Id.Value
                    };
                    // Linked elements are usually untracked in host ES, so always pull all requested categories from links
                    PullFromDocument(linkDoc, ctx, xf, linkMeta, cats, trackedOnly: false, includeInserts: includeInserts, outElements);
                    linksIncluded++;
                }
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["schema_version"] = "0.1",
                ["units"] = units,
                ["coord_system"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["origin"] = origin,
                    ["offset"] = new List<object> { 0, 0, 0 },
                    ["rotation_deg"] = 0
                },
                ["source"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["id"] = "revit:" + (doc.Title ?? "untitled"),
                    ["tool"] = "bimpipe-revit-daemon",
                    ["file"] = doc.PathName ?? string.Empty,
                    ["generated_at"] = DateTime.UtcNow.ToString("O"),
                    ["include_inserts"] = includeInserts,
                    ["include_links"] = includeLinks,
                    ["links_included"] = linksIncluded
                },
                ["elements"] = outElements
            };
        }

        private static void PullFromDocument(
            Document targetDoc,
            CoordContext ctx,
            Transform linkXf,
            Dictionary<string, object> linkMeta,
            HashSet<string> cats,
            bool trackedOnly,
            bool includeInserts,
            List<object> outElements)
        {
            bool Want(string name) => cats.Contains("all") || cats.Contains(name);
            bool isLink = linkMeta != null;
            string linkSlug = isLink ? SlugifyKey(Convert.ToString(linkMeta["link_name"])) : null;

            XYZ XfPt(XYZ pt) => (linkXf != null && !linkXf.IsIdentity) ? linkXf.OfPoint(pt) : pt;

            Dictionary<string, object> Wrap(Element el, string kind, TrackRecord track, Dictionary<string, object> fields)
            {
                var obj = BuildPulledBase(el, kind, track, fields);
                if (isLink)
                {
                    obj["sync_key"] = $"link/{linkSlug}/{kind}/{el.Id.Value}";
                    obj["link_source"] = new Dictionary<string, object>(linkMeta, StringComparer.Ordinal);
                }
                return obj;
            }

            if (Want("Levels") && !isLink)
            {
                foreach (Level lvl in new FilteredElementCollector(targetDoc).OfClass(typeof(Level)))
                {
                    var track = ElementTracker.TryRead(lvl);
                    if (trackedOnly && track == null) continue;
                    outElements.Add(Wrap(lvl, "level", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = lvl.Name,
                        ["elevation"] = ctx.FromFeet(lvl.Elevation - ctx.OriginFeet.Z)
                    }));
                }
            }

            if (Want("Grids"))
            {
                foreach (Grid g in new FilteredElementCollector(targetDoc).OfClass(typeof(Grid)))
                {
                    var track = ElementTracker.TryRead(g);
                    if (trackedOnly && track == null) continue;
                    outElements.Add(Wrap(g, "grid", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = g.Name,
                        ["curve"] = GeometryConverter.FromRevitCurve(g.Curve, ctx, linkXf)
                    }));
                }
            }

            if (Want("Walls"))
            {
                foreach (Wall w in new FilteredElementCollector(targetDoc).OfClass(typeof(Wall)))
                {
                    var track = ElementTracker.TryRead(w);
                    if (trackedOnly && track == null) continue;
                    if (!(w.Location is LocationCurve lc) || lc.Curve == null) continue;

                    var baseLvl = targetDoc.GetElement(w.LevelId) as Level;
                    var topLvlId = w.get_Parameter(BuiltInParameter.WALL_HEIGHT_TYPE)?.AsElementId();
                    var topLvl = (topLvlId != null && topLvlId != ElementId.InvalidElementId) ? targetDoc.GetElement(topLvlId) as Level : null;
                    double heightFt = w.get_Parameter(BuiltInParameter.WALL_USER_HEIGHT_PARAM)?.AsDouble() ?? 0.0;

                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = baseLvl?.Name ?? string.Empty,
                        ["top_level"] = topLvl?.Name,
                        ["height"] = ctx.FromFeet(heightFt),
                        ["type_name"] = w.WallType?.Name ?? string.Empty,
                        ["structural"] = w.StructuralUsage != Autodesk.Revit.DB.Structure.StructuralWallUsage.NonBearing,
                        ["curve"] = GeometryConverter.FromRevitCurve(lc.Curve, ctx, linkXf)
                    };

                    if (includeInserts)
                    {
                        var inserts = ExtractWallInserts(targetDoc, w, ctx, linkXf);
                        if (inserts.Count > 0)
                            fields["inserts"] = inserts;
                    }

                    outElements.Add(Wrap(w, "wall", track, fields));
                }
            }

            if (Want("Floors"))
            {
                foreach (Floor f in new FilteredElementCollector(targetDoc).OfClass(typeof(Floor)))
                {
                    var track = ElementTracker.TryRead(f);
                    if (trackedOnly && track == null) continue;
                    var lvl = targetDoc.GetElement(f.LevelId) as Level;
                    var (outerLoop, openingLoops) = ExtractSketchLoops(targetDoc, f.SketchId, ctx, linkXf);
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = f.FloorType?.Name ?? string.Empty,
                        ["boundary"] = outerLoop
                    };
                    if (openingLoops.Count > 0)
                        fields["openings"] = openingLoops;
                    outElements.Add(Wrap(f, "floor", track, fields));
                }
            }

            if (Want("Toposolids"))
            {
                foreach (Toposolid ts in new FilteredElementCollector(targetDoc).OfClass(typeof(Toposolid)))
                {
                    var track = ElementTracker.TryRead(ts);
                    if (trackedOnly && track == null) continue;
                    var lvl = targetDoc.GetElement(ts.LevelId) as Level;
                    var (outerLoop, _) = ExtractSketchLoops(targetDoc, ts.SketchId, ctx, linkXf);
                    if (outerLoop.Count == 0) continue;
                    var typeEl = targetDoc.GetElement(ts.GetTypeId());
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["type_name"] = typeEl?.Name ?? string.Empty,
                        ["boundary"] = outerLoop
                    };
                    outElements.Add(Wrap(ts, "toposolid", track, fields));
                }
            }

            if (Want("Columns"))
            {
                var colFilter = new ElementMulticategoryFilter(new[] { BuiltInCategory.OST_StructuralColumns, BuiltInCategory.OST_Columns });
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)).WherePasses(colFilter))
                {
                    var track = ElementTracker.TryRead(fi);
                    if (trackedOnly && track == null) continue;
                    if (!(fi.Location is LocationPoint lp)) continue;
                    var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                    outElements.Add(Wrap(fi, "column", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["base_point"] = ctx.FromRevitXyz(XfPt(lp.Point)),
                        ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                        ["type_name"] = fi.Symbol?.Name ?? string.Empty
                    }));
                }
            }

            if (Want("Beams"))
            {
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)).OfCategory(BuiltInCategory.OST_StructuralFraming))
                {
                    var track = ElementTracker.TryRead(fi);
                    if (trackedOnly && track == null) continue;
                    if (!(fi.Location is LocationCurve lc) || lc.Curve == null) continue;
                    var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                    outElements.Add(Wrap(fi, "beam", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["curve"] = GeometryConverter.FromRevitCurve(lc.Curve, ctx, linkXf),
                        ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                        ["type_name"] = fi.Symbol?.Name ?? string.Empty
                    }));
                }
            }

            if (Want("DirectShapes"))
            {
                foreach (DirectShape ds in new FilteredElementCollector(targetDoc).OfClass(typeof(DirectShape)))
                {
                    var track = ElementTracker.TryRead(ds);
                    if (trackedOnly && track == null) continue;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = ds.Name ?? string.Empty,
                        ["category"] = ds.Category != null ? ((BuiltInCategory)ds.Category.Id.Value).ToString() : "OST_GenericModel"
                    };
                    var meshDict = ExtractElementMesh(ds, ctx, linkXf);
                    if (meshDict != null)
                        fields["mesh"] = meshDict;
                    outElements.Add(Wrap(ds, "direct_shape", track, fields));
                }
            }

            if (Want("FamilyInstances"))
            {
                foreach (FamilyInstance fi in new FilteredElementCollector(targetDoc).OfClass(typeof(FamilyInstance)))
                {
                    var track = ElementTracker.TryRead(fi);
                    // Only pull generic/component family instances that aren't already exported as Columns/Beams
                    if (trackedOnly && track == null) continue;
                    var catIdVal = fi.Category?.Id.Value ?? 0L;
                    if (catIdVal == (long)BuiltInCategory.OST_StructuralColumns ||
                        catIdVal == (long)BuiltInCategory.OST_Columns ||
                        catIdVal == (long)BuiltInCategory.OST_StructuralFraming)
                        continue;

                    if (!(fi.Location is LocationPoint lp)) continue;
                    var lvl = targetDoc.GetElement(fi.LevelId) as Level;
                    outElements.Add(Wrap(fi, "family_instance", track, new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["level"] = lvl?.Name ?? string.Empty,
                        ["location"] = ctx.FromRevitXyz(XfPt(lp.Point)),
                        ["family_name"] = fi.Symbol?.FamilyName ?? string.Empty,
                        ["type_name"] = fi.Symbol?.Name ?? string.Empty
                    }));
                }
            }

            if (Want("Rooms"))
            {
                foreach (SpatialElement se in new FilteredElementCollector(targetDoc).OfCategory(BuiltInCategory.OST_Rooms).WhereElementIsNotElementType())
                {
                    if (!(se is Room r) || r.Area <= 0) continue;
                    var track = ElementTracker.TryRead(r);
                    if (trackedOnly && track == null) continue;
                    var fields = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["name"] = r.Name ?? string.Empty,
                        ["number"] = r.Number ?? string.Empty,
                        ["level"] = (targetDoc.GetElement(r.LevelId) as Level)?.Name ?? string.Empty,
                        ["area_m2"] = Math.Round(UnitUtils.ConvertFromInternalUnits(r.Area, UnitTypeId.SquareMeters), 3)
                    };
                    if (r.Location is LocationPoint rlp)
                        fields["location"] = ctx.FromRevitXyz(XfPt(rlp.Point));
                    outElements.Add(Wrap(r, "room", track, fields));
                }
            }
        }

        private static List<object> ExtractWallInserts(Document doc, Wall wall, CoordContext ctx, Transform linkXf)
        {
            var list = new List<object>();
            IList<ElementId> ids;
            try { ids = wall.FindInserts(true, false, true, true); }
            catch { return list; }

            if (ids == null || ids.Count == 0) return list;

            foreach (var id in ids)
            {
                var ins = doc.GetElement(id);
                if (ins == null) continue;

                var rec = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["element_id"] = ins.Id.Value,
                    ["unique_id"] = ins.UniqueId ?? string.Empty,
                    ["category"] = ins.Category?.Name ?? string.Empty,
                    ["name"] = ins.Name ?? string.Empty
                };

                if (ins is FamilyInstance fi)
                {
                    rec["family_name"] = fi.Symbol?.FamilyName ?? string.Empty;
                    rec["type_name"] = fi.Symbol?.Name ?? string.Empty;
                }

                BoundingBoxXYZ bb = null;
                try { bb = ins.get_BoundingBox(null); } catch { }
                if (bb != null && bb.Min != null && bb.Max != null)
                {
                    XYZ bmin = bb.Min, bmax = bb.Max;
                    if (linkXf != null && !linkXf.IsIdentity)
                    {
                        var corners = new[]
                        {
                            linkXf.OfPoint(new XYZ(bmin.X, bmin.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmin.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmax.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmax.Y, bmin.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmin.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmin.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmin.X, bmax.Y, bmax.Z)),
                            linkXf.OfPoint(new XYZ(bmax.X, bmax.Y, bmax.Z))
                        };
                        bmin = new XYZ(corners.Min(c => c.X), corners.Min(c => c.Y), corners.Min(c => c.Z));
                        bmax = new XYZ(corners.Max(c => c.X), corners.Max(c => c.Y), corners.Max(c => c.Z));
                    }

                    var center = (bmin + bmax) * 0.5;
                    rec["center"] = ctx.FromRevitXyz(center);
                    rec["bbox_min"] = ctx.FromRevitXyz(bmin);
                    rec["bbox_max"] = ctx.FromRevitXyz(bmax);
                    rec["width"] = ctx.FromFeet(Math.Sqrt(Math.Pow(bmax.X - bmin.X, 2) + Math.Pow(bmax.Y - bmin.Y, 2)));
                    rec["height"] = ctx.FromFeet(bmax.Z - bmin.Z);
                }

                list.Add(rec);
            }

            return list;
        }

        private static string SlugifyKey(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "link";
            var chars = raw.Select(c => (char.IsLetterOrDigit(c) || c == '_' || c == '-') ? c : '_').ToArray();
            var s = new string(chars).Trim('_');
            return string.IsNullOrEmpty(s) ? "link" : s;
        }

        private static Dictionary<string, object> BuildPulledBase(
            Element el,
            string kind,
            TrackRecord track,
            Dictionary<string, object> fields)
        {
            var obj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["sync_key"] = track?.SyncKey ?? $"revit/{kind}/{el.Id.Value}",
                ["kind"] = kind
            };

            foreach (var kv in fields)
                obj[kv.Key] = kv.Value;

            var parameters = new Dictionary<string, object>(StringComparer.Ordinal);
            var mark = el.get_Parameter(BuiltInParameter.ALL_MODEL_MARK)?.AsString();
            if (!string.IsNullOrEmpty(mark)) parameters["Mark"] = mark;
            var comments = el.get_Parameter(BuiltInParameter.ALL_MODEL_INSTANCE_COMMENTS)?.AsString();
            if (!string.IsNullOrEmpty(comments)) parameters["Comments"] = comments;

            // Include RUS_* / МССК parameters automatically for AGR workflows
            foreach (Parameter p in el.Parameters)
            {
                var pName = p?.Definition?.Name;
                if (string.IsNullOrEmpty(pName)) continue;
                if (pName.StartsWith("RUS_", StringComparison.OrdinalIgnoreCase) || pName.IndexOf("МССК", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    var val = p.StorageType == StorageType.String ? p.AsString() : p.AsValueString();
                    if (!string.IsNullOrEmpty(val))
                        parameters[pName] = val;
                }
            }
            if (parameters.Count > 0)
                obj["parameters"] = parameters;

            obj["revit"] = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["unique_id"] = el.UniqueId ?? string.Empty,
                ["element_id"] = el.Id.Value,
                ["category"] = el.Category?.Name ?? string.Empty,
                ["tracked"] = track != null,
                ["source_id"] = track?.SourceId
            };

            return obj;
        }

        private static (List<object> outer, List<object> openings) ExtractSketchLoops(Document doc, ElementId sketchId, CoordContext ctx, Transform linkXf = null)
        {
            var outer = new List<object>();
            var openings = new List<object>();
            var sketch = doc.GetElement(sketchId) as Sketch;
            if (sketch != null && sketch.Profile != null && sketch.Profile.Size > 0)
            {
                for (int i = 0; i < sketch.Profile.Size; i++)
                {
                    var loop = new List<object>();
                    foreach (Curve c in sketch.Profile.get_Item(i))
                        loop.Add(GeometryConverter.FromRevitCurve(c, ctx, linkXf));

                    if (i == 0) outer = loop;
                    else openings.Add(loop);
                }
            }
            return (outer, openings);
        }

        private static Dictionary<string, object> ExtractElementMesh(Element el, CoordContext ctx, Transform linkXf = null)
        {
            var geom = el.get_Geometry(new Options { DetailLevel = ViewDetailLevel.Medium });
            if (geom == null) return null;

            var verts = new List<object>();
            var faces = new List<object>();

            void AppendMesh(Mesh m)
            {
                if (m == null || m.NumTriangles == 0) return;
                int baseIdx = verts.Count;
                for (int i = 0; i < m.Vertices.Count; i++)
                {
                    var v = m.Vertices[i];
                    if (linkXf != null && !linkXf.IsIdentity) v = linkXf.OfPoint(v);
                    verts.Add(ctx.FromRevitXyz(v));
                }
                for (int t = 0; t < m.NumTriangles; t++)
                {
                    var tri = m.get_Triangle(t);
                    faces.Add(new List<object>
                    {
                        baseIdx + (int)tri.get_Index(0),
                        baseIdx + (int)tri.get_Index(1),
                        baseIdx + (int)tri.get_Index(2)
                    });
                }
            }

            foreach (GeometryObject obj in geom)
            {
                if (obj is Mesh m)
                {
                    AppendMesh(m);
                }
                else if (obj is Solid solid && solid.Faces.Size > 0)
                {
                    foreach (Face f in solid.Faces)
                        AppendMesh(f.Triangulate());
                }
            }

            if (verts.Count < 3 || faces.Count == 0)
                return null;

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["vertices"] = verts,
                ["faces"] = faces
            };
        }

        private static List<Dictionary<string, object>> ExtractElements(Dictionary<string, object> ir)
        {
            var list = new List<Dictionary<string, object>>();
            if (ir != null && ir.TryGetValue("elements", out var elObj) && elObj is IList<object> rawList)
            {
                foreach (var item in rawList)
                {
                    if (item is Dictionary<string, object> dict)
                        list.Add(dict);
                }
            }
            return list;
        }

        private static List<Dictionary<string, object>> SortElementsTopologically(List<Dictionary<string, object>> elements)
        {
            return elements
                .Select((el, idx) => new
                {
                    Element = el,
                    Index = idx,
                    Order = KindOrder.TryGetValue(JsonCodec.GetString(el, "kind", string.Empty) ?? string.Empty, out var o) ? o : 90
                })
                .OrderBy(x => x.Order)
                .ThenBy(x => x.Index)
                .Select(x => x.Element)
                .ToList();
        }
    }
}
