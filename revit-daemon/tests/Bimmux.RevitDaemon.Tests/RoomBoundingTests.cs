using System;
using System.Collections.Generic;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class RoomBoundingTests
    {
        [Theory]
        [InlineData("wall", true)]
        [InlineData("WALL", true)]
        [InlineData("floor", true)]
        [InlineData("ceiling", true)]
        [InlineData("roof", true)]
        [InlineData("column", true)]
        [InlineData("beam", false)]
        [InlineData("level", false)]
        [InlineData("room", false)]
        [InlineData("", false)]
        [InlineData(null, false)]
        public void SupportsRoomBoundingKind_MatchesExpectedKinds(string kind, bool expected)
        {
            Assert.Equal(expected, RoomBoundingHelper.SupportsRoomBoundingKind(kind));
        }

        [Fact]
        public void ResolveDesiredRoomBounding_DefaultsToTrueWhenOmittedOrNull()
        {
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(null));
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)));
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = null
            }));
        }

        [Fact]
        public void ResolveDesiredRoomBounding_ParsesBooleansIntegersAndStrings()
        {
            Assert.False(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = false
            }));
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = true
            }));
            Assert.False(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = 0
            }));
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = 1L
            }));
            Assert.False(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = "false"
            }));
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = "TRUE"
            }));
            // Unparseable falls back safely to default true
            Assert.True(RoomBoundingHelper.ResolveDesiredRoomBounding(new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["room_bounding"] = "not-a-bool"
            }));
        }

        [Fact]
        public void RevitIntConversion_MapsTrueToOneAndFalseToZero()
        {
            Assert.Equal(1, RoomBoundingHelper.ToRevitParamInt(true));
            Assert.Equal(0, RoomBoundingHelper.ToRevitParamInt(false));
            Assert.True(RoomBoundingHelper.FromRevitParamInt(1));
            Assert.False(RoomBoundingHelper.FromRevitParamInt(0));
        }

        [Fact]
        public void ComputeParameterDelta_RespectsAvailabilityReadOnlyAndCurrentValue()
        {
            // Missing parameter -> skip
            var (writeMissing, targetMissing) = RoomBoundingHelper.ComputeParameterDelta(false, null, isParameterAvailable: false, isReadOnly: false);
            Assert.False(writeMissing);
            Assert.Equal(0, targetMissing);

            // Read-only parameter -> skip
            var (writeRo, targetRo) = RoomBoundingHelper.ComputeParameterDelta(false, 1, isParameterAvailable: true, isReadOnly: true);
            Assert.False(writeRo);
            Assert.Equal(0, targetRo);

            // Already matching current value -> idempotent skip
            var (writeSameFalse, _) = RoomBoundingHelper.ComputeParameterDelta(false, 0, isParameterAvailable: true, isReadOnly: false);
            Assert.False(writeSameFalse);
            var (writeSameTrue, _) = RoomBoundingHelper.ComputeParameterDelta(true, 1, isParameterAvailable: true, isReadOnly: false);
            Assert.False(writeSameTrue);

            // Differs -> write target value
            var (writeTrueToFalse, target0) = RoomBoundingHelper.ComputeParameterDelta(false, 1, isParameterAvailable: true, isReadOnly: false);
            Assert.True(writeTrueToFalse);
            Assert.Equal(0, target0);

            var (writeFalseToTrue, target1) = RoomBoundingHelper.ComputeParameterDelta(true, 0, isParameterAvailable: true, isReadOnly: false);
            Assert.True(writeFalseToTrue);
            Assert.Equal(1, target1);

            // Unknown current value (null) -> write target value
            var (writeUnknown, targetUnknown) = RoomBoundingHelper.ComputeParameterDelta(false, null, isParameterAvailable: true, isReadOnly: false);
            Assert.True(writeUnknown);
            Assert.Equal(0, targetUnknown);
        }

        [Fact]
        public void ApplyPulledRoomBoundingField_EmitsFalseOnlyAndOmitsTrueOrNull()
        {
            var fieldsFalse = new Dictionary<string, object>(StringComparer.Ordinal);
            RoomBoundingHelper.ApplyPulledRoomBoundingField(fieldsFalse, false);
            Assert.True(fieldsFalse.TryGetValue("room_bounding", out var val));
            Assert.Equal(false, val);

            var fieldsTrue = new Dictionary<string, object>(StringComparer.Ordinal);
            RoomBoundingHelper.ApplyPulledRoomBoundingField(fieldsTrue, true);
            Assert.False(fieldsTrue.ContainsKey("room_bounding"));

            var fieldsNull = new Dictionary<string, object>(StringComparer.Ordinal);
            RoomBoundingHelper.ApplyPulledRoomBoundingField(fieldsNull, null);
            Assert.False(fieldsNull.ContainsKey("room_bounding"));

            // Null dictionary does not throw
            RoomBoundingHelper.ApplyPulledRoomBoundingField(null, false);
        }
    }
}
