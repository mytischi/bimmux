using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.ExtensibleStorage;

namespace Bimpipe.RevitDaemon
{
    internal sealed class TrackRecord
    {
        public string SyncKey { get; set; }
        public string SourceId { get; set; }
        public string ContentHash { get; set; }
        public string UpdatedAt { get; set; }
        public long ElementId { get; set; }
        public string UniqueId { get; set; }
        public Element Element { get; set; }
    }

    /// <summary>
    /// Stores and queries bimpipe element tracking metadata in Revit ExtensibleStorage
    /// so sync_key <-> UniqueId + content_hash survive restarts, crashes, and worksharing.
    /// </summary>
    internal static class ElementTracker
    {
        public static readonly Guid SchemaGuid = new Guid("D4B19C82-7A3E-4E21-9B10-5F2A8C1D0001");
        private const string SchemaName = "BimpipeTrackSchema";
        private const string FieldSyncKey = "sync_key";
        private const string FieldSourceId = "source_id";
        private const string FieldContentHash = "content_hash";
        private const string FieldUpdatedAt = "updated_at";

        private static readonly HashSet<string> ExcludedHashKeys = new HashSet<string>(StringComparer.Ordinal)
        {
            "revit",
            "layer",
            "extensions",
            "annotations",
            "content_hash"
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
            builder.SetDocumentation("Bimpipe element tracking metadata (sync_key, source_id, content_hash, updated_at).");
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
                ElementId = el.Id.Value,
                UniqueId = el.UniqueId ?? string.Empty,
                Element = el
            };
        }

        public static void Write(Element el, string syncKey, string sourceId, string contentHash)
        {
            if (el == null) return;
            var schema = EnsureSchema();
            var entity = new Entity(schema);
            entity.Set(FieldSyncKey, syncKey ?? string.Empty);
            entity.Set(FieldSourceId, sourceId ?? string.Empty);
            entity.Set(FieldContentHash, contentHash ?? string.Empty);
            entity.Set(FieldUpdatedAt, DateTime.UtcNow.ToString("O"));
            el.SetEntity(entity);
        }

        public static Dictionary<string, TrackRecord> ScanTrackedElements(Document doc)
        {
            var map = new Dictionary<string, TrackRecord>(StringComparer.Ordinal);
            var schema = Schema.Lookup(SchemaGuid);
            if (schema == null)
                return map;

            var filter = new ExtensibleStorageFilter(SchemaGuid);
            var collector = new FilteredElementCollector(doc)
                .WhereElementIsNotElementType()
                .WherePasses(filter);

            foreach (var el in collector)
            {
                var rec = TryRead(el);
                if (rec != null && !string.IsNullOrEmpty(rec.SyncKey))
                    map[rec.SyncKey] = rec;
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
            if (!string.IsNullOrEmpty(provided) && provided.Length == 64)
                return provided.ToLowerInvariant();

            var sb = new StringBuilder(512);
            WriteCanonicalDict(element, sb, excludeTopLevel: true);

            using (var sha = SHA256.Create())
            {
                var bytes = sha.ComputeHash(Encoding.UTF8.GetBytes(sb.ToString()));
                var hex = new StringBuilder(64);
                foreach (var b in bytes)
                    hex.Append(b.ToString("x2", CultureInfo.InvariantCulture));
                return hex.ToString();
            }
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
                var d = Math.Round(Convert.ToDouble(value, CultureInfo.InvariantCulture), 4, MidpointRounding.AwayFromZero);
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
                WriteCanonicalDict(dict, sb, excludeTopLevel: false);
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

        private static void WriteCanonicalDict(Dictionary<string, object> dict, StringBuilder sb, bool excludeTopLevel)
        {
            sb.Append('{');
            var keys = dict.Keys
                .Where(k => !excludeTopLevel || !ExcludedHashKeys.Contains(k))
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
