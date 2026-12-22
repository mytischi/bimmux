using System;
using System.Collections;
using System.Collections.Generic;
#if NET8_0_OR_GREATER
using System.Text.Encodings.Web;
using System.Text.Json;
#else
using System.Web.Script.Serialization;
#endif

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Zero-external-dependency JSON codec: uses built-in System.Text.Json on .NET 8 (Revit 2026)
    /// and GAC System.Web.Extensions JavaScriptSerializer on .NET Framework 4.8 (Revit 2024)
    /// to avoid DLL version conflicts inside Revit's default AppDomain.
    /// </summary>
    internal static class JsonCodec
    {
#if NET8_0_OR_GREATER
        private static readonly JsonSerializerOptions CompactOptions = new JsonSerializerOptions
        {
            WriteIndented = false,
            Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping
        };

        public static string Serialize(object value)
        {
            return JsonSerializer.Serialize(value, CompactOptions);
        }

        public static Dictionary<string, object> DeserializeObject(string json)
        {
            if (string.IsNullOrWhiteSpace(json))
                return new Dictionary<string, object>(StringComparer.Ordinal);

            using (var doc = JsonDocument.Parse(json))
            {
                if (doc.RootElement.ValueKind != JsonValueKind.Object)
                    throw new FormatException("JSON root must be an object.");

                return (Dictionary<string, object>)ConvertElement(doc.RootElement);
            }
        }

        private static object ConvertElement(JsonElement el)
        {
            switch (el.ValueKind)
            {
                case JsonValueKind.Object:
                    var dict = new Dictionary<string, object>(StringComparer.Ordinal);
                    foreach (var prop in el.EnumerateObject())
                        dict[prop.Name] = ConvertElement(prop.Value);
                    return dict;

                case JsonValueKind.Array:
                    var list = new List<object>();
                    foreach (var item in el.EnumerateArray())
                        list.Add(ConvertElement(item));
                    return list;

                case JsonValueKind.String:
                    return el.GetString();

                case JsonValueKind.Number:
                    if (el.TryGetInt64(out var l)) return l;
                    return el.GetDouble();

                case JsonValueKind.True:
                    return true;

                case JsonValueKind.False:
                    return false;

                default:
                    return null;
            }
        }
#else
        private static JavaScriptSerializer CreateSerializer()
        {
            return new JavaScriptSerializer
            {
                MaxJsonLength = int.MaxValue,
                RecursionLimit = 128
            };
        }

        public static string Serialize(object value)
        {
            return CreateSerializer().Serialize(value);
        }

        public static Dictionary<string, object> DeserializeObject(string json)
        {
            if (string.IsNullOrWhiteSpace(json))
                return new Dictionary<string, object>(StringComparer.Ordinal);

            var raw = CreateSerializer().DeserializeObject(json);
            if (!(raw is IDictionary dict))
                throw new FormatException("JSON root must be an object.");

            return NormalizeDictionary(dict);
        }

        private static Dictionary<string, object> NormalizeDictionary(IDictionary raw)
        {
            var result = new Dictionary<string, object>(StringComparer.Ordinal);
            foreach (DictionaryEntry entry in raw)
            {
                var key = Convert.ToString(entry.Key) ?? string.Empty;
                result[key] = NormalizeValue(entry.Value);
            }
            return result;
        }

        private static object NormalizeValue(object value)
        {
            if (value == null) return null;
            if (value is IDictionary dict) return NormalizeDictionary(dict);
            if (value is object[] arr)
            {
                var list = new List<object>(arr.Length);
                foreach (var item in arr) list.Add(NormalizeValue(item));
                return list;
            }
            if (value is ArrayList al)
            {
                var list = new List<object>(al.Count);
                foreach (var item in al) list.Add(NormalizeValue(item));
                return list;
            }
            if (value is decimal dec) return (double)dec;
            return value;
        }
#endif

        public static string GetString(Dictionary<string, object> dict, string key, string fallback = null)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            return Convert.ToString(val) ?? fallback;
        }

        public static int GetInt(Dictionary<string, object> dict, string key, int fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToInt32(val); }
            catch { return fallback; }
        }

        public static bool GetBool(Dictionary<string, object> dict, string key, bool fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToBoolean(val); }
            catch { return fallback; }
        }

        public static Dictionary<string, object> GetObject(Dictionary<string, object> dict, string key)
        {
            if (dict != null && dict.TryGetValue(key, out var val) && val is Dictionary<string, object> sub)
                return sub;
            return new Dictionary<string, object>(StringComparer.Ordinal);
        }

        /// <summary>The object under <paramref name="key"/>, or null when it is absent: <see cref="GetObject"/> gives an empty one.</summary>
        public static Dictionary<string, object> FindObject(Dictionary<string, object> dict, string key)
        {
            return dict != null && dict.TryGetValue(key, out var val) ? val as Dictionary<string, object> : null;
        }
    }
}
