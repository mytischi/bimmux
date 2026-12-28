using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    /// <summary>
    /// Headless unit tests for ARC-212: winning annotation color, plan/apply parity with --no-annotations and
    /// removal of colors whose annotation is gone. Zero RevitAPI.dll runtime dependency.
    /// </summary>
    public class AnnotationColorsTests
    {
        private static Dictionary<string, object> Map(params (string Key, object Value)[] items) =>
            items.ToDictionary(i => i.Key, i => i.Value, StringComparer.Ordinal);

        private static List<object> Rgb(params object[] channels) => channels.ToList();

        private static Dictionary<string, object> El(params object[] annotations) =>
            Map(("sync_key", "wall/W1"), ("kind", "wall"), ("height", 3000.0), ("annotations", annotations.ToList()));

        [Theory]
        [InlineData("critical", 4)]
        [InlineData("FATAL", 4)]
        [InlineData("error", 4)]
        [InlineData(" fail ", 4)]
        [InlineData("warn", 3)]
        [InlineData("Warning", 3)]
        [InlineData("info", 2)]
        [InlineData("notice", 2)]
        [InlineData("ok", 1)]
        [InlineData("pass", 1)]
        [InlineData("other", 0)]
        [InlineData("", 0)]
        [InlineData(null, 0)]
        public void SeverityRank_MatchesTheSharedOrder(string label, int rank)
        {
            Assert.Equal(rank, BimBuilder.AnnotationSeverityRank(label));
        }

        [Fact]
        public void WinningColor_TakesTheMostSevereAnnotationWhateverTheOrder()
        {
            var fail = Map(("status", "fail"), ("color_rgb", Rgb(255, 0, 0)));
            var warn = Map(("status", "warn"), ("color_rgb", Rgb(255, 165, 0)));
            var ok = Map(("status", "ok"), ("color_rgb", Rgb(0, 255, 0)));
            var unknown = Map(("color_rgb", Rgb(1, 1, 1)));

            Assert.Equal(((byte)255, (byte)0, (byte)0), BimBuilder.ResolveWinningAnnotationColor(El(fail, warn, ok, unknown)));
            Assert.Equal(((byte)255, (byte)0, (byte)0), BimBuilder.ResolveWinningAnnotationColor(El(unknown, ok, warn, fail)));
            Assert.Equal(((byte)1, (byte)1, (byte)1), BimBuilder.ResolveWinningAnnotationColor(El(unknown)));
        }

        [Fact]
        public void WinningColor_FirstWinsOnTiesAndSeverityGoesBeforeStatus()
        {
            var first = Map(("status", "fail"), ("color_rgb", Rgb(10, 0, 0)));
            var second = Map(("severity", "critical"), ("color_rgb", Rgb(20, 0, 0)));
            Assert.Equal(((byte)10, (byte)0, (byte)0), BimBuilder.ResolveWinningAnnotationColor(El(first, second)));

            var softened = Map(("severity", "info"), ("status", "fail"), ("color_rgb", Rgb(30, 0, 0)));
            var warn = Map(("status", "warn"), ("color_rgb", Rgb(40, 0, 0)));
            Assert.Equal(((byte)40, (byte)0, (byte)0), BimBuilder.ResolveWinningAnnotationColor(El(softened, warn)));
        }

        [Fact]
        public void WinningColor_ClampsChannelsAndSkipsUnusableColors()
        {
            var wild = Map(("status", "warn"), ("color_rgb", Rgb(300, -5L, 127.6)));
            Assert.Equal(((byte)255, (byte)0, (byte)128), BimBuilder.ResolveWinningAnnotationColor(El(wild)));
            var huge = Map(("status", "warn"), ("color_rgb", Rgb(long.MaxValue, double.NegativeInfinity, "12")));
            Assert.Equal(((byte)255, (byte)0, (byte)12), BimBuilder.ResolveWinningAnnotationColor(El(huge)));

            // A more severe annotation without a usable color does not hide a valid one.
            Assert.Equal(((byte)255, (byte)0, (byte)128), BimBuilder.ResolveWinningAnnotationColor(El(
                Map(("status", "fail")),
                Map(("status", "fail"), ("color_rgb", Rgb(1, 2))),
                Map(("status", "fail"), ("color_rgb", Rgb("red", 0, 0))),
                Map(("status", "fail"), ("color_rgb", Rgb(null, 0, 0))),
                Map(("status", "fail"), ("color_rgb", Rgb(double.NaN, 0, 0))),
                "not an annotation",
                wild)));

            Assert.Null(BimBuilder.ResolveWinningAnnotationColor(null));
            Assert.Null(BimBuilder.ResolveWinningAnnotationColor(Map(("sync_key", "w"))));
            Assert.Null(BimBuilder.ResolveWinningAnnotationColor(El(Map(("status", "fail")))));
        }

        [Fact]
        public void PlanNoAnnotations_ShowsNoDriftAfterApplyNoAnnotations()
        {
            var el = El(Map(("status", "fail"), ("write_parameters", Map(("Check", "fail")))));

            foreach (bool applyAnnotations in new[] { true, false })
            {
                var stored = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: applyAnnotations);
                Assert.Equal("noop", SyncEngine.PlanActionForTracked(stored.Encoded, el, stored, applyAnnotations));

                var other = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: !applyAnnotations);
                Assert.Equal("update_params", SyncEngine.PlanActionForTracked(stored.Encoded, el, other, !applyAnnotations));
            }
        }

        [Fact]
        public void PlanActionForTracked_LegacyHashAndGeometryChange()
        {
            var el = El(Map(("status", "fail"), ("write_parameters", Map(("Check", "fail")))));
            var hashes = ElementTracker.ComputeHashes(el, includeAnnotationWriteParams: false);

            // A legacy hash says nothing about write_parameters, so they count as drift only when they are applied.
            Assert.Equal("noop", SyncEngine.PlanActionForTracked(hashes.FullHash, el, hashes, applyAnnotations: false));
            Assert.Equal("update_params", SyncEngine.PlanActionForTracked(hashes.FullHash, el, hashes, applyAnnotations: true));

            var higher = new Dictionary<string, object>(el, StringComparer.Ordinal) { ["height"] = 3600.0 };
            var changed = ElementTracker.ComputeHashes(higher, includeAnnotationWriteParams: false);
            Assert.Equal("update", SyncEngine.PlanActionForTracked(hashes.Encoded, higher, changed, applyAnnotations: false));
            Assert.Equal("update", SyncEngine.PlanActionForTracked(string.Empty, el, hashes, applyAnnotations: false));
        }

        [Fact]
        public void Colors_NeverTriggerAGeometryRebuild()
        {
            var el = El(Map(("status", "fail"), ("color_rgb", Rgb(255, 0, 0))));
            var hashes = ElementTracker.ComputeHashes(el);
            string Classify(bool colorsRequested) => SyncEngine.ClassifyTrackedAction(
                hasLiveElement: true,
                storedHashEncoded: hashes.Encoded,
                currentHashes: hashes,
                applyAnnotations: true,
                hasWriteParams: false,
                colorsRequested: colorsRequested);

            Assert.Equal("updated_params_only", Classify(true));
            // The view already shows the color: colorsRequested is false and the element stays untouched.
            Assert.Equal("noop", Classify(false));
        }

        [Fact]
        public void StaleColors_AreThoseWithoutAColorInsideTheScope()
        {
            var previous = new long[] { 30, 10, 20, 40, 10 };
            var keep = new HashSet<long> { 20 };
            Assert.Equal(new long[] { 10, 30, 40 }, BimBuilder.ComputeStaleColoredIds(previous, keep, _ => true));
            Assert.Equal(new long[] { 10 }, BimBuilder.ComputeStaleColoredIds(previous, keep, id => id < 25));
            Assert.Empty(BimBuilder.ComputeStaleColoredIds(null, keep, _ => true));
        }

        [Fact]
        public void ColorScope_WithOnlyPatternsLeavesOtherElementsAlone()
        {
            var irKeys = new HashSet<string> { "wall/W1", "level/L1" };
            var only = new List<string> { "wall/*" };

            Assert.True(BimBuilder.IsInColorScope("door/D1", irKeys, null));
            Assert.True(BimBuilder.IsInColorScope(null, irKeys, new List<string>()));
            Assert.True(BimBuilder.IsInColorScope("level/L1", irKeys, only));
            Assert.True(BimBuilder.IsInColorScope("wall/gone", irKeys, only));
            Assert.False(BimBuilder.IsInColorScope("door/D1", irKeys, only));
            Assert.False(BimBuilder.IsInColorScope(null, irKeys, only));
        }

        [Fact]
        public void ColoredElements_ReplaceOneSourceAndKeepTheOthers()
        {
            var stored = new List<(string SourceId, long ElementId)> { ("a", 1), ("b", 2), ("a", 3) };
            Assert.Equal(
                new List<(string, long)> { ("b", 2), ("a", 4), ("a", 5) },
                ElementTracker.MergeColoredElements(stored, "a", new long[] { 5, 4, 5 }));
            Assert.Equal(
                new List<(string, long)> { ("b", 2) },
                ElementTracker.MergeColoredElements(stored, "a", new long[0]));
        }

        [Fact]
        public void ApplyBatch_KeepsTheColoredViewInTheResumeToken()
        {
            var first = ApplyBatch.FromParams(new Dictionary<string, object> { ["batch_budget_ms"] = 1000 });
            Assert.Equal(0, first.ColorViewId);
            first.ColorViewId = 5000000000L;
            first.StopAt("elements");

            var next = ApplyBatch.FromParams(new Dictionary<string, object>
            {
                ["resume"] = first.ToResult(10)["resume"]
            });
            Assert.Equal(5000000000L, next.ColorViewId);
        }
    }
}
