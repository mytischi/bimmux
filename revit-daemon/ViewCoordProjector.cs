using System;
using System.Collections.Generic;
using System.Globalization;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed mirror of Revit's <c>ViewportRotation</c> enum for headless unit testing without RevitAPI.dll.
    /// </summary>
    internal enum SemanticViewportRotation
    {
        None = 0,
        Clockwise = 1,
        Counterclockwise = 2
    }

    /// <summary>
    /// Pure-managed descriptor of a loaded Revit titleblock symbol for paper-size matching.
    /// </summary>
    internal readonly struct TitleBlockCandidate
    {
        public long ElementId { get; }
        public string FamilyName { get; }
        public string TypeName { get; }
        public double WidthMm { get; }
        public double HeightMm { get; }

        public TitleBlockCandidate(long elementId, string familyName, string typeName, double widthMm, double heightMm)
        {
            ElementId = elementId;
            FamilyName = familyName ?? string.Empty;
            TypeName = typeName ?? string.Empty;
            WidthMm = widthMm;
            HeightMm = heightMm;
        }
    }

    /// <summary>
    /// Pure-managed result of computing a Revit section BoundingBoxXYZ in internal feet.
    /// Zero RevitAPI.dll dependency so all math is directly unit-tested headlessly.
    /// </summary>
    /// <remarks>
    /// Verified in Revit 2026: <c>ViewSection.CreateSection(doc, viewFamilyTypeId, sectionBox)</c>
    /// interprets the input <c>sectionBox</c> looking along <c>+CreateBasisZ</c> (into the model,
    /// from <c>CreateMinFeet.Z = near</c> to <c>CreateMaxFeet.Z = far</c>) with <c>CreateBasisX = -Right</c>
    /// and <c>CreateBasisY = (0, 0, 1)</c>, then immediately exposes the created <c>ViewSection</c> and its
    /// <c>CropBox.Transform</c> in the flipped viewer-facing frame <c>(BasisX = Right, BasisY = Up, BasisZ = -lookDir)</c>
    /// with <c>Min.Z = -(far - near)</c> and <c>Max.Z = 0</c>.
    /// Use <c>CreateBasis*</c> / <c>CreateMinFeet</c> / <c>CreateMaxFeet</c> for <c>ViewSection.CreateSection</c>,
    /// and canonical <c>Basis*</c> / <c>MinFeet</c> / <c>MaxFeet</c> / <c>CutPlaneOriginFeet</c> for
    /// in-place <c>CropBox</c> updates (<see cref="ViewCoordProjector.ReexpressBoxBoundsIntoExistingFrame"/>)
    /// and read-back verification.
    /// </remarks>
    internal readonly struct SectionBoxMath
    {
        public (double X, double Y, double Z) StartWorldFeet { get; }
        public (double X, double Y, double Z) EndWorldFeet { get; }
        public (double X, double Y, double Z) OriginFeet { get; }
        public (double X, double Y, double Z) BasisX { get; }
        public (double X, double Y, double Z) BasisY { get; }
        public (double X, double Y, double Z) BasisZ { get; }
        public (double X, double Y, double Z) LookDirection { get; }
        public double LengthFeet { get; }
        public (double X, double Y, double Z) MinFeet { get; }
        public (double X, double Y, double Z) MaxFeet { get; }
        public (double X, double Y, double Z) CutPlaneOriginFeet { get; }

        /// <summary>
        /// Input <c>Transform.BasisX</c> (<c>-Right</c>) for <c>ViewSection.CreateSection</c>.
        /// Verified in Revit 2026: <c>ViewSection.CreateSection</c> looks along <c>+CreateBasisZ</c> from
        /// <c>CreateMinFeet.Z</c> to <c>CreateMaxFeet.Z</c> and flips <c>CropBox.Transform</c> to <c>(Right, Up, -lookDir)</c>.
        /// </summary>
        public (double X, double Y, double Z) CreateBasisX { get; }

        /// <summary>
        /// Input <c>Transform.BasisY</c> (<c>(0, 0, 1)</c>) for <c>ViewSection.CreateSection</c>.
        /// </summary>
        public (double X, double Y, double Z) CreateBasisY { get; }

        /// <summary>
        /// Input <c>Transform.BasisZ</c> (<c>LookDirection</c>, pointing into model) for <c>ViewSection.CreateSection</c>.
        /// </summary>
        public (double X, double Y, double Z) CreateBasisZ { get; }

        /// <summary>
        /// Input <c>BoundingBoxXYZ.Min</c> (<c>(-L/2, zMinFt, nearFt)</c>) for <c>ViewSection.CreateSection</c>.
        /// </summary>
        public (double X, double Y, double Z) CreateMinFeet { get; }

        /// <summary>
        /// Input <c>BoundingBoxXYZ.Max</c> (<c>(+L/2, zMaxFt, farFt)</c>) for <c>ViewSection.CreateSection</c>.
        /// </summary>
        public (double X, double Y, double Z) CreateMaxFeet { get; }

        public SectionBoxMath(
            (double X, double Y, double Z) startWorldFeet,
            (double X, double Y, double Z) endWorldFeet,
            (double X, double Y, double Z) originFeet,
            (double X, double Y, double Z) basisX,
            (double X, double Y, double Z) basisY,
            (double X, double Y, double Z) basisZ,
            (double X, double Y, double Z) lookDirection,
            double lengthFeet,
            (double X, double Y, double Z) minFeet,
            (double X, double Y, double Z) maxFeet,
            (double X, double Y, double Z) cutPlaneOriginFeet,
            (double X, double Y, double Z) createBasisX,
            (double X, double Y, double Z) createBasisY,
            (double X, double Y, double Z) createBasisZ,
            (double X, double Y, double Z) createMinFeet,
            (double X, double Y, double Z) createMaxFeet)
        {
            StartWorldFeet = startWorldFeet;
            EndWorldFeet = endWorldFeet;
            OriginFeet = originFeet;
            BasisX = basisX;
            BasisY = basisY;
            BasisZ = basisZ;
            LookDirection = lookDirection;
            LengthFeet = lengthFeet;
            MinFeet = minFeet;
            MaxFeet = maxFeet;
            CutPlaneOriginFeet = cutPlaneOriginFeet;
            CreateBasisX = createBasisX;
            CreateBasisY = createBasisY;
            CreateBasisZ = createBasisZ;
            CreateMinFeet = createMinFeet;
            CreateMaxFeet = createMaxFeet;
        }

        /// <summary>
        /// Determinant of canonical [BasisX, BasisY, BasisZ]; must be +1.0 for a valid right-handed Revit Transform.
        /// </summary>
        public double BasisDeterminant()
        {
            double cx = BasisX.Y * BasisY.Z - BasisX.Z * BasisY.Y;
            double cy = BasisX.Z * BasisY.X - BasisX.X * BasisY.Z;
            double cz = BasisX.X * BasisY.Y - BasisX.Y * BasisY.X;
            return cx * BasisZ.X + cy * BasisZ.Y + cz * BasisZ.Z;
        }

        /// <summary>
        /// Determinant of CreateSection input [CreateBasisX, CreateBasisY, CreateBasisZ]; must be +1.0 for a valid right-handed Revit Transform.
        /// </summary>
        public double CreateBasisDeterminant()
        {
            double cx = CreateBasisX.Y * CreateBasisY.Z - CreateBasisX.Z * CreateBasisY.Y;
            double cy = CreateBasisX.Z * CreateBasisY.X - CreateBasisX.X * CreateBasisY.Z;
            double cz = CreateBasisX.X * CreateBasisY.Y - CreateBasisX.Y * CreateBasisY.X;
            return cx * CreateBasisZ.X + cy * CreateBasisZ.Y + cz * CreateBasisZ.Z;
        }
    }

    /// <summary>
    /// Pure-managed 2D view-local <-> 3D Revit world (decimal feet) coordinate projector for Scene/BIM IR v0.4.
    /// Deliberately has ZERO dependency on Autodesk.Revit.DB so headless xUnit tests run without RevitAPI.dll.
    /// </summary>
    internal static class ViewCoordProjector
    {
        public const double MmPerFoot = 304.8;
        public const double FeetPerMm = 1.0 / MmPerFoot;
        public const double FeetPerMeter = 1.0 / 0.3048;

        public static double GetToFeetFactor(string units)
        {
            return string.Equals((units ?? "mm").Trim(), "m", StringComparison.OrdinalIgnoreCase)
                ? FeetPerMeter
                : FeetPerMm;
        }

        public static (double X, double Y) Rotate2D(double x, double y, double angleRad)
        {
            if (Math.Abs(angleRad) <= 1e-12)
                return (x, y);
            double c = Math.Cos(angleRad);
            double s = Math.Sin(angleRad);
            return (x * c - y * s, x * s + y * c);
        }

        public static (double X, double Y) Unrotate2D(double x, double y, double angleRad)
        {
            return Rotate2D(x, y, -angleRad);
        }

        // ------------------------------------------------------------------
        // Floor plan & ceiling plan projection
        // ------------------------------------------------------------------

        /// <summary>
        /// Projects plan 2D (u, v) in IR document units to Revit internal 3D feet at <paramref name="levelElevFt"/>.
        /// Both floor_plan and ceiling_plan use the same XY frame (no mirroring).
        /// </summary>
        public static (double X, double Y, double Z) PlanToWorldFeet(
            double u,
            double v,
            double toFeetFactor,
            double originXFt,
            double originYFt,
            double rotationRad,
            double levelElevFt)
        {
            var (rx, ry) = Rotate2D(u * toFeetFactor, v * toFeetFactor, rotationRad);
            return (originXFt + rx, originYFt + ry, levelElevFt);
        }

        /// <summary>
        /// Inverse-projects a Revit internal 3D point (in feet) back to plan 2D (u, v) in IR document units.
        /// </summary>
        public static (double U, double V) WorldFeetToPlan(
            double wxFt,
            double wyFt,
            double toFeetFactor,
            double originXFt,
            double originYFt,
            double rotationRad)
        {
            var (lx, ly) = Unrotate2D(wxFt - originXFt, wyFt - originYFt, rotationRad);
            return (lx / toFeetFactor, ly / toFeetFactor);
        }

        /// <summary>
        /// Transforms an axis-aligned 2D plan crop box [[minU, minV], [maxU, maxV]] into 4 CCW world XY corners
        /// at <paramref name="levelElevFt"/> so rotated frames can be applied via CropRegionShapeManager.SetCropShape.
        /// </summary>
        public static (double X, double Y, double Z)[] PlanCropCornersWorldFeet(
            double minU,
            double minV,
            double maxU,
            double maxV,
            double toFeetFactor,
            double originXFt,
            double originYFt,
            double rotationRad,
            double levelElevFt)
        {
            double u0 = Math.Min(minU, maxU);
            double u1 = Math.Max(minU, maxU);
            double v0 = Math.Min(minV, maxV);
            double v1 = Math.Max(minV, maxV);

            return new[]
            {
                PlanToWorldFeet(u0, v0, toFeetFactor, originXFt, originYFt, rotationRad, levelElevFt),
                PlanToWorldFeet(u1, v0, toFeetFactor, originXFt, originYFt, rotationRad, levelElevFt),
                PlanToWorldFeet(u1, v1, toFeetFactor, originXFt, originYFt, rotationRad, levelElevFt),
                PlanToWorldFeet(u0, v1, toFeetFactor, originXFt, originYFt, rotationRad, levelElevFt)
            };
        }

        /// <summary>
        /// Converts an IR plan annotation angle (degrees CCW) to Revit view radians:
        /// phi_revit = phi_ir + atan2(d . Up, d . Right) where d = R(1, 0).
        /// </summary>
        public static double ProjectPlanAngleToRevitRad(
            double angleIrDeg,
            double rotationRad,
            double viewRightX = 1.0,
            double viewRightY = 0.0,
            double viewUpX = 0.0,
            double viewUpY = 1.0)
        {
            var (dx, dy) = Rotate2D(1.0, 0.0, rotationRad);
            double dDotRight = dx * viewRightX + dy * viewRightY;
            double dDotUp = dx * viewUpX + dy * viewUpY;
            double frameOffsetRad = Math.Atan2(dDotUp, dDotRight);
            return angleIrDeg * (Math.PI / 180.0) + frameOffsetRad;
        }

        /// <summary>
        /// Inverse of <see cref="ProjectPlanAngleToRevitRad"/>: converts Revit plan view radians to IR degrees.
        /// </summary>
        public static double ProjectPlanAngleFromRevitDeg(
            double angleRevitRad,
            double rotationRad,
            double viewRightX = 1.0,
            double viewRightY = 0.0,
            double viewUpX = 0.0,
            double viewUpY = 1.0)
        {
            var (dx, dy) = Rotate2D(1.0, 0.0, rotationRad);
            double dDotRight = dx * viewRightX + dy * viewRightY;
            double dDotUp = dx * viewUpX + dy * viewUpY;
            double frameOffsetRad = Math.Atan2(dDotUp, dDotRight);
            double deg = (angleRevitRad - frameOffsetRad) * (180.0 / Math.PI);
            // Normalize into (-180, 180]
            while (deg <= -180.0) deg += 360.0;
            while (deg > 180.0) deg -= 360.0;
            if (Math.Abs(deg) < 1e-9) deg = 0.0;
            return deg;
        }

        // ------------------------------------------------------------------
        // Section & elevation projection
        // ------------------------------------------------------------------

        /// <summary>
        /// Computes both the canonical post-create Revit section view-space frame and the <c>ViewSection.CreateSection</c>
        /// input <c>BoundingBoxXYZ</c> frame.
        /// <list type="bullet">
        /// <item><description>Canonical view-space (matches Revit post-create <c>ViewSection.CropBox.Transform</c>):
        /// <c>BasisX = Right = (R * u, 0)</c>, <c>BasisY = Up = (0, 0, 1)</c>,
        /// <c>BasisZ = BasisX x BasisY = (Right.Y, -Right.X, 0) = -lookDir</c> (points toward viewer),
        /// <c>Min = (-L/2, zMinFt, -farFt)</c>, <c>Max = (L/2, zMaxFt, -nearFt)</c>.</description></item>
        /// <item><description><c>ViewSection.CreateSection</c> input box (verified in Revit 2026: looks along <c>+CreateBasisZ</c>
        /// from <c>CreateMinFeet.Z = nearFt</c> to <c>CreateMaxFeet.Z = farFt</c> and flips <c>CropBox.Transform</c> to
        /// <c>(Right, Up, -lookDir)</c>):
        /// <c>CreateBasisX = -Right</c>, <c>CreateBasisY = (0, 0, 1)</c>, <c>CreateBasisZ = lookDir</c>,
        /// <c>CreateMinFeet = (-L/2, zMinFt, nearFt)</c>, <c>CreateMaxFeet = (L/2, zMaxFt, farFt)</c>.</description></item>
        /// </list>
        /// Look direction is <c>-BasisZ = R * (-u.y, u.x)</c> (to the left of the section line, matching BIMCraft).
        /// </summary>
        public static SectionBoxMath ComputeSectionBox(
            double startX,
            double startY,
            double endX,
            double endY,
            double nearIr,
            double farIr,
            double zMinIr,
            double zMaxIr,
            double toFeetFactor,
            double originXFt,
            double originYFt,
            double originZFt,
            double rotationRad)
        {
            double vx = endX - startX;
            double vy = endY - startY;
            double lenIr = Math.Sqrt(vx * vx + vy * vy);
            if (lenIr <= 1e-9)
                throw new ArgumentException("Section line start and end points must be distinct.");
            if (farIr <= nearIr)
                throw new ArgumentException($"Section 'far' ({farIr}) must be greater than 'near' ({nearIr}).");
            if (zMaxIr <= zMinIr)
                throw new ArgumentException($"Section z_range max ({zMaxIr}) must be greater than min ({zMinIr}).");

            double ux = vx / lenIr;
            double uy = vy / lenIr;

            var (rx, ry) = Rotate2D(ux, uy, rotationRad);
            double rLen = Math.Sqrt(rx * rx + ry * ry);
            rx /= rLen;
            ry /= rLen;

            var basisX = (rx, ry, 0.0);
            var basisY = (0.0, 0.0, 1.0);
            // Right-handed cross product BasisX x BasisY = (Right.Y, -Right.X, 0) -> points toward viewer (+Revit ViewDirection)
            var basisZ = (ry, -rx, 0.0);
            // Look direction = -BasisZ = (-Right.Y, Right.X, 0) -> to the left of start->end
            var lookDir = (-ry, rx, 0.0);

            // ViewSection.CreateSection input frame: right-handed (-Right, Up, +lookDir)
            var createBasisX = (-rx, -ry, 0.0);
            var createBasisY = (0.0, 0.0, 1.0);
            var createBasisZ = lookDir;

            var startW = PlanToWorldFeet(startX, startY, toFeetFactor, originXFt, originYFt, rotationRad, originZFt);
            var endW = PlanToWorldFeet(endX, endY, toFeetFactor, originXFt, originYFt, rotationRad, originZFt);
            var originW = (
                0.5 * (startW.X + endW.X),
                0.5 * (startW.Y + endW.Y),
                originZFt);

            double lenFt = lenIr * toFeetFactor;
            double nearFt = nearIr * toFeetFactor;
            double farFt = farIr * toFeetFactor;
            double zMinFt = zMinIr * toFeetFactor;
            double zMaxFt = zMaxIr * toFeetFactor;

            var minFt = (-0.5 * lenFt, zMinFt, -farFt);
            var maxFt = (0.5 * lenFt, zMaxFt, -nearFt);
            var createMinFt = (-0.5 * lenFt, zMinFt, nearFt);
            var createMaxFt = (0.5 * lenFt, zMaxFt, farFt);

            // Cut plane sits at local Z = Max.Z = -nearFt -> Origin + (-nearFt)*BasisZ = Origin + nearFt*LookDir
            var cutPlaneOrigin = (
                originW.Item1 - nearFt * basisZ.Item1,
                originW.Item2 - nearFt * basisZ.Item2,
                originW.Item3 - nearFt * basisZ.Item3);

            return new SectionBoxMath(
                startW,
                endW,
                originW,
                basisX,
                basisY,
                basisZ,
                lookDir,
                lenFt,
                minFt,
                maxFt,
                cutPlaneOrigin,
                createBasisX,
                createBasisY,
                createBasisZ,
                createMinFt,
                createMaxFt);
        }

        /// <summary>
        /// Projects section view-local (u, v) in IR document units to Revit internal 3D feet.
        /// <c>u</c> is distance along the section line from <paramref name="startWorldFt"/> along <paramref name="rightUnit"/>;
        /// <c>v</c> is world Z shifted only by <paramref name="originZFt"/> (never rotated into XY).
        /// When <paramref name="viewOriginFt"/> and <paramref name="viewDirUnit"/> are provided, projects along
        /// <paramref name="viewDirUnit"/> strictly onto the view's plane.
        /// </summary>
        public static (double X, double Y, double Z) SectionToWorldFeet(
            double u,
            double v,
            double toFeetFactor,
            (double X, double Y, double Z) startWorldFt,
            (double X, double Y, double Z) rightUnit,
            double originZFt,
            (double X, double Y, double Z)? viewOriginFt = null,
            (double X, double Y, double Z)? viewDirUnit = null)
        {
            double uFt = u * toFeetFactor;
            double vFt = v * toFeetFactor;

            double wx = startWorldFt.X + uFt * rightUnit.X;
            double wy = startWorldFt.Y + uFt * rightUnit.Y;
            double wz = originZFt + vFt;

            if (viewOriginFt.HasValue && viewDirUnit.HasValue)
            {
                var vo = viewOriginFt.Value;
                var vd = viewDirUnit.Value;
                double dist = (wx - vo.X) * vd.X + (wy - vo.Y) * vd.Y + (wz - vo.Z) * vd.Z;
                wx -= dist * vd.X;
                wy -= dist * vd.Y;
                wz -= dist * vd.Z;
            }

            return (wx, wy, wz);
        }

        /// <summary>
        /// Inverse-projects a Revit internal 3D point (in feet) back to section view-local (u, v) in IR units.
        /// </summary>
        public static (double U, double V) WorldFeetToSection(
            double wxFt,
            double wyFt,
            double wzFt,
            double toFeetFactor,
            (double X, double Y, double Z) startWorldFt,
            (double X, double Y, double Z) rightUnit,
            double originZFt)
        {
            double uFt = (wxFt - startWorldFt.X) * rightUnit.X + (wyFt - startWorldFt.Y) * rightUnit.Y;
            double vFt = wzFt - originZFt;
            return (uFt / toFeetFactor, vFt / toFeetFactor);
        }

        /// <summary>
        /// Re-expresses desired BoundingBoxXYZ <c>Min</c>/<c>Max</c> from <paramref name="desiredOriginFt"/>
        /// and basis (<paramref name="desiredBasisX"/>, <paramref name="desiredBasisY"/>, <paramref name="desiredBasisZ"/>)
        /// into an existing Revit <c>View.CropBox.Transform</c> frame so assigning <c>CropBox</c> in-place preserves
        /// exact world-space crop extents (Revit ignores the assigned box's Transform and uses the view's existing one).
        /// </summary>
        public static ((double X, double Y, double Z) Min, (double X, double Y, double Z) Max) ReexpressBoxBoundsIntoExistingFrame(
            (double X, double Y, double Z) desiredOriginFt,
            (double X, double Y, double Z) desiredBasisX,
            (double X, double Y, double Z) desiredBasisY,
            (double X, double Y, double Z) desiredBasisZ,
            (double X, double Y, double Z) desiredMinFt,
            (double X, double Y, double Z) desiredMaxFt,
            (double X, double Y, double Z) existingOriginFt,
            (double X, double Y, double Z) existingBasisX,
            (double X, double Y, double Z) existingBasisY,
            (double X, double Y, double Z) existingBasisZ)
        {
            double minX = double.PositiveInfinity, minY = double.PositiveInfinity, minZ = double.PositiveInfinity;
            double maxX = double.NegativeInfinity, maxY = double.NegativeInfinity, maxZ = double.NegativeInfinity;

            double[] xs = { desiredMinFt.X, desiredMaxFt.X };
            double[] ys = { desiredMinFt.Y, desiredMaxFt.Y };
            double[] zs = { desiredMinFt.Z, desiredMaxFt.Z };

            for (int ix = 0; ix < 2; ix++)
            {
                for (int iy = 0; iy < 2; iy++)
                {
                    for (int iz = 0; iz < 2; iz++)
                    {
                        double wx = desiredOriginFt.X + xs[ix] * desiredBasisX.X + ys[iy] * desiredBasisY.X + zs[iz] * desiredBasisZ.X;
                        double wy = desiredOriginFt.Y + xs[ix] * desiredBasisX.Y + ys[iy] * desiredBasisY.Y + zs[iz] * desiredBasisZ.Y;
                        double wz = desiredOriginFt.Z + xs[ix] * desiredBasisX.Z + ys[iy] * desiredBasisY.Z + zs[iz] * desiredBasisZ.Z;

                        double dx = wx - existingOriginFt.X;
                        double dy = wy - existingOriginFt.Y;
                        double dz = wz - existingOriginFt.Z;

                        double lx = dx * existingBasisX.X + dy * existingBasisX.Y + dz * existingBasisX.Z;
                        double ly = dx * existingBasisY.X + dy * existingBasisY.Y + dz * existingBasisY.Z;
                        double lz = dx * existingBasisZ.X + dy * existingBasisZ.Y + dz * existingBasisZ.Z;

                        if (lx < minX) minX = lx;
                        if (ly < minY) minY = ly;
                        if (lz < minZ) minZ = lz;
                        if (lx > maxX) maxX = lx;
                        if (ly > maxY) maxY = ly;
                        if (lz > maxZ) maxZ = lz;
                    }
                }
            }

            return ((minX, minY, minZ), (maxX, maxY, maxZ));
        }

        // ------------------------------------------------------------------
        // Sheet & drafting projection
        // ------------------------------------------------------------------

        /// <summary>
        /// Projects sheet paper coordinates (always mm, bypassing world CoordContext) to Revit paper feet.
        /// </summary>
        public static (double X, double Y, double Z) SheetMmToPaperFeet(
            double uMm,
            double vMm,
            double sheetOriginXFt = 0.0,
            double sheetOriginYFt = 0.0)
        {
            return (sheetOriginXFt + uMm * FeetPerMm, sheetOriginYFt + vMm * FeetPerMm, 0.0);
        }

        /// <summary>
        /// Alias of <see cref="SheetMmToPaperFeet"/>: converts sheet paper mm relative to titleblock origin P0
        /// into Revit sheet feet (never shifted or rotated by world CoordContext).
        /// </summary>
        public static (double X, double Y, double Z) SheetMmToWorldFeet(
            double uMm,
            double vMm,
            double sheetOriginXFt = 0.0,
            double sheetOriginYFt = 0.0)
        {
            return SheetMmToPaperFeet(uMm, vMm, sheetOriginXFt, sheetOriginYFt);
        }

        /// <summary>
        /// Inverse-projects Revit sheet paper feet back to sheet paper mm (bypassing world CoordContext).
        /// </summary>
        public static (double UMm, double VMm) PaperFeetToSheetMm(
            double wxFt,
            double wyFt,
            double sheetOriginXFt = 0.0,
            double sheetOriginYFt = 0.0)
        {
            return ((wxFt - sheetOriginXFt) * MmPerFoot, (wyFt - sheetOriginYFt) * MmPerFoot);
        }

        /// <summary>
        /// Alias of <see cref="PaperFeetToSheetMm"/>: converts Revit sheet feet relative to titleblock origin P0
        /// back into sheet paper mm (never shifted or rotated by world CoordContext).
        /// </summary>
        public static (double UMm, double VMm) WorldFeetToSheetMm(
            double wxFt,
            double wyFt,
            double sheetOriginXFt = 0.0,
            double sheetOriginYFt = 0.0)
        {
            return PaperFeetToSheetMm(wxFt, wyFt, sheetOriginXFt, sheetOriginYFt);
        }

        // ------------------------------------------------------------------
        // Elevation marker azimuth, viewport rotation & titleblock matching
        // ------------------------------------------------------------------

        /// <summary>
        /// Computes the exact signed CCW rotation angle (radians around world +Z) needed to rotate an
        /// <c>ElevationMarker</c> so its created elevation's horizontal <paramref name="currentViewDir"/>
        /// aligns with <paramref name="expectedViewDir"/> (<c>-lookDir</c> from <see cref="ComputeSectionBox"/>).
        /// Makes zero assumptions about Revit's default index-0 elevation azimuth.
        /// </summary>
        public static double ComputeElevationMarkerRotationRad(
            (double X, double Y, double Z) currentViewDir,
            (double X, double Y, double Z) expectedViewDir)
        {
            double curLen = Math.Sqrt(currentViewDir.X * currentViewDir.X + currentViewDir.Y * currentViewDir.Y);
            double expLen = Math.Sqrt(expectedViewDir.X * expectedViewDir.X + expectedViewDir.Y * expectedViewDir.Y);
            if (curLen <= 1e-12 || expLen <= 1e-12)
                throw new ArgumentException("Elevation view directions must have non-zero horizontal components.");

            double cx = currentViewDir.X / curLen;
            double cy = currentViewDir.Y / curLen;
            double ex = expectedViewDir.X / expLen;
            double ey = expectedViewDir.Y / expLen;

            double dot = cx * ex + cy * ey;
            double crossZ = cx * ey - cy * ex;
            double rad = Math.Atan2(crossZ, dot);
            return Math.Abs(rad) < 1e-12 ? 0.0 : rad;
        }

        /// <summary>
        /// Maps IR viewport <paramref name="rotationDeg"/> to Revit's orthogonal <see cref="SemanticViewportRotation"/>
        /// (<c>None</c> = 0°, <c>Counterclockwise</c> = +90°, <c>Clockwise</c> = -90°/270°).
        /// Sets <paramref name="isApproximate"/> to <c>true</c> for non-orthogonal or 180° angles so callers emit
        /// <c>DRAWING_VIEWPORT_ROTATION_APPROX</c> and snap to the nearest supported Revit rotation.
        /// </summary>
        public static SemanticViewportRotation MapViewportRotation(
            double rotationDeg,
            out bool isApproximate,
            double toleranceDeg = 1e-3)
        {
            if (double.IsNaN(rotationDeg) || double.IsInfinity(rotationDeg))
            {
                isApproximate = false;
                return SemanticViewportRotation.None;
            }

            double norm = NormalizeAngleDeg(rotationDeg);
            double dNone = CircularAngleDistDeg(norm, 0.0);
            double dCcw = CircularAngleDistDeg(norm, 90.0);
            double dCw = CircularAngleDistDeg(norm, -90.0);

            if (dNone <= toleranceDeg)
            {
                isApproximate = false;
                return SemanticViewportRotation.None;
            }
            if (dCcw <= toleranceDeg)
            {
                isApproximate = false;
                return SemanticViewportRotation.Counterclockwise;
            }
            if (dCw <= toleranceDeg)
            {
                isApproximate = false;
                return SemanticViewportRotation.Clockwise;
            }

            isApproximate = true;
            if (dNone <= dCcw && dNone <= dCw)
                return SemanticViewportRotation.None;
            if (dCcw <= dCw)
                return SemanticViewportRotation.Counterclockwise;
            return SemanticViewportRotation.Clockwise;
        }

        /// <summary>
        /// Converts <see cref="SemanticViewportRotation"/> back to canonical IR degrees (<c>0</c>, <c>90</c>, <c>-90</c>).
        /// </summary>
        public static double ViewportRotationToDegrees(SemanticViewportRotation rotation)
        {
            switch (rotation)
            {
                case SemanticViewportRotation.Counterclockwise: return 90.0;
                case SemanticViewportRotation.Clockwise: return -90.0;
                default: return 0.0;
            }
        }

        private static double NormalizeAngleDeg(double deg)
        {
            double a = deg % 360.0;
            if (a <= -180.0) a += 360.0;
            if (a > 180.0) a -= 360.0;
            return Math.Abs(a) < 1e-12 ? 0.0 : a;
        }

        private static double CircularAngleDistDeg(double aDeg, double bDeg)
        {
            double diff = Math.Abs(NormalizeAngleDeg(aDeg - bDeg));
            return diff > 180.0 ? 360.0 - diff : diff;
        }

        /// <summary>
        /// Extracts an IR <c>annotation_symbol</c> <c>angle_deg</c> from its Revit <c>FamilyInstance</c>
        /// <c>BasisX</c> projected onto <c>(planeRight, planeUp)</c>, accounting for <paramref name="mirrored"/>.
        /// Mirrors the apply pipeline (<c>Rotate(θ)</c> around view normal followed by <c>Mirror(normal = planeRight)</c>),
        /// which reflects <c>BasisX = (cos θ, sin θ)</c> to <c>(-cos θ, sin θ)</c>.
        /// </summary>
        public static double ExtractAnnotationSymbolAngleDeg(
            double basisXDotPlaneRight,
            double basisXDotPlaneUp,
            bool mirrored)
        {
            double x = mirrored ? -basisXDotPlaneRight : basisXDotPlaneRight;
            double y = basisXDotPlaneUp;
            if (Math.Abs(x) <= 1e-12 && Math.Abs(y) <= 1e-12)
                return 0.0;
            double deg = NormalizeAngleDeg(Math.Atan2(y, x) * (180.0 / Math.PI));
            return Math.Abs(deg) < 1e-6 ? 0.0 : Math.Round(deg, 4);
        }

        /// <summary>
        /// Pure-managed decision helper determining whether an existing tracked elevation view must be
        /// recreated instead of updated in place.
        /// Compares live orientation against <paramref name="expectedViewDir"/> / <paramref name="expectedRightDir"/>
        /// and compares persisted IR cut-plane / marker coordinates from <c>frameJson</c> against the new IR frame
        /// (never comparing against Revit's scale-dependent live <c>View.Origin</c> head offset).
        /// </summary>
        public static bool ShouldRecreateElevationView(
            (double X, double Y, double Z) liveViewDir,
            (double X, double Y, double Z) liveRightDir,
            (double X, double Y, double Z) expectedViewDir,
            (double X, double Y, double Z) expectedRightDir,
            (double X, double Y, double Z)? priorCutOriginFt,
            (double X, double Y, double Z) newCutOriginFt,
            (double X, double Y)? priorMarkFt,
            (double X, double Y)? newMarkFt,
            double toleranceFt = 2.0 * FeetPerMm)
        {
            double dirDot = liveViewDir.X * expectedViewDir.X +
                            liveViewDir.Y * expectedViewDir.Y +
                            liveViewDir.Z * expectedViewDir.Z;
            double rightDot = liveRightDir.X * expectedRightDir.X +
                              liveRightDir.Y * expectedRightDir.Y +
                              liveRightDir.Z * expectedRightDir.Z;
            if (dirDot < 0.999 || rightDot < 0.999)
                return true;

            if (priorMarkFt.HasValue && newMarkFt.HasValue)
            {
                double dm = Math.Sqrt(
                    Math.Pow(newMarkFt.Value.X - priorMarkFt.Value.X, 2) +
                    Math.Pow(newMarkFt.Value.Y - priorMarkFt.Value.Y, 2));
                if (dm > toleranceFt)
                    return true;
            }
            else if (priorMarkFt.HasValue != newMarkFt.HasValue && priorCutOriginFt.HasValue)
            {
                var priorRef = priorMarkFt ?? (priorCutOriginFt.Value.X, priorCutOriginFt.Value.Y);
                var newRef = newMarkFt ?? (newCutOriginFt.X, newCutOriginFt.Y);
                double dm = Math.Sqrt(
                    Math.Pow(newRef.Item1 - priorRef.Item1, 2) +
                    Math.Pow(newRef.Item2 - priorRef.Item2, 2));
                if (dm > toleranceFt)
                    return true;
            }

            if (priorCutOriginFt.HasValue)
            {
                double cutShiftFt = Math.Abs(
                    (newCutOriginFt.X - priorCutOriginFt.Value.X) * expectedViewDir.X +
                    (newCutOriginFt.Y - priorCutOriginFt.Value.Y) * expectedViewDir.Y);
                if (cutShiftFt > toleranceFt)
                    return true;
            }

            return false;
        }

        /// <summary>
        /// Pure-managed decision helper determining whether an existing tracked detail callout view must be
        /// recreated because its parent view changed (including between parallel views) or its view direction
        /// no longer matches the parent (including 180° flips where <c>dot == -1.0</c>).
        /// </summary>
        public static bool ShouldRecreateDetailView(
            (double X, double Y, double Z) liveDetailViewDir,
            (double X, double Y, double Z) targetParentViewDir,
            long? liveCalloutParentId,
            long targetParentId,
            string priorParentViewKey,
            string targetParentViewKey)
        {
            double dirDot = liveDetailViewDir.X * targetParentViewDir.X +
                            liveDetailViewDir.Y * targetParentViewDir.Y +
                            liveDetailViewDir.Z * targetParentViewDir.Z;
            if (dirDot < 0.999)
                return true;

            if (liveCalloutParentId.HasValue && liveCalloutParentId.Value > 0)
            {
                if (liveCalloutParentId.Value != targetParentId)
                    return true;
            }
            else if (!string.IsNullOrWhiteSpace(priorParentViewKey) &&
                     !string.Equals(priorParentViewKey.Trim(), (targetParentViewKey ?? string.Empty).Trim(), StringComparison.Ordinal))
            {
                return true;
            }

            return false;
        }

        /// <summary>
        /// Picks the smallest positive integer string (<c>"1"</c>, <c>"2"</c>, ...) not currently present
        /// in <paramref name="usedNumbers"/> (case-insensitive, trimmed). Used to avoid Revit commit-time
        /// <c>VIEWPORT_DETAIL_NUMBER</c> collisions on a sheet.
        /// </summary>
        public static string PickNextUnusedDetailNumber(IEnumerable<string> usedNumbers)
        {
            var used = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (usedNumbers != null)
            {
                foreach (var n in usedNumbers)
                {
                    if (!string.IsNullOrWhiteSpace(n))
                        used.Add(n.Trim());
                }
            }

            for (int candidate = 1; candidate < int.MaxValue; candidate++)
            {
                string s = candidate.ToString(CultureInfo.InvariantCulture);
                if (!used.Contains(s))
                    return s;
            }
            return "9999";
        }

        /// <summary>
        /// Picks a temporary unused detail number for reassigning a colliding tracked viewport on a sheet,
        /// guaranteeing exclusion of <paramref name="currentViewportNumber"/> (the viewport about to take
        /// <paramref name="targetDetailNumber"/>), <paramref name="targetDetailNumber"/> itself, and all
        /// <paramref name="otherViewportNumbers"/> on the sheet. Prevents swap collisions (e.g. A="1", B="2" -> B="1", A="2")
        /// and new-viewport collisions (new viewport auto-assigned "1" taking existing "2").
        /// </summary>
        public static string PickTempReassignmentDetailNumber(
            string currentViewportNumber,
            string targetDetailNumber,
            IEnumerable<string> otherViewportNumbers)
        {
            var used = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            if (!string.IsNullOrWhiteSpace(currentViewportNumber))
                used.Add(currentViewportNumber.Trim());
            if (!string.IsNullOrWhiteSpace(targetDetailNumber))
                used.Add(targetDetailNumber.Trim());
            if (otherViewportNumbers != null)
            {
                foreach (var n in otherViewportNumbers)
                {
                    if (!string.IsNullOrWhiteSpace(n))
                        used.Add(n.Trim());
                }
            }
            return PickNextUnusedDetailNumber(used);
        }

        /// <summary>
        /// Normalizes a pulled Revit <c>VIEWER_DETAIL_NUMBER</c> value, converting unplaced Revit dash
        /// placeholders (<c>"-"</c>, <c>"---"</c>, blank) to <c>null</c>.
        /// </summary>
        public static string NormalizePulledViewDetailNumber(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw))
                return null;

            string trimmed = raw.Trim();
            bool allDashes = true;
            for (int i = 0; i < trimmed.Length; i++)
            {
                if (trimmed[i] != '-')
                {
                    allDashes = false;
                    break;
                }
            }
            return allDashes ? null : trimmed;
        }

        /// <summary>
        /// Maps standard English Revit sheet parameter names to language-independent <c>BuiltInParameter</c>
        /// enum names so IR sheets authored with English keys (<c>"Drawn By"</c>, <c>"Checked By"</c>, etc.)
        /// populate localized Revit UI sheets (e.g. Russian <c>"Разработал"</c> / <c>"Проверил"</c>).
        /// </summary>
        public static string ResolveSheetBuiltInParameterName(string paramName)
        {
            if (string.IsNullOrWhiteSpace(paramName))
                return null;

            switch (paramName.Trim().ToLowerInvariant())
            {
                case "drawn by": return "SHEET_DRAWN_BY";
                case "checked by": return "SHEET_CHECKED_BY";
                case "designed by": return "SHEET_DESIGNED_BY";
                case "approved by": return "SHEET_APPROVED_BY";
                case "sheet issue date": return "SHEET_ISSUE_DATE";
                case "current revision": return "SHEET_CURRENT_REVISION";
                case "current revision date": return "SHEET_CURRENT_REVISION_DATE";
                case "current revision description": return "SHEET_CURRENT_REVISION_DESCRIPTION";
                default: return null;
            }
        }

        /// <summary>
        /// Maps standard English, snake_case, and localized Russian Revit <c>ProjectInformation</c>
        /// parameter keys to language-independent <c>BuiltInParameter</c> enum names so IR
        /// <c>project_info.parameters</c> populate localized Revit UIs (EN, RU, DE, FR, etc.)
        /// without failing with <c>PARAMETER_NOT_FOUND_OR_READ_ONLY</c>.
        /// </summary>
        public static string ResolveProjectInfoBuiltInParameterName(string paramName)
        {
            if (string.IsNullOrWhiteSpace(paramName))
                return null;

            switch (paramName.Trim().ToLowerInvariant())
            {
                case "project name":
                case "project_name":
                case "наименование проекта":
                case "имя проекта":
                    return "PROJECT_NAME";

                case "project number":
                case "project_number":
                case "номер проекта":
                    return "PROJECT_NUMBER";

                case "project status":
                case "project_status":
                case "статус проекта":
                    return "PROJECT_STATUS";

                case "project issue date":
                case "issue date":
                case "project_issue_date":
                case "issue_date":
                case "дата утверждения проекта":
                case "дата выпуска проекта":
                    return "PROJECT_ISSUE_DATE";

                case "client name":
                case "client_name":
                case "заказчик":
                case "имя клиента":
                    return "CLIENT_NAME";

                case "project address":
                case "project_address":
                case "адрес проекта":
                    return "PROJECT_ADDRESS";

                case "building name":
                case "building_name":
                case "имя здания":
                case "наименование здания":
                    return "PROJECT_BUILDING_NAME";

                case "author":
                case "project_author":
                case "автор":
                    return "PROJECT_AUTHOR";

                case "organization name":
                case "organization_name":
                case "название организации":
                case "наименование организации":
                    return "PROJECT_ORGANIZATION_NAME";

                case "organization description":
                case "organization_description":
                case "описание организации":
                    return "PROJECT_ORGANIZATION_DESCRIPTION";

                default:
                    return null;
            }
        }

        // Standard Revit BuiltInCategory numeric IDs for pure-managed 3D-pull filtering without RevitAPI.dll
        public const long BuiltInCategoryGenericAnnotationId = -2000150L;
        public const long BuiltInCategoryTitleBlocksId = -2000280L;

        /// <summary>
        /// Returns <c>true</c> when a <c>FamilyInstance</c> belongs to 2D view-specific drawings/annotations
        /// (such as <c>OST_GenericAnnotation</c>, <c>OST_TitleBlocks</c>, or any <c>ViewSpecific</c> /
        /// annotation-category instance) and must be excluded from the 3D <c>elements[]</c> pull loop
        /// so it does not collide with <c>drawings.items[]</c> (<c>DUPLICATE_SYNC_KEY</c>).
        /// </summary>
        public static bool ShouldSkipFamilyInstanceIn3DPull(
            bool viewSpecific,
            long? builtInCategoryId,
            bool isAnnotationCategory = false)
        {
            if (viewSpecific || isAnnotationCategory)
                return true;
            if (builtInCategoryId.HasValue &&
                (builtInCategoryId.Value == BuiltInCategoryGenericAnnotationId ||
                 builtInCategoryId.Value == BuiltInCategoryTitleBlocksId))
            {
                return true;
            }
            return false;
        }

        /// <summary>
        /// Selects the best-matching loaded titleblock candidate by paper dimensions (<paramref name="targetWidthMm"/>
        /// × <paramref name="targetHeightMm"/>) within <paramref name="toleranceMm"/> (default 15 mm).
        /// Returns <c>-1</c> if no candidate matches within tolerance.
        /// </summary>
        public static int MatchTitleBlockByPaperSize(
            IReadOnlyList<TitleBlockCandidate> candidates,
            double targetWidthMm,
            double targetHeightMm,
            double toleranceMm = 15.0)
        {
            if (candidates == null || candidates.Count == 0 || targetWidthMm <= 0.0 || targetHeightMm <= 0.0)
                return -1;

            int bestIndex = -1;
            double bestMaxErr = double.PositiveInfinity;
            double bestSumErr = double.PositiveInfinity;

            for (int i = 0; i < candidates.Count; i++)
            {
                var c = candidates[i];
                if (c.WidthMm <= 1.0 || c.HeightMm <= 1.0 ||
                    double.IsNaN(c.WidthMm) || double.IsNaN(c.HeightMm))
                    continue;

                double dw = Math.Abs(c.WidthMm - targetWidthMm);
                double dh = Math.Abs(c.HeightMm - targetHeightMm);
                double maxErr = Math.Max(dw, dh);
                if (maxErr > toleranceMm)
                    continue;

                double sumErr = dw + dh;
                if (maxErr < bestMaxErr - 1e-6 ||
                    (Math.Abs(maxErr - bestMaxErr) <= 1e-6 && sumErr < bestSumErr - 1e-6))
                {
                    bestMaxErr = maxErr;
                    bestSumErr = sumErr;
                    bestIndex = i;
                }
            }

            return bestIndex;
        }

        /// <summary>
        /// Best-effort ISO paper size name inference from sheet dimensions (mm) for <c>pull --drawings</c>.
        /// Returns <c>null</c> for non-standard dimensions.
        /// </summary>
        public static string InferStandardPaperSizeName(double widthMm, double heightMm, double toleranceMm = 10.0)
        {
            double major = Math.Max(widthMm, heightMm);
            double minor = Math.Min(widthMm, heightMm);

            (string Name, double Major, double Minor)[] sizes =
            {
                ("A0", 1189.0, 841.0),
                ("A1", 841.0, 594.0),
                ("A2", 594.0, 420.0),
                ("A3", 420.0, 297.0),
                ("A4", 297.0, 210.0),
                ("ARCH E1", 1066.8, 762.0),
                ("ARCH D", 914.4, 609.6),
                ("ARCH C", 609.6, 457.2),
                ("ANSI D", 863.6, 558.8),
                ("ANSI C", 558.8, 431.8),
                ("ANSI B", 431.8, 279.4),
                ("ANSI A", 279.4, 215.9)
            };

            foreach (var s in sizes)
            {
                if (Math.Abs(major - s.Major) <= toleranceMm && Math.Abs(minor - s.Minor) <= toleranceMm)
                    return s.Name;
            }
            return null;
        }

        /// <summary>
        /// Best-effort fallback to infer a titleblock's nominal paper dimensions (mm) from its family/type name
        /// when Revit does not expose explicit sheet width/height parameters on the unloaded/unplaced symbol.
        /// </summary>
        public static bool TryInferPaperSizeMmFromName(string familyOrTypeName, out double widthMm, out double heightMm)
        {
            widthMm = 0.0;
            heightMm = 0.0;
            if (string.IsNullOrWhiteSpace(familyOrTypeName))
                return false;

            string upper = familyOrTypeName.ToUpperInvariant();
            bool portrait = upper.Contains("PORTRAIT") || upper.Contains("ВЕРТИК");

            (string Token, double W, double H)[] known =
            {
                ("A0", 1189.0, 841.0),
                ("A1", 841.0, 594.0),
                ("A2", 594.0, 420.0),
                ("A3", 420.0, 297.0),
                ("A4", 297.0, 210.0)
            };

            foreach (var k in known)
            {
                int idx = upper.IndexOf(k.Token, StringComparison.Ordinal);
                if (idx < 0) continue;
                bool leftOk = idx == 0 || !char.IsLetterOrDigit(upper[idx - 1]);
                int end = idx + k.Token.Length;
                bool rightOk = end >= upper.Length || !char.IsLetterOrDigit(upper[end]);
                if (leftOk && rightOk)
                {
                    widthMm = portrait ? k.H : k.W;
                    heightMm = portrait ? k.W : k.H;
                    return true;
                }
            }

            return false;
        }

        /// <summary>
        /// Projects drafting view 2D (u, v) in IR document units to Revit drafting view feet.
        /// </summary>
        public static (double X, double Y, double Z) DraftingToWorldFeet(
            double u,
            double v,
            double toFeetFactor,
            (double X, double Y, double Z) viewOriginFt,
            (double X, double Y, double Z) rightUnit,
            (double X, double Y, double Z) upUnit)
        {
            double uFt = u * toFeetFactor;
            double vFt = v * toFeetFactor;
            return (
                viewOriginFt.X + uFt * rightUnit.X + vFt * upUnit.X,
                viewOriginFt.Y + uFt * rightUnit.Y + vFt * upUnit.Y,
                viewOriginFt.Z + uFt * rightUnit.Z + vFt * upUnit.Z);
        }

        /// <summary>
        /// Inverse-projects Revit drafting view feet to 2D (u, v) in IR document units.
        /// </summary>
        public static (double U, double V) WorldFeetToDrafting(
            double wxFt,
            double wyFt,
            double wzFt,
            double toFeetFactor,
            (double X, double Y, double Z) viewOriginFt,
            (double X, double Y, double Z) rightUnit,
            (double X, double Y, double Z) upUnit)
        {
            double dx = wxFt - viewOriginFt.X;
            double dy = wyFt - viewOriginFt.Y;
            double dz = wzFt - viewOriginFt.Z;
            double uFt = dx * rightUnit.X + dy * rightUnit.Y + dz * rightUnit.Z;
            double vFt = dx * upUnit.X + dy * upUnit.Y + dz * upUnit.Z;
            return (uFt / toFeetFactor, vFt / toFeetFactor);
        }

        // ------------------------------------------------------------------
        // Pure-managed drawing utility helpers (text, sub-keys, styles)
        // ------------------------------------------------------------------

        /// <summary>Converts IR newlines (\n) to Revit TextNote carriage returns (\r).</summary>
        public static string NormalizeTextToRevit(string irText)
        {
            if (string.IsNullOrEmpty(irText))
                return string.Empty;
            return irText.Replace("\r\n", "\r").Replace("\n", "\r");
        }

        /// <summary>Converts Revit TextNote carriage returns (\r) back to IR newlines (\n).</summary>
        public static string NormalizeTextFromRevit(string revitText)
        {
            if (string.IsNullOrEmpty(revitText))
                return string.Empty;
            return revitText.Replace("\r\n", "\n").Replace("\r", "\n");
        }

        /// <summary>Builds a multi-segment detail curve sub-key <c>&lt;base&gt;#&lt;i&gt;</c>.</summary>
        public static string BuildSubKey(string baseSyncKey, int index)
        {
            if (index < 0)
                throw new ArgumentOutOfRangeException(nameof(index), "Sub-key index must be >= 0.");
            return $"{baseSyncKey}#{index}";
        }

        /// <summary>
        /// Parses a tracked sub-key <c>&lt;base&gt;#&lt;i&gt;</c>. Returns false for ordinary sync_keys without
        /// a valid non-negative integer <c>#&lt;i&gt;</c> suffix.
        /// </summary>
        public static bool TryParseSubKey(string syncKey, out string baseKey, out int index)
        {
            baseKey = syncKey ?? string.Empty;
            index = -1;
            if (string.IsNullOrEmpty(syncKey))
                return false;

            int hashPos = syncKey.LastIndexOf('#');
            if (hashPos <= 0 || hashPos >= syncKey.Length - 1)
                return false;

            string suffix = syncKey.Substring(hashPos + 1);
            if (!int.TryParse(suffix, NumberStyles.None, CultureInfo.InvariantCulture, out int parsed) || parsed < 0)
                return false;

            baseKey = syncKey.Substring(0, hashPos);
            index = parsed;
            return true;
        }

        /// <summary>Returns the logical base sync_key, stripping any <c>#&lt;i&gt;</c> sub-segment suffix.</summary>
        public static string GetBaseSyncKey(string syncKey)
        {
            return TryParseSubKey(syncKey, out string baseKey, out _) ? baseKey : (syncKey ?? string.Empty);
        }

        /// <summary>
        /// Groups tracked detail curve entries by base sync_key and orders sub-segments by their numeric index <c>i</c>.
        /// Non-indexed items stay as single-element groups preserving input order.
        /// </summary>
        public static List<(string BaseKey, List<T> Items)> GroupSubKeyItems<T>(
            IEnumerable<(string SyncKey, T Item)> entries)
        {
            var grouped = new Dictionary<string, List<(int Index, int Seq, T Item)>>(StringComparer.Ordinal);
            var order = new List<string>();
            int seq = 0;

            foreach (var (syncKey, item) in entries)
            {
                string key = syncKey ?? string.Empty;
                int idx = 0;
                string baseKey = key;
                if (TryParseSubKey(key, out string parsedBase, out int parsedIdx))
                {
                    baseKey = parsedBase;
                    idx = parsedIdx;
                }

                if (!grouped.TryGetValue(baseKey, out var list))
                {
                    list = new List<(int, int, T)>();
                    grouped[baseKey] = list;
                    order.Add(baseKey);
                }
                list.Add((idx, seq++, item));
            }

            var result = new List<(string BaseKey, List<T> Items)>(order.Count);
            foreach (var baseKey in order)
            {
                var list = grouped[baseKey];
                list.Sort((a, b) =>
                {
                    int cmp = a.Index.CompareTo(b.Index);
                    return cmp != 0 ? cmp : a.Seq.CompareTo(b.Seq);
                });
                var items = new List<T>(list.Count);
                foreach (var entry in list)
                    items.Add(entry.Item);
                result.Add((baseKey, items));
            }
            return result;
        }

        /// <summary>
        /// Formats the Revit TextNoteType name for a per-note size override: <c>"&lt;type&gt; @&lt;size&gt;mm"</c>.
        /// </summary>
        public static string FormatTextSizeVariantName(string baseTypeName, double sizeMm)
        {
            string formatted = Math.Round(sizeMm, 3).ToString("0.###", CultureInfo.InvariantCulture);
            return $"{baseTypeName} @{formatted}mm";
        }

        /// <summary>
        /// Parses a Revit TextNoteType name of form <c>"&lt;type&gt; @&lt;size&gt;mm"</c> back to base type name and size_mm.
        /// </summary>
        public static bool TryParseTextSizeVariantName(string revitTypeName, out string baseTypeName, out double sizeMm)
        {
            baseTypeName = revitTypeName ?? string.Empty;
            sizeMm = 0.0;
            if (string.IsNullOrWhiteSpace(revitTypeName))
                return false;

            int atPos = revitTypeName.LastIndexOf(" @", StringComparison.Ordinal);
            if (atPos <= 0)
                return false;

            string tail = revitTypeName.Substring(atPos + 2);
            if (!tail.EndsWith("mm", StringComparison.OrdinalIgnoreCase) || tail.Length <= 2)
                return false;

            string numStr = tail.Substring(0, tail.Length - 2);
            if (!double.TryParse(numStr, NumberStyles.Float, CultureInfo.InvariantCulture, out double parsed) || parsed <= 0.0)
                return false;

            baseTypeName = revitTypeName.Substring(0, atPos);
            sizeMm = parsed;
            return true;
        }

        /// <summary>
        /// Converts IR fill pattern dashes (mm; positive = dash, negative = space, 0 = dot) into alternating
        /// non-negative Revit FillGrid segment lengths in feet ([penDown, penUp, ...], even length).
        /// </summary>
        public static List<double> ConvertFillGridDashesToRevitSegmentsFeet(IList<double> dashesMm)
        {
            var result = new List<double>();
            if (dashesMm == null || dashesMm.Count == 0)
                return result;

            foreach (double raw in dashesMm)
            {
                if (double.IsNaN(raw) || double.IsInfinity(raw))
                    continue;
                result.Add(Math.Abs(raw) * FeetPerMm);
            }

            if (result.Count % 2 == 1)
                result.Add(1.0 * FeetPerMm);

            return result;
        }

        /// <summary>
        /// Clamps a pen weight to Revit's supported 1..16 range, reporting whether clamping occurred.
        /// </summary>
        public static int ClampRevitLineWeight(int pen, out bool clamped)
        {
            if (pen < 1)
            {
                clamped = true;
                return 1;
            }
            if (pen > 16)
            {
                clamped = true;
                return 16;
            }
            clamped = false;
            return pen;
        }

        /// <summary>
        /// Converts a Revit paper-space length in feet (such as <c>RevisionSettings.RevisionCloudSpacing</c>)
        /// to model-space millimeters at the given view scale (<c>spacingFt * 304.8 * max(1, viewScale)</c>).
        /// </summary>
        public static double PaperFeetToModelMm(double spacingFt, int viewScale)
        {
            int scale = viewScale > 0 ? viewScale : 1;
            return spacingFt * MmPerFoot * scale;
        }

        /// <summary>
        /// Returns <c>true</c> when an IR revision cloud <paramref name="requestedArcMm"/> differs significantly
        /// from the document-level effective arc spacing <paramref name="actualArcMm"/>.
        /// </summary>
        public static bool DoesRevisionCloudArcLengthDrift(
            double requestedArcMm,
            double actualArcMm,
            double absToleranceMm = 5.0,
            double relTolerance = 0.1)
        {
            if (double.IsNaN(requestedArcMm) || double.IsInfinity(requestedArcMm) || requestedArcMm <= 0.0)
                return false;
            if (double.IsNaN(actualArcMm) || double.IsInfinity(actualArcMm) || actualArcMm <= 0.0)
                return false;
            double diff = Math.Abs(requestedArcMm - actualArcMm);
            double threshold = Math.Max(absToleranceMm, actualArcMm * relTolerance);
            return diff > threshold;
        }

        /// <summary>
        /// Normalizes a pulled <c>FilledRegion</c> boundary line style name, returning <c>null</c>
        /// when the boundary uses Revit's invisible lines subcategory or is blank/unresolved.
        /// </summary>
        public static string NormalizePulledBoundaryLineStyle(string styleName, bool isInvisibleCategory)
        {
            if (isInvisibleCategory || string.IsNullOrWhiteSpace(styleName))
                return null;
            string trimmed = styleName.Trim();
            if (string.Equals(trimmed, "<Invisible lines>", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(trimmed, "<Невидимые линии>", StringComparison.OrdinalIgnoreCase))
            {
                return null;
            }
            return trimmed;
        }

        /// <summary>
        /// Computes the Revit <c>VIEWER_BOUND_OFFSET_FAR</c> (in feet, measured from the view's actual cut plane
        /// <paramref name="viewOriginWorldFt"/> along <paramref name="lookDirUnit"/>) so the physical far clip plane
        /// lands at <paramref name="farFt"/> from <paramref name="lineStartWorldFt"/> along <paramref name="lookDirUnit"/>.
        /// Compensates for elevation marker cut-plane head offsets that shift <c>View.Origin</c> relative to the IR line.
        /// </summary>
        public static double ComputeRevitFarClipOffsetFeet(
            (double X, double Y, double Z) lineStartWorldFt,
            (double X, double Y, double Z) lookDirUnit,
            (double X, double Y, double Z) viewOriginWorldFt,
            double farFt,
            double fallbackDepthFt)
        {
            double originShiftFt =
                (viewOriginWorldFt.X - lineStartWorldFt.X) * lookDirUnit.X +
                (viewOriginWorldFt.Y - lineStartWorldFt.Y) * lookDirUnit.Y;
            double offsetFt = farFt - originShiftFt;
            return offsetFt > 1e-4 ? offsetFt : fallbackDepthFt;
        }

        /// <summary>
        /// Computes the pulled IR <c>far</c> distance (in IR units, measured from <paramref name="lineStartWorldFt"/>
        /// along <paramref name="lookDirUnit"/>) given Revit's <c>VIEWER_BOUND_OFFSET_FAR</c> (<paramref name="farOffsetFt"/>)
        /// measured from <paramref name="viewOriginWorldFt"/>. Exact inverse of <see cref="ComputeRevitFarClipOffsetFeet"/>.
        /// </summary>
        public static double ComputePulledFarIr(
            (double X, double Y, double Z) lineStartWorldFt,
            (double X, double Y, double Z) lookDirUnit,
            (double X, double Y, double Z) viewOriginWorldFt,
            double farOffsetFt,
            double toFeetFactor)
        {
            double originShiftFt =
                (viewOriginWorldFt.X - lineStartWorldFt.X) * lookDirUnit.X +
                (viewOriginWorldFt.Y - lineStartWorldFt.Y) * lookDirUnit.Y;
            return (originShiftFt + farOffsetFt) / toFeetFactor;
        }

        // ------------------------------------------------------------------
        // Viewport projected crop-center registration helpers (#63)
        // ------------------------------------------------------------------

        /// <summary>
        /// Returns <c>true</c> for orthographic cropped model 2D view types whose sheet viewport
        /// registration should align to the projected model <c>CropBox</c> center rather than
        /// <c>Viewport.GetBoxCenter()</c> (which is shifted asymmetrically by grid bubbles, level
        /// heads, and protruding annotations outside the crop box).
        /// Drafting views, sheets, schedules, legends, and 3D views return <c>false</c>.
        /// </summary>
        public static bool IsCropRegisteredViewportViewType(string viewTypeName)
        {
            if (string.IsNullOrWhiteSpace(viewTypeName))
                return false;
            switch (viewTypeName.Trim().ToLowerInvariant())
            {
                case "floorplan":
                case "ceilingplan":
                case "section":
                case "elevation":
                case "detail":
                    return true;
                default:
                    return false;
            }
        }

        /// <summary>
        /// Computes the adjusted Revit <c>Viewport.SetBoxCenter</c> coordinate (in sheet feet)
        /// so that the viewport's projected model crop center lands exactly at
        /// <paramref name="targetCropCenterFt"/>:
        /// <c>adjustedBoxCenter = currentBoxCenter + (targetCropCenter - currentProjectedCropCenter)</c>.
        /// Compensates for asymmetric annotation/datum protrusions (e.g. grid bubbles at top and
        /// level heads on the right of section/elevation viewports) while preserving exact round-trip
        /// idempotency (<c>delta == 0</c> once aligned).
        /// </summary>
        public static (double X, double Y) ComputeAdjustedViewportBoxCenter(
            (double X, double Y) currentBoxCenterFt,
            (double X, double Y) currentProjectedCropCenterFt,
            (double X, double Y) targetCropCenterFt)
        {
            double dx = targetCropCenterFt.X - currentProjectedCropCenterFt.X;
            double dy = targetCropCenterFt.Y - currentProjectedCropCenterFt.Y;
            return (currentBoxCenterFt.X + dx, currentBoxCenterFt.Y + dy);
        }

        /// <summary>
        /// Computes the 2D AABB midpoint <c>(0.5*(minX+maxX), 0.5*(minY+maxY))</c> of finite 2D points.
        /// Returns <c>false</c> when no finite points exist.
        /// </summary>
        public static bool TryCompute2DBoundsCenter(
            IReadOnlyList<(double X, double Y)> points,
            out double centerX,
            out double centerY)
        {
            centerX = 0.0;
            centerY = 0.0;
            if (points == null || points.Count == 0)
                return false;

            double minX = double.PositiveInfinity, maxX = double.NegativeInfinity;
            double minY = double.PositiveInfinity, maxY = double.NegativeInfinity;
            int valid = 0;

            for (int i = 0; i < points.Count; i++)
            {
                double x = points[i].X;
                double y = points[i].Y;
                if (double.IsNaN(x) || double.IsInfinity(x) || double.IsNaN(y) || double.IsInfinity(y))
                    continue;
                if (x < minX) minX = x;
                if (x > maxX) maxX = x;
                if (y < minY) minY = y;
                if (y > maxY) maxY = y;
                valid++;
            }

            if (valid == 0 || double.IsInfinity(minX) || double.IsInfinity(minY))
                return false;

            centerX = 0.5 * (minX + maxX);
            centerY = 0.5 * (minY + maxY);
            return true;
        }
    }
}
