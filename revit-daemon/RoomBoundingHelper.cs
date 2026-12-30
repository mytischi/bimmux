using System;
using System.Collections.Generic;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed and Revit API helper for preserving the Scene IR <c>room_bounding</c> flag
    /// (<see cref="BuiltInParameter.WALL_ATTR_ROOM_BOUNDING"/>) across walls (including curtain and
    /// profiled walls), floors, ceilings, roofs, and columns during apply, pull, and verify extraction.
    /// </summary>
    internal static class RoomBoundingHelper
    {
        public const string IrFieldName = "room_bounding";
        public const bool DefaultRoomBounding = true;

        /// <summary>
        /// Returns true when the IR element kind supports <c>room_bounding</c>.
        /// </summary>
        internal static bool SupportsRoomBoundingKind(string kind)
        {
            if (string.IsNullOrWhiteSpace(kind))
                return false;

            switch (kind.Trim().ToLowerInvariant())
            {
                case "wall":
                case "floor":
                case "ceiling":
                case "roof":
                case "column":
                    return true;
                default:
                    return false;
            }
        }

        /// <summary>
        /// Resolves the desired <c>room_bounding</c> boolean from an IR element dictionary.
        /// Defaults to <c>true</c> when omitted, null, or unparseable.
        /// </summary>
        internal static bool ResolveDesiredRoomBounding(Dictionary<string, object> el)
        {
            if (el == null || !el.TryGetValue(IrFieldName, out var raw) || raw == null)
                return DefaultRoomBounding;
            if (raw is bool b)
                return b;
            if (raw is int i)
                return i != 0;
            if (raw is long l)
                return l != 0;
            if (raw is string s && bool.TryParse(s.Trim(), out bool parsed))
                return parsed;
            return DefaultRoomBounding;
        }

        /// <summary>
        /// Converts a boolean <c>room_bounding</c> flag to Revit's integer parameter value (1 or 0).
        /// </summary>
        internal static int ToRevitParamInt(bool roomBounding) => roomBounding ? 1 : 0;

        /// <summary>
        /// Converts Revit's <see cref="BuiltInParameter.WALL_ATTR_ROOM_BOUNDING"/> integer value to boolean.
        /// </summary>
        internal static bool FromRevitParamInt(int rawValue) => rawValue != 0;

        /// <summary>
        /// Computes whether <see cref="BuiltInParameter.WALL_ATTR_ROOM_BOUNDING"/> should be written
        /// and what integer value (0 or 1) should be applied.
        /// </summary>
        internal static (bool ShouldWrite, int TargetIntValue) ComputeParameterDelta(
            bool desiredRoomBounding,
            int? currentParamInt,
            bool isParameterAvailable,
            bool isReadOnly)
        {
            int target = ToRevitParamInt(desiredRoomBounding);
            if (!isParameterAvailable || isReadOnly)
                return (false, target);
            if (currentParamInt.HasValue && currentParamInt.Value == target)
                return (false, target);
            return (true, target);
        }

        /// <summary>
        /// Emits <c>room_bounding: false</c> into pulled IR fields when Revit reports non-room-bounding.
        /// Omits the key when true (default) or unavailable to keep pulled IR compact and compatible.
        /// </summary>
        internal static void ApplyPulledRoomBoundingField(Dictionary<string, object> fields, bool? actualRoomBounding)
        {
            if (fields == null)
                return;
            if (actualRoomBounding.HasValue && !actualRoomBounding.Value)
                fields[IrFieldName] = false;
        }

        /// <summary>
        /// Applies the IR <c>room_bounding</c> flag to a Revit element via
        /// <see cref="BuiltInParameter.WALL_ATTR_ROOM_BOUNDING"/>.
        /// Silently skips when the element is invalid or the parameter is missing, non-integer, or read-only.
        /// </summary>
        internal static bool TryApplyToElement(Element elem, Dictionary<string, object> el)
        {
            if (elem == null || !elem.IsValidObject)
                return false;

            bool desired = ResolveDesiredRoomBounding(el);
            Parameter param;
            try
            {
                param = elem.get_Parameter(BuiltInParameter.WALL_ATTR_ROOM_BOUNDING);
            }
            catch
            {
                return false;
            }

            if (param == null || param.StorageType != StorageType.Integer)
                return false;

            int? currentVal = param.HasValue ? (int?)param.AsInteger() : null;
            var (shouldWrite, targetInt) = ComputeParameterDelta(
                desired,
                currentVal,
                isParameterAvailable: true,
                isReadOnly: param.IsReadOnly);

            if (!shouldWrite)
                return false;

            try
            {
                return param.Set(targetInt);
            }
            catch
            {
                return false;
            }
        }

        /// <summary>
        /// Reads <see cref="BuiltInParameter.WALL_ATTR_ROOM_BOUNDING"/> from a Revit element.
        /// Returns <c>null</c> when the parameter is unavailable or does not carry an integer value.
        /// </summary>
        internal static bool? TryReadFromElement(Element elem)
        {
            if (elem == null || !elem.IsValidObject)
                return null;

            try
            {
                var param = elem.get_Parameter(BuiltInParameter.WALL_ATTR_ROOM_BOUNDING);
                if (param == null || !param.HasValue || param.StorageType != StorageType.Integer)
                    return null;
                return FromRevitParamInt(param.AsInteger());
            }
            catch
            {
                return null;
            }
        }
    }
}
