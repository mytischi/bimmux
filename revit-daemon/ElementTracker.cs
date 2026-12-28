using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.ExtensibleStorage;

namespace Bimmux.RevitDaemon
{
    internal sealed class TrackRecord
    {
        public string SyncKey { get; set; }
        public string SourceId { get; set; }
        public string ContentHash { get; set; }
        public string UpdatedAt { get; set; }
        public string OriginOwner { get; set; }
        public long ElementId { get; set; }
        public string UniqueId { get; set; }
        public bool IsViewOrViewSpecific { get; set; }
        public Element Element { get; set; }
    }

    internal sealed class DrawingTrackMeta
    {
        public bool Adopted { get; set; }
        public string FrameJson { get; set; }
    }

    internal sealed class ElementHashes
    {
        public string FullHash { get; set; }
        public string GeometryHash { get; set; }
        public string MetaHash { get; set; }
        public string Encoded { get; set; }
        public bool IsV2 => !string.IsNullOrEmpty(GeometryHash) && !string.IsNullOrEmpty(MetaHash);
    }

    /// <summary>
    /// Stores and queries bimmux element tracking metadata in Revit ExtensibleStorage
    /// so sync_key <-> UniqueId + content_hash survive restarts, crashes, and worksharing.
    /// </summary>
    internal static class ElementTracker
    {
        public static readonly Guid SchemaGuid = new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0002");
        private const string SchemaName = "BimmuxTrackSchema";
        private const string FieldSyncKey = "sync_key";
        private const string FieldSourceId = "source_id";
        private const string FieldContentHash = "content_hash";
        private const string FieldUpdatedAt = "updated_at";

        /// <summary>
        /// Separate ExtensibleStorage schema for DirectShape ramp geometry metadata (runs, landings, width,
        /// thickness, height). Kept distinct from <see cref="SchemaGuid"/> because Revit schemas are immutable once
        /// saved in a project; old models without this schema continue to pull DirectShape ramps as meshes.
        /// </summary>
        public static readonly Guid RampSpecSchemaGuid = new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0003");
        private const string RampSpecSchemaName = "BimmuxRampSpecSchema";
        private const string FieldRampSpecJson = "ramp_spec_json";

        /// <summary>
        /// Schema on a view that lists the elements bimmux colored there with <c>apply --colors</c>, per source id
        /// (two arrays of equal length). Revit keeps the ElementId values valid when ids change on synchronization.
        /// </summary>
        public static readonly Guid ColorOverridesSchemaGuid = new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0004");
        private const string ColorOverridesSchemaName = "BimmuxColorOverridesSchema";
        private const string FieldColorSourceIds = "source_ids";
        private const string FieldColorElementIds = "element_ids";

        /// <summary>
        /// Separate immutable ExtensibleStorage schema recording whether an element was created by bimmux
        /// (<see cref="OriginOwnerBimmuxCreated"/>) or originally existed natively in Revit before being adopted
        /// (<see cref="OriginOwnerAdoptedNative"/>). Kept distinct from <see cref="SchemaGuid"/> because Revit
        /// schemas are immutable once saved in a project.
        /// </summary>
        public static readonly Guid OwnershipSchemaGuid = new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0005");
        private const string OwnershipSchemaName = "BimmuxOwnershipSchema";
        private const string FieldOriginOwner = "origin_owner";

        public const string OriginOwnerAdoptedNative = "adopted_native";
        public const string OriginOwnerBimmuxCreated = "bimmux_created";

        /// <summary>
        /// Suffix appended to <c>source.id</c> for all IR v0.4 drawing views and items so pre-0.4 daemons
        /// running a 0.3 <c>--prune</c> never delete tracked drawing elements.
        /// </summary>
        public const string DrawingsSourceSuffix = "#drawings";

        /// <summary>
        /// Separate immutable ExtensibleStorage schema for IR v0.4 drawing metadata (<c>adopted</c> flag and
        /// optional <c>frame_json</c> storing stable section/view frame coordinates).
        /// </summary>
        public static readonly Guid DrawingSchemaGuid = new Guid("B4C28E91-7F3A-4D52-9B10-6E2A8C1D0006");
        private const string DrawingSchemaName = "BimmuxDrawingSchema";
        private const string FieldDrawingAdopted = "adopted";
        private const string FieldDrawingFrameJson = "frame_json";

        public static string GetDrawingsSourceId(string sourceId)
        {
            if (string.IsNullOrWhiteSpace(sourceId))
                return string.Empty;
            string trimmed = sourceId.Trim();
            return trimmed.EndsWith(DrawingsSourceSuffix, StringComparison.Ordinal)
                ? trimmed
                : trimmed + DrawingsSourceSuffix;
        }

        private static readonly HashSet<string> ExcludedHashKeys = new HashSet<string>(StringComparer.Ordinal)
        {
            "revit",
            "layer",
            "extensions",
            "annotations",
            "content_hash"
        };

        private static readonly HashSet<string> ExcludedGeomHashKeys = new HashSet<string>(StringComparer.Ordinal)
        {
            "revit",
            "layer",
            "extensions",
            "annotations",
            "content_hash",
            "parameters"
        };

        private static readonly HashSet<string> ExcludedCurtainGeomKeys = new HashSet<string>(StringComparer.Ordinal)
        {
            "mullion_parameters",
            "panel_parameters",
            "panel_parameters_by_type"
        };

        public static Schema EnsureSchema()
        {
            var existing = Schema.Lookup(SchemaGuid);
            if (existing != null)
                return existing;

            var builder = new SchemaBuilder(SchemaGuid);
            builder.SetSchemaName(SchemaName);
            builder.SetReadAccessLevel(AccessLevel.Public);
            builder.SetWriteAccessLevel(AccessLevel.Public);
            builder.SetDocumentation("Bimmux element tracking metadata (sync_key, source_id, content_hash, updated_at).");
            builder.AddSimpleField(FieldSyncKey, typeof(string));
            builder.AddSimpleField(FieldSourceId, typeof(string));
            builder.AddSimpleField(FieldContentHash, typeof(string));
            builder.AddSimpleField(FieldUpdatedAt, typeof(string));
            return builder.Finish();
        }

        public static TrackRecord TryRead(Element el)
        {
            if (el == null) return null;
            var schema = Schema.Lookup(SchemaGuid);
            if (schema == null) return null;

            var entity = el.GetEntity(schema);
            if (entity == null || !entity.IsValid())
                return null;

            var syncKey = entity.Get<string>(FieldSyncKey);
            if (string.IsNullOrEmpty(syncKey))
                return null;

            return new TrackRecord
            {
                SyncKey = syncKey,
                SourceId = entity.Get<string>(FieldSourceId) ?? string.Empty,
                ContentHash = entity.Get<string>(FieldContentHash) ?? string.Empty,
                UpdatedAt = entity.Get<string>(FieldUpdatedAt) ?? string.Empty,
                OriginOwner = TryReadOriginOwner(el),
                ElementId = el.Id.Value,
                UniqueId = el.UniqueId ?? string.Empty,
                IsViewOrViewSpecific = el is View || el is Viewport || el.ViewSpecific,
                Element = el
            };
        }

        public static void Write(Element el, string syncKey, string sourceId, string contentHash, string originOwner = null)
        {
            if (el == null) return;
            var schema = EnsureSchema();
            var entity = new Entity(schema);
            entity.Set(FieldSyncKey, syncKey ?? string.Empty);
            entity.Set(FieldSourceId, sourceId ?? string.Empty);
            entity.Set(FieldContentHash, contentHash ?? string.Empty);
            entity.Set(FieldUpdatedAt, DateTime.UtcNow.ToString("O"));
            el.SetEntity(entity);

            if (!string.IsNullOrWhiteSpace(originOwner))
                WriteOriginOwner(el, originOwner);
        }

        public static Schema EnsureOwnershipSchema()
        {
            var existing = Schema.Lookup(OwnershipSchemaGuid);
            if (existing != null)
                return existing;

            var builder = new SchemaBuilder(OwnershipSchemaGuid);
            builder.SetSchemaName(OwnershipSchemaName);
            builder.SetReadAccessLevel(AccessLevel.Public);
            builder.SetWriteAccessLevel(AccessLevel.Public);
            builder.SetDocumentation("Bimmux element origin ownership (adopted_native vs bimmux_created).");
            builder.AddSimpleField(FieldOriginOwner, typeof(string));
            return builder.Finish();
        }

        public static string TryReadOriginOwner(Element el)
        {
            if (el == null) return null;
            var schema = Schema.Lookup(OwnershipSchemaGuid);
            if (schema == null) return null;

            var entity = el.GetEntity(schema);
            if (entity == null || !entity.IsValid())
                return null;

            var owner = entity.Get<string>(FieldOriginOwner);
            return string.IsNullOrWhiteSpace(owner) ? null : owner.Trim();
        }

        /// <summary>
        /// Writes <paramref name="originOwner"/> to <see cref="OwnershipSchemaName"/> while guaranteeing
        /// that an existing <see cref="OriginOwnerAdoptedNative"/> marker is never overwritten.
        /// </summary>
        public static void WriteOriginOwner(Element el, string originOwner)
        {
            if (el == null) return;
            var existing = TryReadOriginOwner(el);
            var effective = ResolveEffectiveOriginOwner(existing, originOwner);
            if (string.IsNullOrWhiteSpace(effective) || string.Equals(existing, effective, StringComparison.Ordinal))
                return;

            var schema = EnsureOwnershipSchema();
            var entity = new Entity(schema);
            entity.Set(FieldOriginOwner, effective);
            el.SetEntity(entity);
        }

        internal static bool IsAdoptedNativeOwner(string originOwner)
        {
            return string.Equals(originOwner?.Trim(), OriginOwnerAdoptedNative, StringComparison.OrdinalIgnoreCase);
        }

        /// <summary>
        /// Pure-managed ownership resolution invariant: once an element is marked <c>adopted_native</c>,
        /// subsequent updates must never downgrade or overwrite it to <c>bimmux_created</c>.
        /// </summary>
        internal static string ResolveEffectiveOriginOwner(string existingOriginOwner, string requestedOriginOwner)
        {
            if (IsAdoptedNativeOwner(existingOriginOwner))
                return OriginOwnerAdoptedNative;
            if (!string.IsNullOrWhiteSpace(requestedOriginOwner))
                return requestedOriginOwner.Trim();
            return string.IsNullOrWhiteSpace(existingOriginOwner) ? null : existingOriginOwner.Trim();
        }

        /// <summary>
        /// Pure-managed decision helper determining which <c>origin_owner</c> value to persist on write.
        /// </summary>
        internal static string DetermineOriginOwnerForWrite(
            string existingOriginOwner,
            bool adoptedByUniqueId,
            bool hadPriorTrackRecord,
            string itemAction)
        {
            if (IsAdoptedNativeOwner(existingOriginOwner))
                return OriginOwnerAdoptedNative;
            if (adoptedByUniqueId && !hadPriorTrackRecord)
                return OriginOwnerAdoptedNative;
            if (string.Equals(itemAction, "adopted", StringComparison.OrdinalIgnoreCase) && !hadPriorTrackRecord)
                return OriginOwnerAdoptedNative;
            if (string.Equals(itemAction, "created", StringComparison.OrdinalIgnoreCase))
                return OriginOwnerBimmuxCreated;
            return string.IsNullOrWhiteSpace(existingOriginOwner) ? null : existingOriginOwner.Trim();
        }

        public static Schema EnsureRampSpecSchema()
        {
            var existing = Schema.Lookup(RampSpecSchemaGuid);
            if (existing != null)
                return existing;

            var builder = new SchemaBuilder(RampSpecSchemaGuid);
            builder.SetSchemaName(RampSpecSchemaName);
            builder.SetReadAccessLevel(AccessLevel.Public);
            builder.SetWriteAccessLevel(AccessLevel.Public);
            builder.SetDocumentation("Bimmux DirectShape ramp specification in Revit internal feet for lossless pull.");
            builder.AddSimpleField(FieldRampSpecJson, typeof(string));
            return builder.Finish();
        }

        public static string TryReadRampSpec(Element el)
        {
            if (el == null) return null;
            var schema = Schema.Lookup(RampSpecSchemaGuid);
            if (schema == null) return null;

            var entity = el.GetEntity(schema);
            if (entity == null || !entity.IsValid())
                return null;

            var json = entity.Get<string>(FieldRampSpecJson);
            return string.IsNullOrWhiteSpace(json) ? null : json;
        }

        public static void WriteRampSpec(Element el, string rampSpecJson)
        {
            if (el == null || string.IsNullOrWhiteSpace(rampSpecJson))
                return;
            var schema = EnsureRampSpecSchema();
            var entity = new Entity(schema);
            entity.Set(FieldRampSpecJson, rampSpecJson);
            el.SetEntity(entity);
        }

        private static Schema EnsureColorOverridesSchema()
        {
            var existing = Schema.Lookup(ColorOverridesSchemaGuid);
            if (existing != null)
                return existing;

            var builder = new SchemaBuilder(ColorOverridesSchemaGuid);
            builder.SetSchemaName(ColorOverridesSchemaName);
            builder.SetReadAccessLevel(AccessLevel.Public);
            builder.SetWriteAccessLevel(AccessLevel.Public);
            builder.SetDocumentation("Elements colored in this view by bimmux apply --colors, per source_id.");
            builder.AddArrayField(FieldColorSourceIds, typeof(string));
            builder.AddArrayField(FieldColorElementIds, typeof(ElementId));
            return builder.Finish();
        }

        private static List<(string SourceId, long ElementId)> ReadColoredElements(View view)
        {
            var schema = Schema.Lookup(ColorOverridesSchemaGuid);
            var entity = schema != null ? view?.GetEntity(schema) : null;
            if (entity == null || !entity.IsValid())
                return new List<(string, long)>();

            var sources = entity.Get<IList<string>>(FieldColorSourceIds);
            var ids = entity.Get<IList<ElementId>>(FieldColorElementIds);
            return sources
                .Zip(ids, (s, id) => (SourceId: s ?? string.Empty, ElementId: id?.Value ?? -1))
                .Where(e => e.ElementId > 0)
                .ToList();
        }

        /// <summary>Elements of <paramref name="sourceId"/> that bimmux colored in this view.</summary>
        public static HashSet<long> ReadColoredElementIds(View view, string sourceId)
        {
            return new HashSet<long>(ReadColoredElements(view)
                .Where(e => string.Equals(e.SourceId, sourceId ?? string.Empty, StringComparison.Ordinal))
                .Select(e => e.ElementId));
        }

        /// <summary>Replaces the list of one source and keeps the lists of the others.</summary>
        public static void WriteColoredElementIds(View view, string sourceId, IEnumerable<long> elementIds)
        {
            var source = sourceId ?? string.Empty;
            var all = MergeColoredElements(ReadColoredElements(view), source, elementIds);
            var schema = EnsureColorOverridesSchema();
            if (all.Count == 0)
            {
                view.DeleteEntity(schema);
                return;
            }
            var entity = new Entity(schema);
            entity.Set<IList<string>>(FieldColorSourceIds, all.Select(e => e.SourceId).ToList());
            entity.Set<IList<ElementId>>(FieldColorElementIds, all.Select(e => new ElementId(e.ElementId)).ToList());
            view.SetEntity(entity);
        }

        internal static List<(string SourceId, long ElementId)> MergeColoredElements(
            IEnumerable<(string SourceId, long ElementId)> stored,
            string sourceId,
            IEnumerable<long> elementIds)
        {
            return stored
                .Where(e => !string.Equals(e.SourceId, sourceId, StringComparison.Ordinal))
                .Concat(elementIds.Distinct().OrderBy(id => id).Select(id => (SourceId: sourceId, ElementId: id)))
                .ToList();
        }

        public static Schema EnsureDrawingSchema()
        {
            var existing = Schema.Lookup(DrawingSchemaGuid);
            if (existing != null)
                return existing;

            var builder = new SchemaBuilder(DrawingSchemaGuid);
            builder.SetSchemaName(DrawingSchemaName);
            builder.SetReadAccessLevel(AccessLevel.Public);
            builder.SetWriteAccessLevel(AccessLevel.Public);
            builder.SetDocumentation("Bimmux IR v0.4 drawing metadata (adopted view flag and optional stable frame_json).");
            builder.AddSimpleField(FieldDrawingAdopted, typeof(bool));
            builder.AddSimpleField(FieldDrawingFrameJson, typeof(string));
            return builder.Finish();
        }

        public static DrawingTrackMeta TryReadDrawingMeta(Element el)
        {
            if (el == null) return null;
            var schema = Schema.Lookup(DrawingSchemaGuid);
            if (schema == null) return null;

            var entity = el.GetEntity(schema);
            if (entity == null || !entity.IsValid())
                return null;

            return new DrawingTrackMeta
            {
                Adopted = entity.Get<bool>(FieldDrawingAdopted),
                FrameJson = entity.Get<string>(FieldDrawingFrameJson) ?? string.Empty
            };
        }

        public static void WriteDrawingMeta(Element el, bool adopted, string frameJson = null)
        {
            if (el == null) return;
            var schema = EnsureDrawingSchema();
            var entity = new Entity(schema);
            entity.Set(FieldDrawingAdopted, adopted);
            entity.Set(FieldDrawingFrameJson, frameJson ?? string.Empty);
            el.SetEntity(entity);
        }

        /// <summary>Forgets an element that bimmux no longer owns but that stays in the model.</summary>
        public static void Clear(Element el)
        {
            if (el == null) return;
            var schema = Schema.Lookup(SchemaGuid);
            if (schema != null)
                el.DeleteEntity(schema);
            var rampSchema = Schema.Lookup(RampSpecSchemaGuid);
            if (rampSchema != null)
                el.DeleteEntity(rampSchema);
            var drawingSchema = Schema.Lookup(DrawingSchemaGuid);
            if (drawingSchema != null)
                el.DeleteEntity(drawingSchema);
        }

        public static Dictionary<string, TrackRecord> ScanTrackedElements(Document doc)
        {
            return ScanTrackedElements(doc, null);
        }

        public static Dictionary<string, TrackRecord> ScanTrackedElements(
            Document doc,
            List<Dictionary<string, object>> warnings)
        {
            var map = new Dictionary<string, TrackRecord>(StringComparer.Ordinal);
            var schema = Schema.Lookup(SchemaGuid);
            if (schema == null)
                return map;

            var grouped = new Dictionary<string, List<TrackRecord>>(StringComparer.Ordinal);
            var filter = new ExtensibleStorageFilter(SchemaGuid);
            var collector = new FilteredElementCollector(doc)
                .WhereElementIsNotElementType()
                .WherePasses(filter);

            foreach (var el in collector)
            {
                var rec = TryRead(el);
                if (rec == null || string.IsNullOrEmpty(rec.SyncKey))
                    continue;

                if (!grouped.TryGetValue(rec.SyncKey, out var list))
                {
                    list = new List<TrackRecord>();
                    grouped[rec.SyncKey] = list;
                }
                list.Add(rec);
            }

            foreach (var kv in grouped.OrderBy(k => k.Key, StringComparer.Ordinal))
            {
                var group = kv.Value;
                if (group.Count == 1)
                {
                    map[kv.Key] = group[0];
                    continue;
                }

                // Deterministically pick lowest ElementId (original tracked element) as primary.
                group.Sort((a, b) => a.ElementId.CompareTo(b.ElementId));
                var primary = group[0];
                map[kv.Key] = primary;

                if (warnings != null)
                {
                    var dupIds = new List<object>(group.Count - 1);
                    var dupIdStrings = new List<string>(group.Count - 1);
                    for (int i = 1; i < group.Count; i++)
                    {
                        dupIds.Add(group[i].ElementId);
                        dupIdStrings.Add(group[i].ElementId.ToString(CultureInfo.InvariantCulture));
                    }

                    warnings.Add(new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["source"] = "element_tracker",
                        ["severity"] = "warning",
                        ["code"] = "DUPLICATE_TRACKED_KEY",
                        ["sync_key"] = primary.SyncKey,
                        ["primary_element_id"] = primary.ElementId,
                        ["duplicate_element_ids"] = dupIds,
                        ["message"] = $"Duplicate BimmuxTrackSchema sync_key '{primary.SyncKey}' found on {group.Count} Revit elements (primary={primary.ElementId}, duplicates=[{string.Join(", ", dupIdStrings)}]). This usually happens when a tracked element is copied manually in Revit."
                    });
                }
            }

            return map;
        }

        /// <summary>
        /// Computes canonical SHA-256 hash matching schema/unix-contract.md.
        /// Uses explicit content_hash if already supplied in the IR element.
        /// </summary>
        public static string GetOrComputeContentHash(Dictionary<string, object> element)
        {
            var provided = JsonCodec.GetString(element, "content_hash");
            if (IsHexString(provided, 64))
                return provided.ToLowerInvariant();

            return ComputeCanonicalHash(element, ExcludedHashKeys);
        }

        /// <summary>
        /// Computes split canonical hashes directly from the IR element dictionary:
        /// - FullHash (64-char hex): all non-excluded fields (excluding annotations)
        /// - GeometryHash (32-char hex): structural/geometry/type fields (excluding parameters and annotations)
        /// - MetaHash (32-char hex): parameters + annotations[].write_parameters in order
        /// Encoded in backward-compatible ExtensibleStorage format: "v2:&lt;full64&gt;:&lt;geom32&gt;:&lt;meta32&gt;".
        /// </summary>
        public static ElementHashes ComputeHashes(
            Dictionary<string, object> element,
            bool includeAnnotationWriteParams = true)
        {
            var fullHash = ComputeCanonicalHash(element, ExcludedHashKeys);
            var geomHash = ComputeCanonicalGeomHash(element, ExcludedGeomHashKeys).Substring(0, 32);
            var metaHash = ComputeMetaHash(element, includeAnnotationWriteParams).Substring(0, 32);
            return new ElementHashes
            {
                FullHash = fullHash,
                GeometryHash = geomHash,
                MetaHash = metaHash,
                Encoded = $"v2:{fullHash}:{geomHash}:{metaHash}"
            };
        }

        /// <summary>
        /// Parses either a v2 structured hash ("v2:&lt;full64&gt;:&lt;geom32&gt;:&lt;meta32&gt;")
        /// or a legacy 64-char hex content_hash from existing .rvt ExtensibleStorage.
        /// </summary>
        public static ElementHashes ParseStoredHash(string stored)
        {
            if (string.IsNullOrWhiteSpace(stored))
            {
                return new ElementHashes
                {
                    FullHash = string.Empty,
                    GeometryHash = null,
                    MetaHash = null,
                    Encoded = string.Empty
                };
            }

            var trimmed = stored.Trim();
            if (trimmed.StartsWith("v2:", StringComparison.OrdinalIgnoreCase))
            {
                var parts = trimmed.Split(':');
                if (parts.Length == 4 &&
                    IsHexString(parts[1], 64) &&
                    IsHexString(parts[2], 32) &&
                    IsHexString(parts[3], 32))
                {
                    var full = parts[1].ToLowerInvariant();
                    var geom = parts[2].ToLowerInvariant();
                    var meta = parts[3].ToLowerInvariant();
                    return new ElementHashes
                    {
                        FullHash = full,
                        GeometryHash = geom,
                        MetaHash = meta,
                        Encoded = $"v2:{full}:{geom}:{meta}"
                    };
                }
            }

            var legacy = trimmed.ToLowerInvariant();
            return new ElementHashes
            {
                FullHash = legacy,
                GeometryHash = null,
                MetaHash = null,
                Encoded = legacy
            };
        }

        public static bool HasAnnotationColors(Dictionary<string, object> element)
        {
            return BimBuilder.ResolveWinningAnnotationColor(element) != null;
        }

        public static bool HasWriteParameters(Dictionary<string, object> element)
        {
            if (element == null || !element.TryGetValue("annotations", out var aObj) || !(aObj is IList<object> annList))
                return false;

            foreach (var item in annList)
            {
                if (item is Dictionary<string, object> ann &&
                    ann.TryGetValue("write_parameters", out var wpObj) &&
                    wpObj is Dictionary<string, object> wpMap &&
                    wpMap.Count > 0)
                {
                    return true;
                }
            }

            return false;
        }

        private static string ComputeCanonicalHash(Dictionary<string, object> dict, HashSet<string> excludedTopLevel)
        {
            var sb = new StringBuilder(512);
            WriteCanonicalDict(dict, sb, excludedTopLevel);
            return Sha256Hex(sb.ToString());
        }

        private static string ComputeCanonicalGeomHash(Dictionary<string, object> dict, HashSet<string> excludedTopLevel)
        {
            var sb = new StringBuilder(512);
            WriteCanonicalGeomDict(dict, sb, excludedTopLevel);
            return Sha256Hex(sb.ToString());
        }

        private static string ComputeMetaHash(Dictionary<string, object> element, bool includeAnnotationWriteParams)
        {
            Dictionary<string, object> paramMap = null;
            if (element != null && element.TryGetValue("parameters", out var pObj) && pObj is Dictionary<string, object> existingParams)
                paramMap = existingParams;
            else
                paramMap = new Dictionary<string, object>(StringComparer.Ordinal);

            var writeParamsList = new List<object>();
            if (includeAnnotationWriteParams &&
                element != null &&
                element.TryGetValue("annotations", out var aObj) &&
                aObj is IList<object> annList)
            {
                foreach (var item in annList)
                {
                    if (item is Dictionary<string, object> ann &&
                        ann.TryGetValue("write_parameters", out var wpObj) &&
                        wpObj is Dictionary<string, object> wpMap &&
                        wpMap.Count > 0)
                    {
                        writeParamsList.Add(wpMap);
                    }
                }
            }

            var metaObj = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["parameters"] = paramMap,
                ["write_parameters"] = writeParamsList
            };

            if (element != null &&
                element.TryGetValue("curtain", out var cwObj) &&
                cwObj is Dictionary<string, object> cwDict)
            {
                if (cwDict.TryGetValue("mullion_parameters", out var mpObj) &&
                    mpObj is Dictionary<string, object> mpMap &&
                    mpMap.Count > 0)
                {
                    metaObj["curtain_mullion_parameters"] = mpMap;
                }
                if (cwDict.TryGetValue("panel_parameters", out var ppObj) &&
                    ppObj is Dictionary<string, object> ppMap &&
                    ppMap.Count > 0)
                {
                    metaObj["curtain_panel_parameters"] = ppMap;
                }
                if (cwDict.TryGetValue("panel_parameters_by_type", out var pbtObj) &&
                    pbtObj is Dictionary<string, object> pbtMap &&
                    pbtMap.Count > 0)
                {
                    metaObj["curtain_panel_parameters_by_type"] = pbtMap;
                }
            }

            var sb = new StringBuilder(256);
            WriteCanonicalDict(metaObj, sb, excludedTopLevel: null);
            return Sha256Hex(sb.ToString());
        }

        private static string Sha256Hex(string input)
        {
            using (var sha = SHA256.Create())
            {
                var bytes = sha.ComputeHash(Encoding.UTF8.GetBytes(input));
                var hex = new StringBuilder(64);
                foreach (var b in bytes)
                    hex.Append(b.ToString("x2", CultureInfo.InvariantCulture));
                return hex.ToString();
            }
        }

        private static bool IsHexString(string s, int expectedLength)
        {
            if (string.IsNullOrEmpty(s) || s.Length != expectedLength)
                return false;

            for (int i = 0; i < s.Length; i++)
            {
                char c = s[i];
                bool isHex = (c >= '0' && c <= '9')
                    || (c >= 'a' && c <= 'f')
                    || (c >= 'A' && c <= 'F');
                if (!isHex)
                    return false;
            }
            return true;
        }

        private static void WriteCanonicalValue(object value, StringBuilder sb)
        {
            if (value == null)
            {
                sb.Append("null");
                return;
            }

            if (value is bool b)
            {
                sb.Append(b ? "true" : "false");
                return;
            }

            if (value is string s)
            {
                WriteJsonString(s, sb);
                return;
            }

            if (value is int || value is long || value is short || value is byte)
            {
                sb.Append(Convert.ToInt64(value, CultureInfo.InvariantCulture).ToString(CultureInfo.InvariantCulture));
                return;
            }

            if (value is double || value is float || value is decimal)
            {
                var raw = Convert.ToDouble(value, CultureInfo.InvariantCulture);
                if (double.IsNaN(raw) || double.IsInfinity(raw))
                {
                    sb.Append("null");
                    return;
                }
                var d = Math.Round(raw, 4, MidpointRounding.AwayFromZero);
                if (d == 0.0) d = 0.0;
                // Match integer formatting if exact whole number or standard invariant decimal
                if (Math.Abs(d - Math.Truncate(d)) < 1e-9 && Math.Abs(d) < 1e15)
                    sb.Append(((long)Math.Truncate(d)).ToString(CultureInfo.InvariantCulture));
                else
                    sb.Append(d.ToString("0.####", CultureInfo.InvariantCulture));
                return;
            }

            if (value is Dictionary<string, object> dict)
            {
                WriteCanonicalDict(dict, sb, excludedTopLevel: null);
                return;
            }

            if (value is IList<object> list)
            {
                sb.Append('[');
                for (int i = 0; i < list.Count; i++)
                {
                    if (i > 0) sb.Append(',');
                    WriteCanonicalValue(list[i], sb);
                }
                sb.Append(']');
                return;
            }

            WriteJsonString(Convert.ToString(value, CultureInfo.InvariantCulture) ?? string.Empty, sb);
        }

        private static void WriteCanonicalGeomDict(Dictionary<string, object> dict, StringBuilder sb, HashSet<string> excludedTopLevel)
        {
            if (dict == null)
            {
                sb.Append("{}");
                return;
            }

            sb.Append('{');
            var keys = dict.Keys
                .Where(k => excludedTopLevel == null || !excludedTopLevel.Contains(k))
                .Where(k =>
                {
                    if (string.Equals(k, "curtain", StringComparison.Ordinal) &&
                        dict[k] is Dictionary<string, object> cwDict)
                    {
                        return cwDict.Keys.Any(ck => !ExcludedCurtainGeomKeys.Contains(ck));
                    }
                    return true;
                })
                .OrderBy(k => k, StringComparer.Ordinal)
                .ToList();

            for (int i = 0; i < keys.Count; i++)
            {
                if (i > 0) sb.Append(',');
                WriteJsonString(keys[i], sb);
                sb.Append(':');
                if (string.Equals(keys[i], "curtain", StringComparison.Ordinal) &&
                    dict[keys[i]] is Dictionary<string, object> cwDict)
                {
                    WriteCanonicalDict(cwDict, sb, ExcludedCurtainGeomKeys);
                    continue;
                }
                WriteCanonicalValue(dict[keys[i]], sb);
            }
            sb.Append('}');
        }

        private static void WriteCanonicalDict(Dictionary<string, object> dict, StringBuilder sb, HashSet<string> excludedTopLevel)
        {
            if (dict == null)
            {
                sb.Append("{}");
                return;
            }

            sb.Append('{');
            var keys = dict.Keys
                .Where(k => excludedTopLevel == null || !excludedTopLevel.Contains(k))
                .OrderBy(k => k, StringComparer.Ordinal)
                .ToList();

            for (int i = 0; i < keys.Count; i++)
            {
                if (i > 0) sb.Append(',');
                WriteJsonString(keys[i], sb);
                sb.Append(':');
                WriteCanonicalValue(dict[keys[i]], sb);
            }
            sb.Append('}');
        }

        private static void WriteJsonString(string s, StringBuilder sb)
        {
            sb.Append('"');
            foreach (char ch in s)
            {
                switch (ch)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\b': sb.Append("\\b"); break;
                    case '\f': sb.Append("\\f"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (ch < 0x20)
                            sb.AppendFormat(CultureInfo.InvariantCulture, "\\u{0:x4}", (int)ch);
                        else
                            sb.Append(ch);
                        break;
                }
            }
            sb.Append('"');
        }
    }
}
