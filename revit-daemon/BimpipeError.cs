using System;
using System.Collections.Generic;
using System.IO;

namespace Bimpipe.RevitDaemon
{
    /// <summary>
    /// Structured, agent-actionable exception carrying a machine-readable error code,
    /// concrete recovery hint, retryability flag, and optional diagnostic context
    /// (e.g. available levels/types, curve length, JSON field path).
    /// </summary>
    internal class BimpipeException : Exception
    {
        public string ErrorCode { get; }
        public string Hint { get; }
        public bool Retryable { get; }
        public string SyncKey { get; }
        public string Field { get; }
        public Dictionary<string, object> Context { get; }

        public BimpipeException(
            string errorCode,
            string message,
            string hint = null,
            bool retryable = false,
            string syncKey = null,
            string field = null,
            Dictionary<string, object> context = null,
            Exception inner = null)
            : base(message, inner)
        {
            ErrorCode = string.IsNullOrWhiteSpace(errorCode) ? "REVIT_API_ERROR" : errorCode;
            Hint = hint;
            Retryable = retryable;
            SyncKey = syncKey;
            Field = field;
            Context = context;
        }

        public Dictionary<string, object> ToErrorDict()
        {
            var dict = new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["code"] = ErrorCode,
                ["message"] = Message ?? string.Empty,
                ["retryable"] = Retryable
            };
            if (!string.IsNullOrWhiteSpace(Hint))
                dict["hint"] = Hint;
            if (!string.IsNullOrWhiteSpace(SyncKey))
                dict["sync_key"] = SyncKey;
            if (!string.IsNullOrWhiteSpace(Field))
                dict["field"] = Field;
            if (Context != null && Context.Count > 0)
                dict["context"] = Context;
            return dict;
        }

        /// <summary>
        /// Classifies raw .NET / Revit API exceptions into structured BimpipeExceptions with concrete agent hints.
        /// </summary>
        public static BimpipeException Classify(Exception ex, string syncKey = null)
        {
            if (ex is BimpipeException be)
            {
                if (!string.IsNullOrEmpty(syncKey) && string.IsNullOrEmpty(be.SyncKey))
                {
                    return new BimpipeException(be.ErrorCode, be.Message, be.Hint, be.Retryable, syncKey, be.Field, be.Context, be);
                }
                return be;
            }

            if (ex is PathTooLongException)
            {
                return new BimpipeException(
                    "MAX_PATH_EXCEEDED",
                    ex.Message,
                    hint: "Use a shorter --out directory or shorter naming pattern (Windows .NET 4.8 MAX_PATH is 260 chars).",
                    retryable: false,
                    syncKey: syncKey,
                    inner: ex);
            }

            if (ex is NotSupportedException)
            {
                return new BimpipeException(
                    "UNSUPPORTED_OPERATION",
                    ex.Message,
                    hint: "Check supported IR element kinds in schema/scene-ir.v0.1.json or schema/scene-ir.v0.2.json.",
                    retryable: false,
                    syncKey: syncKey,
                    inner: ex);
            }

            string msg = ex?.Message ?? string.Empty;
            string lo = msg.ToLowerInvariant();

            if (lo.Contains("no active revit document"))
            {
                return new BimpipeException(
                    "NO_ACTIVE_DOCUMENT",
                    msg,
                    hint: "Open or create a Revit project first via 'bimpipe doc open <file.rvt>' or 'bimpipe doc new --save <file.rvt>'.",
                    retryable: false,
                    syncKey: syncKey,
                    inner: ex);
            }

            if (lo.Contains("too short") || lo.Contains("short-curve") || lo.Contains("short curve"))
            {
                return new BimpipeException(
                    "SHORT_CURVE",
                    msg,
                    hint: "Remove or merge curve segments shorter than ~1 mm (Revit ShortCurveTolerance ~0.8 mm).",
                    retryable: false,
                    syncKey: syncKey,
                    field: "curve",
                    inner: ex);
            }

            if (lo.Contains("curveloop") || lo.Contains("curve loop") || lo.Contains("contiguous") || lo.Contains("not closed"))
            {
                return new BimpipeException(
                    "UNCLOSED_LOOP",
                    msg,
                    hint: "Ensure boundary/profile curves form a closed, non-self-intersecting head-to-tail loop within 1 mm tolerance.",
                    retryable: false,
                    syncKey: syncKey,
                    field: "boundary",
                    inner: ex);
            }

            if (lo.Contains("read-only") || lo.Contains("readonly") || lo.Contains("cannot be modified"))
            {
                return new BimpipeException(
                    "DOCUMENT_READ_ONLY",
                    msg,
                    hint: "The Revit document or parameter is read-only (or locked by another worksharing user).",
                    retryable: false,
                    syncKey: syncKey,
                    inner: ex);
            }

            if (lo.Contains("260") && (lo.Contains("path") || lo.Contains("знаков") || lo.Contains("путь")))
            {
                return new BimpipeException(
                    "MAX_PATH_EXCEEDED",
                    msg,
                    hint: "Shorten --out path or file naming template so full path stays below 250 characters.",
                    retryable: false,
                    syncKey: syncKey,
                    inner: ex);
            }

            if (ex is ArgumentException)
            {
                return new BimpipeException(
                    "INVALID_PARAMS",
                    msg,
                    hint: "Verify required geometry/parameter fields against schema/scene-ir.v0.1.json or schema/scene-ir.v0.2.json.",
                    retryable: false,
                    syncKey: syncKey,
                    inner: ex);
            }

            return new BimpipeException(
                "REVIT_API_ERROR",
                msg,
                hint: "Inspect 'bimpipe logs --errors --daemon' for the full Revit stack trace.",
                retryable: false,
                syncKey: syncKey,
                inner: ex);
        }
    }
}
