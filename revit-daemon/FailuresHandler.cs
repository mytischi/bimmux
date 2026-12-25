using System;
using System.Collections.Generic;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Automatically suppresses non-critical Revit warnings during bimmux transactions
    /// and collects all warnings/errors as structured records returned to the CLI.
    /// </summary>
    internal sealed class BimmuxFailuresPreprocessor : IFailuresPreprocessor
    {
        private readonly bool _autoResolveErrors;
        public List<Dictionary<string, object>> CapturedWarnings { get; } = new List<Dictionary<string, object>>();
        public List<Dictionary<string, object>> CapturedErrors { get; } = new List<Dictionary<string, object>>();

        public BimmuxFailuresPreprocessor(bool autoResolveErrors = false)
        {
            _autoResolveErrors = autoResolveErrors;
        }

        public FailureProcessingResult PreprocessFailures(FailuresAccessor failuresAccessor)
        {
            var messages = failuresAccessor.GetFailureMessages();
            if (messages == null || messages.Count == 0)
                return FailureProcessingResult.Continue;

            bool hasUnresolvedError = false;

            foreach (var fma in messages)
            {
                // Read everything first: a message is no longer valid after DeleteWarning or ResolveFailure, reading it
                // then throws, and Revit rolls the whole transaction back because of one harmless warning.
                var severity = fma.GetSeverity();
                string failureId = fma.GetFailureDefinitionId()?.Guid.ToString() ?? string.Empty;
                string message = fma.GetDescriptionText() ?? string.Empty;
                var failingIds = new List<long>();
                foreach (var id in fma.GetFailingElementIds())
                {
                    failingIds.Add(id.Value);
                }

                string actionTaken = "recorded";

                if (severity == FailureSeverity.Warning)
                {
                    failuresAccessor.DeleteWarning(fma);
                    actionTaken = "deleted_warning";
                }
                else if (severity == FailureSeverity.Error)
                {
                    if (_autoResolveErrors && fma.HasResolutions())
                    {
                        failuresAccessor.ResolveFailure(fma);
                        actionTaken = "resolved_error";
                    }
                    else
                    {
                        hasUnresolvedError = true;
                        actionTaken = "rollback_required";
                    }
                }

                var record = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["source"] = "revit_failure_preprocessor",
                    ["severity"] = severity.ToString().ToLowerInvariant(),
                    ["failure_id"] = failureId,
                    ["message"] = message,
                    ["element_ids"] = failingIds,
                    ["action"] = actionTaken
                };
                CapturedWarnings.Add(record);
                if (severity != FailureSeverity.Warning)
                    CapturedErrors.Add(record);
            }

            if (hasUnresolvedError)
                return FailureProcessingResult.ProceedWithRollBack;

            return _autoResolveErrors
                ? FailureProcessingResult.ProceedWithCommit
                : FailureProcessingResult.Continue;
        }
    }
}
