using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using Autodesk.Revit.DB;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed 3D vector for headless candidate face/edge scoring without RevitAPI.dll.
    /// </summary>
    internal readonly struct Vec3
    {
        public double X { get; }
        public double Y { get; }
        public double Z { get; }

        public Vec3(double x, double y, double z)
        {
            X = x;
            Y = y;
            Z = z;
        }

        public static readonly Vec3 Zero = new Vec3(0.0, 0.0, 0.0);
        public static readonly Vec3 BasisX = new Vec3(1.0, 0.0, 0.0);
        public static readonly Vec3 BasisY = new Vec3(0.0, 1.0, 0.0);
        public static readonly Vec3 BasisZ = new Vec3(0.0, 0.0, 1.0);

        public double Length => Math.Sqrt(X * X + Y * Y + Z * Z);

        public Vec3 Normalize()
        {
            double len = Length;
            return len > 1e-12 ? new Vec3(X / len, Y / len, Z / len) : Zero;
        }

        public double Dot(Vec3 other) => X * other.X + Y * other.Y + Z * other.Z;

        public Vec3 Cross(Vec3 other) => new Vec3(
            Y * other.Z - Z * other.Y,
            Z * other.X - X * other.Z,
            X * other.Y - Y * other.X);

        public Vec3 Add(Vec3 other) => new Vec3(X + other.X, Y + other.Y, Z + other.Z);
        public Vec3 Sub(Vec3 other) => new Vec3(X - other.X, Y - other.Y, Z - other.Z);
        public Vec3 Scale(double s) => new Vec3(X * s, Y * s, Z * s);
        public Vec3 Negate() => new Vec3(-X, -Y, -Z);
        public double DistanceTo(Vec3 other) => Sub(other).Length;
    }

    /// <summary>
    /// Pure-managed 3D affine transform used to test nested GeometryInstance symbol-to-world
    /// coordinate and ray-cast transformations without RevitAPI.dll.
    /// </summary>
    internal readonly struct AffineTransform3D
    {
        public Vec3 BasisX { get; }
        public Vec3 BasisY { get; }
        public Vec3 BasisZ { get; }
        public Vec3 Origin { get; }

        public AffineTransform3D(Vec3 basisX, Vec3 basisY, Vec3 basisZ, Vec3 origin)
        {
            BasisX = basisX;
            BasisY = basisY;
            BasisZ = basisZ;
            Origin = origin;
        }

        public static readonly AffineTransform3D Identity = new AffineTransform3D(
            Vec3.BasisX, Vec3.BasisY, Vec3.BasisZ, Vec3.Zero);

        public Vec3 OfVector(Vec3 v) => new Vec3(
            BasisX.X * v.X + BasisY.X * v.Y + BasisZ.X * v.Z,
            BasisX.Y * v.X + BasisY.Y * v.Y + BasisZ.Y * v.Z,
            BasisX.Z * v.X + BasisY.Z * v.Y + BasisZ.Z * v.Z);

        public Vec3 OfPoint(Vec3 p) => OfVector(p).Add(Origin);

        public AffineTransform3D Multiply(AffineTransform3D inner) => new AffineTransform3D(
            OfVector(inner.BasisX),
            OfVector(inner.BasisY),
            OfVector(inner.BasisZ),
            OfPoint(inner.Origin));

        public double Determinant() => BasisX.Dot(BasisY.Cross(BasisZ));

        public AffineTransform3D Inverse()
        {
            double det = Determinant();
            if (Math.Abs(det) <= 1e-12)
                throw new InvalidOperationException("Cannot invert singular AffineTransform3D.");

            double invDet = 1.0 / det;
            Vec3 r0 = BasisY.Cross(BasisZ).Scale(invDet);
            Vec3 r1 = BasisZ.Cross(BasisX).Scale(invDet);
            Vec3 r2 = BasisX.Cross(BasisY).Scale(invDet);

            var invBx = new Vec3(r0.X, r1.X, r2.X);
            var invBy = new Vec3(r0.Y, r1.Y, r2.Y);
            var invBz = new Vec3(r0.Z, r1.Z, r2.Z);

            var invOrigin = new Vec3(
                -r0.Dot(Origin),
                -r1.Dot(Origin),
                -r2.Dot(Origin));

            return new AffineTransform3D(invBx, invBy, invBz, invOrigin);
        }

        public (Vec3 LocalStart, Vec3 LocalEnd, Vec3 LocalCenter) TransformRayToLocal(
            Vec3 worldStart,
            Vec3 worldEnd,
            Vec3 worldCenter)
        {
            var inv = Inverse();
            return (inv.OfPoint(worldStart), inv.OfPoint(worldEnd), inv.OfPoint(worldCenter));
        }

        public (Vec3 WorldPoint, Vec3 WorldNormal) TransformHitToWorld(Vec3 localPoint, Vec3 localNormal)
        {
            return (OfPoint(localPoint), OfVector(localNormal).Normalize());
        }
    }

    /// <summary>
    /// Pure-managed mirror of Revit's <c>FamilyInstanceReferenceType</c> used for headless
    /// priority ordering tests without loading RevitAPI.dll.
    /// </summary>
    internal enum SemanticFamilyRefKind
    {
        CenterLeftRight,
        CenterFrontBack,
        CenterElevation,
        Left,
        Right,
        Front,
        Back,
        Top,
        Bottom
    }

    /// <summary>
    /// Pure-managed description of a candidate planar face or edge extracted from a Revit element.
    /// </summary>
    internal readonly struct RefCandidate
    {
        public Vec3 Normal { get; }
        public Vec3 Origin { get; }
        public bool IsFace { get; }
        public bool IsEdge { get; }
        public string Name { get; }
        public bool IsExteriorWallSide { get; }
        public bool IsInteriorWallSide { get; }

        public RefCandidate(
            Vec3 normal,
            Vec3 origin,
            bool isFace = true,
            bool isEdge = false,
            string name = null,
            bool isExteriorWallSide = false,
            bool isInteriorWallSide = false)
        {
            Normal = normal;
            Origin = origin;
            IsFace = isFace;
            IsEdge = isEdge;
            Name = name;
            IsExteriorWallSide = isExteriorWallSide;
            IsInteriorWallSide = isInteriorWallSide;
        }
    }

    /// <summary>
    /// Pure-managed basis of the active view and host element used for semantic face/edge disambiguation.
    /// </summary>
    internal readonly struct ViewBasis3D
    {
        public Vec3 Right { get; }
        public Vec3 Up { get; }
        public Vec3 ViewDir { get; }
        public Vec3 ViewOrigin { get; }
        public double ToFeetFactor { get; }
        public Vec3 ElementDir { get; }
        public Vec3 ElementLeft { get; }
        public Vec3 ElementOrigin { get; }
        public bool ElementFlipped { get; }

        public ViewBasis3D(
            Vec3 right,
            Vec3 up,
            Vec3 viewDir,
            Vec3 viewOrigin,
            double toFeetFactor,
            Vec3 elementDir,
            Vec3 elementLeft,
            Vec3 elementOrigin,
            bool elementFlipped = false)
        {
            Right = right.Normalize();
            Up = up.Normalize();
            ViewDir = viewDir.Normalize();
            ViewOrigin = viewOrigin;
            ToFeetFactor = toFeetFactor > 1e-12 ? toFeetFactor : ViewCoordProjector.FeetPerMm;
            ElementDir = elementDir.Length > 1e-12 ? elementDir.Normalize() : Right;
            ElementLeft = elementLeft.Length > 1e-12 ? elementLeft.Normalize() : Up;
            ElementOrigin = elementOrigin;
            ElementFlipped = elementFlipped;
        }

        public (double U, double V) ProjectToView2d(Vec3 worldFt)
        {
            var d = worldFt.Sub(ViewOrigin);
            return (d.Dot(Right) / ToFeetFactor, d.Dot(Up) / ToFeetFactor);
        }
    }

    /// <summary>
    /// Pure-managed candidate face or cut-edge for <c>SpotDimension</c> placement scoring.
    /// For faces, <see cref="Normal"/> holds the outward face normal; for edges, it holds the edge tangent direction.
    /// </summary>
    internal readonly struct SpotHostCandidate
    {
        public bool IsFace { get; }
        public bool IsEdge { get; }
        public Vec3 WorldPoint { get; }
        public Vec3 Normal { get; }
        public bool IsRayHit { get; }

        public SpotHostCandidate(
            bool isFace,
            bool isEdge,
            Vec3 worldPoint,
            Vec3 normal,
            bool isRayHit)
        {
            IsFace = isFace;
            IsEdge = isEdge;
            WorldPoint = worldPoint;
            Normal = normal;
            IsRayHit = isRayHit;
        }
    }

    /// <summary>
    /// Pure-managed candidate face/edge scoring engine with ZERO RevitAPI.dll dependency so all
    /// disambiguation logic (wall side faces with Flipped, extremal end faces, mitred edge fallback,
    /// hint point disambiguation, vertical-view spot face vs cut-edge fallback) is directly unit-tested headlessly.
    /// </summary>
    internal static class DimensionReferenceScoring
    {
        public const double NormalAlignmentThreshold = 0.85;
        public const double SpotFaceViewAlignmentMin = 0.1;

        /// <summary>
        /// Returns <c>true</c> when a face with outward <paramref name="faceNormal"/> is not edge-on
        /// to <paramref name="viewDir"/> (<c>|normal · viewDir| &gt; 0.1</c>) and therefore valid for
        /// Revit <c>NewSpotElevation</c> / <c>NewSpotCoordinate</c>.
        /// </summary>
        public static bool IsFaceAcceptableForSpotInView(Vec3 faceNormal, Vec3 viewDir)
        {
            Vec3 n = faceNormal.Normalize();
            Vec3 vd = viewDir.Normalize();
            if (n.Length < 0.5 || vd.Length < 0.5)
                return false;
            return Math.Abs(n.Dot(vd)) > SpotFaceViewAlignmentMin;
        }

        /// <summary>
        /// Selects the best face or cut-edge candidate index for placing a <c>SpotDimension</c> at
        /// <paramref name="targetPointFt"/> in a view looking along <c>-viewDir</c>.
        /// Rejects edge-on faces (<c>|normal · viewDir| &lt;= 0.1</c>, e.g. horizontal slab faces in vertical
        /// section/elevation views) and falls back to the nearest horizontal/cut edge in vertical views.
        /// </summary>
        public static int SelectBestSpotHostCandidateIndex(
            IReadOnlyList<SpotHostCandidate> candidates,
            Vec3 targetPointFt,
            Vec3 viewDir,
            bool edgesOnly = false)
        {
            if (candidates == null || candidates.Count == 0)
                return -1;

            Vec3 vd = viewDir.Normalize();
            bool isVerticalView = Math.Abs(vd.Z) < 0.5;

            var inViewRayFaces = new List<int>();
            var behindRayFaces = new List<int>();
            var projFaces = new List<int>();
            var edges = new List<int>();

            for (int i = 0; i < candidates.Count; i++)
            {
                var c = candidates[i];
                if (c.IsEdge && !c.IsFace)
                {
                    edges.Add(i);
                    continue;
                }

                if (edgesOnly)
                    continue;

                // Reject edge-on faces (|normal · viewDir| <= 0.1) in all views
                if (c.Normal.Length >= 0.5 && !IsFaceAcceptableForSpotInView(c.Normal, vd))
                    continue;

                if (c.IsRayHit)
                {
                    double depth = c.WorldPoint.Sub(targetPointFt).Dot(vd);
                    if (isVerticalView && depth > 0.05)
                        behindRayFaces.Add(i);
                    else
                        inViewRayFaces.Add(i);
                }
                else
                {
                    projFaces.Add(i);
                }
            }

            int PickBestRayFace(List<int> pool)
            {
                int best = pool[0];
                double bestScore = double.NegativeInfinity;
                foreach (int idx in pool)
                {
                    var c = candidates[idx];
                    double depth = c.WorldPoint.Sub(targetPointFt).Dot(vd);
                    double facingBonus = c.Normal.Length >= 0.5 && c.Normal.Normalize().Dot(vd) > 0.0 ? 1000.0 : 0.0;
                    double score = facingBonus + depth;
                    if (score > bestScore)
                    {
                        bestScore = score;
                        best = idx;
                    }
                }
                return best;
            }

            int PickBestEdge(List<int> pool)
            {
                int best = pool[0];
                double bestPenalty = double.PositiveInfinity;
                foreach (int idx in pool)
                {
                    var c = candidates[idx];
                    Vec3 delta = c.WorldPoint.Sub(targetPointFt);
                    double depth = delta.Dot(vd);
                    Vec3 inPlane = delta.Sub(vd.Scale(depth));
                    double planeDist = inPlane.Length;

                    bool isHorizontalEdge = c.Normal.Length >= 0.5 && Math.Abs(c.Normal.Normalize().Z) < 0.25;
                    bool behindCutPlane = isVerticalView && depth > 0.05;

                    double penalty = planeDist * 1000.0 + delta.Length;
                    if (behindCutPlane) penalty += 5000.0;
                    if (isVerticalView && !isHorizontalEdge) penalty += 25.0;

                    if (penalty < bestPenalty)
                    {
                        bestPenalty = penalty;
                        best = idx;
                    }
                }
                return best;
            }

            if (edgesOnly)
                return edges.Count > 0 ? PickBestEdge(edges) : -1;

            if (inViewRayFaces.Count > 0)
                return PickBestRayFace(inViewRayFaces);

            if (isVerticalView && edges.Count > 0)
                return PickBestEdge(edges);

            if (projFaces.Count > 0)
            {
                int best = projFaces[0];
                double bestDist = double.PositiveInfinity;
                foreach (int idx in projFaces)
                {
                    double d = candidates[idx].WorldPoint.DistanceTo(targetPointFt);
                    if (d < bestDist)
                    {
                        bestDist = d;
                        best = idx;
                    }
                }
                return best;
            }

            if (edges.Count > 0)
                return PickBestEdge(edges);

            if (behindRayFaces.Count > 0)
                return PickBestRayFace(behindRayFaces);

            return -1;
        }

        /// <summary>
        /// Resolves whether a wall's semantic side face (<c>"left"</c> vs <c>"right"</c>) maps to Revit's
        /// <c>ShellLayerType.Exterior</c> (<c>true</c>) or <c>ShellLayerType.Interior</c> (<c>false</c>),
        /// respecting <paramref name="wallFlipped"/>.
        /// In Revit, an unflipped wall drawn Start->End has Exterior on the Left (+Y for +X wall);
        /// flipping swaps Exterior and Interior relative to Start->End.
        /// </summary>
        public static bool WallSemanticSideIsExterior(string semanticFace, bool wallFlipped)
        {
            string norm = (semanticFace ?? string.Empty).Trim().ToLowerInvariant();
            bool isLeft = norm == "left";
            return isLeft ^ wallFlipped;
        }

        /// <summary>
        /// Computes the expected outward normal direction for a semantic face name given the element/view basis.
        /// Returns <see cref="Vec3.Zero"/> when the semantic face does not constrain a unique normal (e.g. edge/plane/centre).
        /// </summary>
        public static Vec3 GetExpectedNormal(string semanticFace, ViewBasis3D basis)
        {
            string norm = (semanticFace ?? string.Empty).Trim().ToLowerInvariant();
            switch (norm)
            {
                case "left":
                    return basis.ElementLeft.Normalize();
                case "right":
                    return basis.ElementLeft.Negate().Normalize();
                case "start":
                    return basis.ElementDir.Negate().Normalize();
                case "end":
                    return basis.ElementDir.Normalize();
                case "top":
                    return Vec3.BasisZ;
                case "bottom":
                    return Vec3.BasisZ.Negate();
                default:
                    return Vec3.Zero;
            }
        }

        /// <summary>
        /// Selects the best candidate face or edge index from <paramref name="candidates"/> matching
        /// <paramref name="semanticFace"/>, optional <paramref name="hintPoint2d"/>, and <paramref name="viewBasis"/>.
        /// Prefers planar faces matching the expected normal and falls back to corner/vertical edges
        /// (e.g. mitred wall ends) when no planar face matches the expected normal.
        /// Returns <c>-1</c> if <paramref name="candidates"/> is null or empty.
        /// </summary>
        public static int SelectBestCandidateIndex(
            IReadOnlyList<RefCandidate> candidates,
            string semanticFace,
            (double U, double V)? hintPoint2d,
            ViewBasis3D viewBasis,
            Func<Vec3, (double U, double V)> customProjector = null,
            string anchorIndex = null)
        {
            if (candidates == null || candidates.Count == 0)
                return -1;

            string normFace = (semanticFace ?? string.Empty).Trim().ToLowerInvariant();
            Func<Vec3, (double U, double V)> project = customProjector ?? viewBasis.ProjectToView2d;

            // 1. Named reference plane exact match when semanticFace == "plane" and anchorIndex is specified
            if (normFace == "plane" && !string.IsNullOrWhiteSpace(anchorIndex))
            {
                string wantName = anchorIndex.Trim();
                int bestNamedIdx = -1;
                double bestNamedDist = double.PositiveInfinity;
                for (int i = 0; i < candidates.Count; i++)
                {
                    if (!string.Equals(candidates[i].Name?.Trim(), wantName, StringComparison.OrdinalIgnoreCase))
                        continue;
                    double d = HintDistanceIr(candidates[i].Origin, hintPoint2d, project);
                    if (d < bestNamedDist)
                    {
                        bestNamedDist = d;
                        bestNamedIdx = i;
                    }
                }
                if (bestNamedIdx >= 0)
                    return bestNamedIdx;
            }

            Vec3 expectedNormal = GetExpectedNormal(normFace, viewBasis);
            bool hasExpectedNormal = expectedNormal.Length > 0.5;

            // 2. Partition candidates into matching faces vs fallback edges vs remaining faces
            var matchingFaceIndices = new List<int>();
            var edgeIndices = new List<int>();
            var allFaceIndices = new List<int>();

            bool wantWallExterior = normFace == "left" || normFace == "right"
                ? WallSemanticSideIsExterior(normFace, viewBasis.ElementFlipped)
                : false;

            for (int i = 0; i < candidates.Count; i++)
            {
                var c = candidates[i];
                if (c.IsEdge && !c.IsFace)
                {
                    edgeIndices.Add(i);
                    continue;
                }

                allFaceIndices.Add(i);

                if (normFace == "left" || normFace == "right")
                {
                    if (c.IsExteriorWallSide || c.IsInteriorWallSide)
                    {
                        if ((wantWallExterior && c.IsExteriorWallSide) || (!wantWallExterior && c.IsInteriorWallSide))
                            matchingFaceIndices.Add(i);
                        continue;
                    }
                }

                if (hasExpectedNormal)
                {
                    double dot = c.Normal.Normalize().Dot(expectedNormal);
                    if (dot >= NormalAlignmentThreshold)
                        matchingFaceIndices.Add(i);
                }
                else
                {
                    matchingFaceIndices.Add(i);
                }
            }

            // 3. Choose candidate pool:
            //    - For "edge": prefer edges directly, fallback to all faces
            //    - For normal-constrained faces (start/end/top/bottom/left/right):
            //      prefer normal-matching faces; if none match (e.g. mitred wall end) and edges exist,
            //      fall back to corner edges; otherwise score all faces.
            List<int> pool;
            if (normFace == "edge")
            {
                pool = edgeIndices.Count > 0 ? edgeIndices : allFaceIndices;
            }
            else if (matchingFaceIndices.Count > 0)
            {
                pool = matchingFaceIndices;
            }
            else if (hasExpectedNormal && edgeIndices.Count > 0)
            {
                pool = edgeIndices;
            }
            else
            {
                pool = allFaceIndices.Count > 0 ? allFaceIndices : edgeIndices;
            }

            if (pool.Count == 0)
                return -1;

            // Compute extremal projection bounds across the pool along expectedNormal for normalized scoring
            double maxExtremal = double.NegativeInfinity;
            double minExtremal = double.PositiveInfinity;
            if (hasExpectedNormal)
            {
                foreach (int idx in pool)
                {
                    double ext = candidates[idx].Origin.Sub(viewBasis.ElementOrigin).Dot(expectedNormal);
                    if (ext > maxExtremal) maxExtremal = ext;
                    if (ext < minExtremal) minExtremal = ext;
                }
            }
            double extSpan = Math.Max(1e-6, maxExtremal - minExtremal);

            int bestIndex = pool[0];
            double bestScore = double.NegativeInfinity;

            foreach (int idx in pool)
            {
                var c = candidates[idx];
                double score = 0.0;

                // Normal alignment bonus
                if (hasExpectedNormal && c.Normal.Length > 0.5)
                {
                    double dot = c.Normal.Normalize().Dot(expectedNormal);
                    score += dot * 100.0;
                }

                // Extremal extent along expected normal (e.g., outermost start/end/top/bottom face or mitred corner)
                if (hasExpectedNormal)
                {
                    double ext = c.Origin.Sub(viewBasis.ElementOrigin).Dot(expectedNormal);
                    double normExt = (ext - minExtremal) / extSpan; // 0..1
                    score += normExt * 50.0;
                }

                // Hint point proximity tie-breaker and disambiguator (dominant when multiple faces share normal/extent)
                if (hintPoint2d.HasValue)
                {
                    double distIr = HintDistanceIr(c.Origin, hintPoint2d, project);
                    double distMm = distIr * viewBasis.ToFeetFactor * ViewCoordProjector.MmPerFoot;
                    // Smooth proximity bonus in (0, 200]: within 10mm ~ 190..200, at 1000mm ~ 18, decays monotonically
                    score += 200.0 / (1.0 + distMm / 100.0);
                }

                if (score > bestScore)
                {
                    bestScore = score;
                    bestIndex = idx;
                }
            }

            return bestIndex;
        }

        private static double HintDistanceIr(
            Vec3 worldFt,
            (double U, double V)? hintPoint2d,
            Func<Vec3, (double U, double V)> project)
        {
            if (!hintPoint2d.HasValue)
                return 0.0;
            var (u, v) = project(worldFt);
            double du = u - hintPoint2d.Value.U;
            double dv = v - hintPoint2d.Value.V;
            return Math.Sqrt(du * du + dv * dv);
        }

        /// <summary>
        /// Computes the best-matching dimension line direction in 2D view coordinates from <paramref name="dimKind"/>,
        /// optional <paramref name="orient"/>, and reference hints.
        /// Returns a unit 2D vector <c>(Du, Dv)</c> in view-local coordinates.
        /// </summary>
        public static (double Du, double Dv) ComputeDimensionDirection2D(
            string dimKind,
            string orient,
            IReadOnlyList<(bool IsLine, (double U, double V) A, (double U, double V) B)> hints)
        {
            string kind = (dimKind ?? "aligned").Trim().ToLowerInvariant();
            string ori = (orient ?? string.Empty).Trim().ToLowerInvariant();

            if (!string.IsNullOrEmpty(ori))
            {
                if (ori == "horizontal" || ori == "h" || ori == "x" || ori == "u")
                    return (1.0, 0.0);
                if (ori == "vertical" || ori == "v" || ori == "y")
                    return (0.0, 1.0);
                if (double.TryParse(ori, NumberStyles.Float, CultureInfo.InvariantCulture, out double deg))
                {
                    double rad = deg * (Math.PI / 180.0);
                    return (Math.Cos(rad), Math.Sin(rad));
                }
            }

            // For aligned dimensions (or linear without explicit orient), prefer perpendicular to a hint line
            if (hints != null)
            {
                foreach (var h in hints)
                {
                    if (h.IsLine)
                    {
                        double lx = h.B.U - h.A.U;
                        double ly = h.B.V - h.A.V;
                        double len = Math.Sqrt(lx * lx + ly * ly);
                        if (len > 1e-6)
                        {
                            // Perpendicular to the reference line is the measurement direction
                            double du = -ly / len;
                            double dv = lx / len;
                            // Canonicalize sign for stability
                            if (du < -1e-6 || (Math.Abs(du) <= 1e-6 && dv < 0.0))
                            {
                                du = -du;
                                dv = -dv;
                            }
                            return (du, dv);
                        }
                    }
                }

                // Otherwise use vector from first hint anchor point to last hint anchor point
                if (hints.Count >= 2)
                {
                    var p0 = hints[0].IsLine
                        ? (0.5 * (hints[0].A.U + hints[0].B.U), 0.5 * (hints[0].A.V + hints[0].B.V))
                        : hints[0].A;
                    var last = hints[hints.Count - 1];
                    var p1 = last.IsLine
                        ? (0.5 * (last.A.U + last.B.U), 0.5 * (last.A.V + last.B.V))
                        : last.A;

                    double dx = p1.Item1 - p0.Item1;
                    double dy = p1.Item2 - p0.Item2;
                    double len = Math.Sqrt(dx * dx + dy * dy);
                    if (len > 1e-6)
                    {
                        if (kind == "linear")
                            return Math.Abs(dx) >= Math.Abs(dy) ? (1.0, 0.0) : (0.0, 1.0);
                        return (dx / len, dy / len);
                    }
                }
            }

            return (1.0, 0.0);
        }

        /// <summary>
        /// Determines the ordered list of <see cref="SemanticFamilyRefKind"/> reference planes to query
        /// on a <c>FamilyInstance</c> for a given IR <paramref name="semanticFace"/> and dimension direction.
        /// Matches <c>BuildPulledDimRef</c> (<c>Front</c> -&gt; <c>"start"</c>, <c>Back</c> -&gt; <c>"end"</c>,
        /// <c>Left</c> -&gt; <c>"left"</c>, <c>Right</c> -&gt; <c>"right"</c>), falling back to
        /// <c>Left</c>/<c>Right</c> first for <c>"start"</c>/<c>"end"</c> only when <paramref name="dimLineDir"/>
        /// aligns primarily with <paramref name="basisX"/> (e.g. along a host wall).
        /// </summary>
        public static List<SemanticFamilyRefKind> GetFamilyInstanceRefPriority(
            string semanticFace,
            Vec3 basisX,
            Vec3 basisY,
            Vec3 basisZ,
            Vec3 dimLineDir)
        {
            var result = new List<SemanticFamilyRefKind>();
            string face = (semanticFace ?? string.Empty).Trim().ToLowerInvariant();
            Vec3 bx = basisX.Normalize();
            Vec3 by = basisY.Normalize();
            Vec3 bz = basisZ.Normalize();
            Vec3 dimDir = dimLineDir.Length > 1e-9 ? dimLineDir.Normalize() : Vec3.Zero;

            double dX = dimDir.Length > 0.5 ? Math.Abs(bx.Dot(dimDir)) : 0.0;
            double dY = dimDir.Length > 0.5 ? Math.Abs(by.Dot(dimDir)) : 0.0;
            double dZ = dimDir.Length > 0.5 ? Math.Abs(bz.Dot(dimDir)) : 0.0;

            switch (face)
            {
                case "centre":
                {
                    var ranked = new[]
                    {
                        (Score: dX, Kind: SemanticFamilyRefKind.CenterLeftRight),
                        (Score: dY, Kind: SemanticFamilyRefKind.CenterFrontBack),
                        (Score: dZ, Kind: SemanticFamilyRefKind.CenterElevation)
                    }.OrderByDescending(x => x.Score);
                    foreach (var item in ranked)
                        result.Add(item.Kind);
                    break;
                }
                case "across":
                {
                    if (dY >= dX)
                    {
                        result.Add(SemanticFamilyRefKind.CenterFrontBack);
                        result.Add(SemanticFamilyRefKind.CenterLeftRight);
                    }
                    else
                    {
                        result.Add(SemanticFamilyRefKind.CenterLeftRight);
                        result.Add(SemanticFamilyRefKind.CenterFrontBack);
                    }
                    break;
                }
                case "left":
                    result.Add(SemanticFamilyRefKind.Left);
                    break;
                case "right":
                    result.Add(SemanticFamilyRefKind.Right);
                    break;
                case "start":
                    // Prefer Front (matching BuildPulledDimRef) unless dimLineDir aligns strongly with BasisX
                    if (dX > dY + 1e-3)
                    {
                        result.Add(SemanticFamilyRefKind.Left);
                        result.Add(SemanticFamilyRefKind.Front);
                    }
                    else
                    {
                        result.Add(SemanticFamilyRefKind.Front);
                        result.Add(SemanticFamilyRefKind.Left);
                    }
                    break;
                case "end":
                    // Prefer Back (matching BuildPulledDimRef) unless dimLineDir aligns strongly with BasisX
                    if (dX > dY + 1e-3)
                    {
                        result.Add(SemanticFamilyRefKind.Right);
                        result.Add(SemanticFamilyRefKind.Back);
                    }
                    else
                    {
                        result.Add(SemanticFamilyRefKind.Back);
                        result.Add(SemanticFamilyRefKind.Right);
                    }
                    break;
                case "top":
                    result.Add(SemanticFamilyRefKind.Top);
                    break;
                case "bottom":
                    result.Add(SemanticFamilyRefKind.Bottom);
                    break;
            }

            return result;
        }
    }

    /// <summary>
    /// Resolves Scene/BIM IR v0.4 <c>DimRef</c> entries and <c>Spot</c> points to Revit <see cref="Reference"/>
    /// objects, and performs reverse inference during <c>pull --drawings</c>.
    /// </summary>
    internal static class DimensionReferenceResolver
    {
        private static Vec3 ToVec3(XYZ p) => new Vec3(p.X, p.Y, p.Z);

        internal static bool TryParseDimRefHint(
            Dictionary<string, object> refObj,
            out bool isLine,
            out (double U, double V) p0,
            out (double U, double V) p1)
        {
            isLine = false;
            p0 = default;
            p1 = default;
            var hintObj = JsonCodec.FindObject(refObj, "hint");
            if (hintObj == null)
                return false;

            if (hintObj.TryGetValue("line", out var lineRaw) && lineRaw is IList<object> linePts && linePts.Count == 2 &&
                BimBuilder.TryReadPoint2(linePts[0], out double u0, out double v0) &&
                BimBuilder.TryReadPoint2(linePts[1], out double u1, out double v1))
            {
                isLine = true;
                p0 = (u0, v0);
                p1 = (u1, v1);
                return true;
            }

            if (hintObj.TryGetValue("point", out var ptRaw) && BimBuilder.TryReadPoint2(ptRaw, out double pu, out double pv))
            {
                isLine = false;
                p0 = (pu, pv);
                p1 = p0;
                return true;
            }

            return false;
        }

        internal static (double U, double V)? GetHintRepresentativePoint(Dictionary<string, object> refObj)
        {
            if (!TryParseDimRefHint(refObj, out bool isLine, out var p0, out var p1))
                return null;
            return isLine ? (0.5 * (p0.U + p1.U), 0.5 * (p0.V + p1.V)) : p0;
        }

        internal static Reference ResolveDimRef(
            Document doc,
            DrawingViewFrame frame,
            CoordContext ctx,
            Element targetElem,
            Dictionary<string, object> refObj,
            XYZ dimLineDir)
        {
            if (doc == null || frame?.View == null || targetElem == null || !targetElem.IsValidObject)
                return null;

            var anchorObj = JsonCodec.FindObject(refObj, "anchor");
            string face = (JsonCodec.GetString(anchorObj, "face", "centre") ?? "centre").Trim().ToLowerInvariant();
            string anchorIndex = JsonCodec.GetString(anchorObj, "index")?.Trim();
            string endPoint = JsonCodec.GetString(anchorObj, "point")?.Trim()?.ToLowerInvariant();
            var hintPt2d = GetHintRepresentativePoint(refObj);

            // 1. Grid
            if (targetElem is Grid grid)
            {
                return new Reference(grid);
            }

            // 2. Level
            if (targetElem is Level level)
            {
                return level.GetPlaneReference() ?? new Reference(level);
            }

            // 3. DetailCurve
            if (targetElem is DetailCurve dc && dc.GeometryCurve != null)
            {
                if (face == "start" || endPoint == "start")
                    return dc.GeometryCurve.GetEndPointReference(0) ?? dc.GeometryCurve.Reference;
                if (face == "end" || endPoint == "end")
                    return dc.GeometryCurve.GetEndPointReference(1) ?? dc.GeometryCurve.Reference;
                return dc.GeometryCurve.Reference;
            }

            // 4. Wall
            if (targetElem is Wall wall)
            {
                return ResolveWallReference(doc, frame, ctx, wall, face, anchorIndex, hintPt2d);
            }

            // 5. Floor / Ceiling / Roof / Toposolid (HostObject)
            if (targetElem is Floor || targetElem is Ceiling || targetElem is RoofBase || targetElem is Toposolid)
            {
                return ResolveHorizontalHostReference(doc, frame, ctx, (HostObject)targetElem, face, anchorIndex, hintPt2d);
            }

            // 6. FamilyInstance (Door, Window, Column, Component)
            if (targetElem is FamilyInstance fi)
            {
                return ResolveFamilyInstanceReference(doc, frame, ctx, fi, face, anchorIndex, hintPt2d, dimLineDir);
            }

            // 7. Generic fallback via planar faces & edges
            return ResolveGenericGeometryReference(doc, frame, ctx, targetElem, face, anchorIndex, hintPt2d);
        }

        private static ViewBasis3D BuildViewBasis(
            DrawingViewFrame frame,
            CoordContext ctx,
            Vec3 elementDir,
            Vec3 elementLeft,
            Vec3 elementOrigin,
            bool elementFlipped)
        {
            return new ViewBasis3D(
                ToVec3(frame.GetPlaneRight(ctx)),
                ToVec3(frame.GetPlaneUp(ctx)),
                ToVec3(frame.GetPlaneNormal()),
                new Vec3(frame.ViewOriginFt.X, frame.ViewOriginFt.Y, frame.ViewOriginFt.Z),
                frame.UnitsToFeet(ctx),
                elementDir,
                elementLeft,
                elementOrigin,
                elementFlipped);
        }

        private static Reference ResolveWallReference(
            Document doc,
            DrawingViewFrame frame,
            CoordContext ctx,
            Wall wall,
            string face,
            string anchorIndex,
            (double U, double V)? hintPt2d)
        {
            var lc = wall.Location as LocationCurve;
            Curve wallCurve = lc?.Curve;
            Vec3 elemDir = Vec3.BasisX;
            Vec3 elemOrigin = Vec3.Zero;
            if (wallCurve != null)
            {
                XYZ p0 = wallCurve.GetEndPoint(0);
                XYZ p1 = wallCurve.GetEndPoint(1);
                XYZ d = p1 - p0;
                if (d.GetLength() > 1e-9)
                    elemDir = ToVec3(d.Normalize());
                elemOrigin = ToVec3(p0);
            }
            // Left of wall direction in XY
            Vec3 elemLeft = new Vec3(-elemDir.Y, elemDir.X, 0.0).Normalize();
            var basis = BuildViewBasis(frame, ctx, elemDir, elemLeft, elemOrigin, wall.Flipped);

            // Wall centerline reference
            if (face == "centre" || face == "across")
            {
                Reference centerRef = TryFindWallCenterlineReference(wall, frame.View, wallCurve);
                if (centerRef != null)
                    return centerRef;
            }

            // Wall Left / Right -> HostObjectUtils.GetSideFaces respecting wall.Flipped
            if (face == "left" || face == "right")
            {
                bool wantExterior = DimensionReferenceScoring.WallSemanticSideIsExterior(face, wall.Flipped);
                var primaryLayer = wantExterior ? ShellLayerType.Exterior : ShellLayerType.Interior;
                var sideRef = PickBestHostSideFaceReference(wall, primaryLayer, face, hintPt2d, frame, ctx, basis);
                if (sideRef != null)
                    return sideRef;

                var secondaryLayer = wantExterior ? ShellLayerType.Interior : ShellLayerType.Exterior;
                var fallbackSide = PickBestHostSideFaceReference(wall, secondaryLayer, face, hintPt2d, frame, ctx, basis);
                if (fallbackSide != null)
                    return fallbackSide;
            }

            // Wall Start / End / Top / Bottom / Edge -> extremal PlanarFace matching expected normal,
            // falling back to corner vertical Edge.Reference if mitred
            return ResolveGeometryCandidates(
                wall, frame, ctx, face, anchorIndex, hintPt2d, basis, includeVerticalEdgesFallback: true);
        }

        private static Reference TryFindWallCenterlineReference(Wall wall, View view, Curve wallCurve)
        {
            XYZ targetMid = wallCurve != null ? wallCurve.Evaluate(0.5, true) : null;
            XYZ targetDir = null;
            if (wallCurve is Line wl)
                targetDir = wl.Direction.Normalize();

            // Primary: view geometry with ComputeReferences + IncludeNonVisibleObjects (never set DetailLevel when View is set!)
            Reference best = SearchGeometryForCenterlineCurve(
                wall.get_Geometry(new Options { ComputeReferences = true, IncludeNonVisibleObjects = true, View = view }),
                targetMid,
                targetDir);
            if (best != null)
                return best;

            // Secondary: model-space geometry without View filter
            best = SearchGeometryForCenterlineCurve(
                wall.get_Geometry(new Options { ComputeReferences = true, IncludeNonVisibleObjects = true, DetailLevel = ViewDetailLevel.Fine }),
                targetMid,
                targetDir);
            if (best != null)
                return best;

            return wallCurve?.Reference;
        }

        private static Reference SearchGeometryForCenterlineCurve(GeometryElement geom, XYZ targetMid, XYZ targetDir)
        {
            if (geom == null)
                return null;

            Reference bestRef = null;
            double bestScore = double.NegativeInfinity;

            foreach (GeometryObject obj in geom)
            {
                if (obj is Curve c && c.Reference != null)
                {
                    double score = 0.0;
                    if (c is Line l && targetDir != null)
                    {
                        double align = Math.Abs(l.Direction.Normalize().DotProduct(targetDir));
                        if (align < 0.95)
                            continue;
                        score += align * 100.0;
                    }
                    if (targetMid != null && c.IsBound)
                    {
                        XYZ mid = c.Evaluate(0.5, true);
                        double xyDist = Math.Sqrt(Math.Pow(mid.X - targetMid.X, 2) + Math.Pow(mid.Y - targetMid.Y, 2));
                        score += 100.0 / (1.0 + xyDist * ViewCoordProjector.MmPerFoot);
                    }
                    if (score > bestScore)
                    {
                        bestScore = score;
                        bestRef = c.Reference;
                    }
                }
            }

            return bestRef;
        }

        private static Reference PickBestHostSideFaceReference(
            HostObject host,
            ShellLayerType layerType,
            string semanticFace,
            (double U, double V)? hintPt2d,
            DrawingViewFrame frame,
            CoordContext ctx,
            ViewBasis3D basis)
        {
            IList<Reference> refs;
            try
            {
                refs = HostObjectUtils.GetSideFaces(host, layerType);
            }
            catch
            {
                return null;
            }
            if (refs == null || refs.Count == 0)
                return null;

            var candidates = new List<RefCandidate>(refs.Count);
            var validRefs = new List<Reference>(refs.Count);

            foreach (var r in refs)
            {
                if (r == null) continue;
                var go = host.GetGeometryObjectFromReference(r);
                if (go is PlanarFace pf)
                {
                    var bb = pf.GetBoundingBox();
                    var uvMid = new UV(0.5 * (bb.Min.U + bb.Max.U), 0.5 * (bb.Min.V + bb.Max.V));
                    XYZ origin = pf.Evaluate(uvMid);
                    candidates.Add(new RefCandidate(
                        ToVec3(pf.FaceNormal),
                        ToVec3(origin),
                        isFace: true,
                        isEdge: false,
                        isExteriorWallSide: layerType == ShellLayerType.Exterior,
                        isInteriorWallSide: layerType == ShellLayerType.Interior));
                    validRefs.Add(r);
                }
            }

            if (validRefs.Count == 0)
                return refs[0];

            int idx = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates,
                semanticFace,
                hintPt2d,
                basis,
                customProjector: p => frame.UnprojectPoint(new XYZ(p.X, p.Y, p.Z), ctx));
            return idx >= 0 && idx < validRefs.Count ? validRefs[idx] : validRefs[0];
        }

        private static Reference ResolveHorizontalHostReference(
            Document doc,
            DrawingViewFrame frame,
            CoordContext ctx,
            HostObject host,
            string face,
            string anchorIndex,
            (double U, double V)? hintPt2d)
        {
            var bbox = host.get_BoundingBox(frame.View) ?? host.get_BoundingBox(null);
            Vec3 origin = bbox != null
                ? ToVec3(0.5 * (bbox.Min + bbox.Max))
                : Vec3.Zero;
            var basis = BuildViewBasis(frame, ctx, Vec3.BasisX, Vec3.BasisY, origin, elementFlipped: false);

            if (face == "top" || face == "bottom")
            {
                IList<Reference> faceRefs = null;
                try
                {
                    faceRefs = face == "top"
                        ? HostObjectUtils.GetTopFaces(host)
                        : HostObjectUtils.GetBottomFaces(host);
                }
                catch
                {
                    faceRefs = null;
                }

                if (faceRefs != null && faceRefs.Count > 0)
                {
                    var candidates = new List<RefCandidate>();
                    var validRefs = new List<Reference>();
                    foreach (var r in faceRefs)
                    {
                        if (r == null) continue;
                        if (host.GetGeometryObjectFromReference(r) is PlanarFace pf)
                        {
                            // Filter planar horizontal face
                            if (Math.Abs(pf.FaceNormal.Z) < 0.7)
                                continue;
                            var bb = pf.GetBoundingBox();
                            var uvMid = new UV(0.5 * (bb.Min.U + bb.Max.U), 0.5 * (bb.Min.V + bb.Max.V));
                            candidates.Add(new RefCandidate(ToVec3(pf.FaceNormal), ToVec3(pf.Evaluate(uvMid))));
                            validRefs.Add(r);
                        }
                    }

                    if (validRefs.Count > 0)
                    {
                        int idx = DimensionReferenceScoring.SelectBestCandidateIndex(
                            candidates,
                            face,
                            hintPt2d,
                            basis,
                            customProjector: p => frame.UnprojectPoint(new XYZ(p.X, p.Y, p.Z), ctx));
                        if (idx >= 0 && idx < validRefs.Count)
                            return validRefs[idx];
                    }
                }
            }

            return ResolveGeometryCandidates(
                host, frame, ctx, face, anchorIndex, hintPt2d, basis, includeVerticalEdgesFallback: true);
        }

        private static Reference ResolveFamilyInstanceReference(
            Document doc,
            DrawingViewFrame frame,
            CoordContext ctx,
            FamilyInstance fi,
            string face,
            string anchorIndex,
            (double U, double V)? hintPt2d,
            XYZ dimLineDir)
        {
            // 1. Named reference plane ("plane")
            if (face == "plane" && !string.IsNullOrWhiteSpace(anchorIndex))
            {
                var named = fi.GetReferenceByName(anchorIndex);
                if (named != null)
                    return named;
            }

            // 2. Primary: FamilyInstance.GetReferences(FamilyInstanceReferenceType.*)
            var xf = fi.GetTotalTransform() ?? Transform.Identity;
            Vec3 bx = ToVec3(xf.BasisX).Normalize();
            Vec3 by = ToVec3(xf.BasisY).Normalize();
            Vec3 bz = ToVec3(xf.BasisZ).Normalize();
            Vec3 dimDirV = dimLineDir != null && dimLineDir.GetLength() > 1e-9
                ? ToVec3(dimLineDir.Normalize())
                : ToVec3(frame.GetPlaneRight(ctx));

            var priority = DimensionReferenceScoring.GetFamilyInstanceRefPriority(face, bx, by, bz, dimDirV);
            foreach (var kind in priority)
            {
                var rt = ToRevitFamilyRefType(kind);
                var refs = fi.GetReferences(rt);
                if (refs != null && refs.Count > 0 && refs[0] != null)
                    return refs[0];
            }

            // 3. Fallback: PlanarFace normal/extent matching on symbol geometry (accumulated transforms)
            var basis = BuildViewBasis(frame, ctx, bx, by, ToVec3(xf.Origin), elementFlipped: fi.FacingFlipped || fi.HandFlipped);
            return ResolveGeometryCandidates(
                fi, frame, ctx, face, anchorIndex, hintPt2d, basis, includeVerticalEdgesFallback: true);
        }

        private static FamilyInstanceReferenceType ToRevitFamilyRefType(SemanticFamilyRefKind kind)
        {
            switch (kind)
            {
                case SemanticFamilyRefKind.CenterLeftRight: return FamilyInstanceReferenceType.CenterLeftRight;
                case SemanticFamilyRefKind.CenterFrontBack: return FamilyInstanceReferenceType.CenterFrontBack;
                case SemanticFamilyRefKind.CenterElevation: return FamilyInstanceReferenceType.CenterElevation;
                case SemanticFamilyRefKind.Left: return FamilyInstanceReferenceType.Left;
                case SemanticFamilyRefKind.Right: return FamilyInstanceReferenceType.Right;
                case SemanticFamilyRefKind.Front: return FamilyInstanceReferenceType.Front;
                case SemanticFamilyRefKind.Back: return FamilyInstanceReferenceType.Back;
                case SemanticFamilyRefKind.Top: return FamilyInstanceReferenceType.Top;
                case SemanticFamilyRefKind.Bottom: return FamilyInstanceReferenceType.Bottom;
                default: return FamilyInstanceReferenceType.CenterLeftRight;
            }
        }

        private static Reference ResolveGenericGeometryReference(
            Document doc,
            DrawingViewFrame frame,
            CoordContext ctx,
            Element elem,
            string face,
            string anchorIndex,
            (double U, double V)? hintPt2d)
        {
            var bbox = elem.get_BoundingBox(frame.View) ?? elem.get_BoundingBox(null);
            Vec3 origin = bbox != null ? ToVec3(0.5 * (bbox.Min + bbox.Max)) : Vec3.Zero;
            var basis = BuildViewBasis(
                frame,
                ctx,
                ToVec3(frame.GetPlaneRight(ctx)),
                ToVec3(frame.GetPlaneUp(ctx)),
                origin,
                elementFlipped: false);
            return ResolveGeometryCandidates(
                elem, frame, ctx, face, anchorIndex, hintPt2d, basis, includeVerticalEdgesFallback: true);
        }

        private static Reference ResolveGeometryCandidates(
            Element elem,
            DrawingViewFrame frame,
            CoordContext ctx,
            string face,
            string anchorIndex,
            (double U, double V)? hintPt2d,
            ViewBasis3D basis,
            bool includeVerticalEdgesFallback)
        {
            var candidates = new List<RefCandidate>();
            var refs = new List<Reference>();

            // Query view-specific geometry first (never set DetailLevel when View is set!)
            var geom = elem.get_Geometry(new Options { ComputeReferences = true, IncludeNonVisibleObjects = true, View = frame.View });
            CollectGeometryCandidates(geom, Transform.Identity, candidates, refs, includeVerticalEdgesFallback);

            if (refs.Count == 0)
            {
                var fallbackGeom = elem.get_Geometry(new Options { ComputeReferences = true, IncludeNonVisibleObjects = true, DetailLevel = ViewDetailLevel.Fine });
                CollectGeometryCandidates(fallbackGeom, Transform.Identity, candidates, refs, includeVerticalEdgesFallback);
            }

            if (refs.Count == 0)
                return null;

            int idx = DimensionReferenceScoring.SelectBestCandidateIndex(
                candidates,
                face,
                hintPt2d,
                basis,
                customProjector: p => frame.UnprojectPoint(new XYZ(p.X, p.Y, p.Z), ctx),
                anchorIndex: anchorIndex);
            return idx >= 0 && idx < refs.Count ? refs[idx] : refs[0];
        }

        private static void CollectGeometryCandidates(
            GeometryElement geom,
            Transform accumXf,
            List<RefCandidate> candidates,
            List<Reference> refs,
            bool includeEdges)
        {
            if (geom == null)
                return;

            bool isIdentity = accumXf == null || accumXf.IsIdentity;

            foreach (GeometryObject obj in geom)
            {
                if (obj is Solid solid && solid.Faces.Size > 0)
                {
                    foreach (Face f in solid.Faces)
                    {
                        if (f is PlanarFace pf && pf.Reference != null)
                        {
                            var bb = pf.GetBoundingBox();
                            var uvMid = new UV(0.5 * (bb.Min.U + bb.Max.U), 0.5 * (bb.Min.V + bb.Max.V));
                            XYZ localOrigin = pf.Evaluate(uvMid);
                            XYZ worldOrigin = isIdentity ? localOrigin : accumXf.OfPoint(localOrigin);
                            XYZ worldNormal = isIdentity ? pf.FaceNormal : accumXf.OfVector(pf.FaceNormal).Normalize();
                            candidates.Add(new RefCandidate(ToVec3(worldNormal), ToVec3(worldOrigin), isFace: true, isEdge: false));
                            // Preserve symbol-space Reference directly (GetInstanceGeometry() copies yield invalid dim references)
                            refs.Add(pf.Reference);
                        }
                    }

                    if (includeEdges)
                    {
                        foreach (Edge edge in solid.Edges)
                        {
                            if (edge.Reference == null)
                                continue;
                            Curve ec = edge.AsCurve();
                            if (ec == null || !ec.IsBound)
                                continue;
                            XYZ p0 = ec.GetEndPoint(0);
                            XYZ p1 = ec.GetEndPoint(1);
                            XYZ d = p1 - p0;
                            if (d.GetLength() <= 1e-6)
                                continue;
                            XYZ localMid = ec.Evaluate(0.5, true);
                            XYZ worldMid = isIdentity ? localMid : accumXf.OfPoint(localMid);
                            candidates.Add(new RefCandidate(Vec3.Zero, ToVec3(worldMid), isFace: false, isEdge: true));
                            refs.Add(edge.Reference);
                        }
                    }
                }
                else if (obj is GeometryInstance gi)
                {
                    // Per Revit API docs, only GetSymbolGeometry() (no args) returns valid Reference objects for dimensions
                    Transform nextXf = isIdentity ? gi.Transform : accumXf.Multiply(gi.Transform);
                    CollectGeometryCandidates(gi.GetSymbolGeometry(), nextXf, candidates, refs, includeEdges);
                }
            }
        }

        // ------------------------------------------------------------------
        // Host face hit-test for SpotDimension placement (generalizes TrySampleToposolidTopFaceZ)
        // ------------------------------------------------------------------

        internal static Reference FindHostFaceReferenceAtPoint(
            Document doc,
            DrawingViewFrame frame,
            CoordContext ctx,
            Element hostElem,
            (double U, double V) point2d,
            out XYZ hitPointFt,
            bool edgesOnly = false)
        {
            hitPointFt = frame.ProjectPoint(point2d.U, point2d.V, ctx);
            if (doc == null || frame?.View == null)
                return null;

            XYZ rayCenter = hitPointFt;
            XYZ rayDir = frame.GetPlaneNormal().Normalize();
            var ray = Line.CreateBound(rayCenter - rayDir * 1000.0, rayCenter + rayDir * 1000.0);

            if (hostElem != null && hostElem.IsValidObject)
            {
                var found = SampleBestFaceOnElement(hostElem, frame.View, ray, rayCenter, rayDir, out XYZ elemHit, edgesOnly);
                if (found != null)
                {
                    hitPointFt = elemHit;
                    return found;
                }
                return null;
            }

            // When target_key is omitted, search visible host elements in view intersecting the ray
            Reference bestRef = null;
            XYZ bestHit = hitPointFt;
            double bestScore = double.NegativeInfinity;
            bool isVerticalView = Math.Abs(rayDir.Z) < 0.5;

            var candidateElems = new FilteredElementCollector(doc, frame.View.Id)
                .WhereElementIsNotElementType()
                .Where(e => e is Floor || e is RoofBase || e is Toposolid || e is Wall || e is Ceiling || e is DirectShape);

            foreach (Element e in candidateElems)
            {
                var bb = e.get_BoundingBox(frame.View) ?? e.get_BoundingBox(null);
                if (bb != null)
                {
                    // Quick XY/view-plane containment filter with 50 mm pad
                    double pad = 50.0 * ViewCoordProjector.FeetPerMm;
                    if (Math.Abs(rayDir.Z) > 0.9)
                    {
                        if (rayCenter.X < bb.Min.X - pad || rayCenter.X > bb.Max.X + pad ||
                            rayCenter.Y < bb.Min.Y - pad || rayCenter.Y > bb.Max.Y + pad)
                            continue;
                    }
                }

                var r = SampleBestFaceOnElement(e, frame.View, ray, rayCenter, rayDir, out XYZ hPt, edgesOnly);
                if (r != null)
                {
                    double score;
                    if (isVerticalView)
                    {
                        XYZ delta = hPt - rayCenter;
                        double depth = delta.DotProduct(rayDir);
                        XYZ inPlane = delta - rayDir * depth;
                        score = -inPlane.GetLength() * 1000.0 - (depth > 0.05 ? 5000.0 : 0.0) + depth;
                    }
                    else
                    {
                        score = (hPt - rayCenter).DotProduct(rayDir);
                    }

                    if (score > bestScore)
                    {
                        bestScore = score;
                        bestRef = r;
                        bestHit = hPt;
                    }
                }
            }

            if (bestRef != null)
                hitPointFt = bestHit;
            return bestRef;
        }

        private static Reference SampleBestFaceOnElement(
            Element elem,
            View view,
            Line ray,
            XYZ rayCenter,
            XYZ rayDir,
            out XYZ hitPointFt,
            bool edgesOnly = false)
        {
            hitPointFt = rayCenter;
            var candidates = new List<SpotHostCandidate>();
            var candidateRefs = new List<Reference>();
            bool collectEdges = edgesOnly || Math.Abs(rayDir.Z) < 0.5;

            XYZ rayStartWorld = ray.GetEndPoint(0);
            XYZ rayEndWorld = ray.GetEndPoint(1);

            void Walk(GeometryElement geom, Transform accumXf)
            {
                if (geom == null) return;
                bool isIdentity = accumXf == null || accumXf.IsIdentity;
                Transform invXf = isIdentity ? Transform.Identity : accumXf.Inverse;
                Line localRay = isIdentity
                    ? ray
                    : Line.CreateBound(invXf.OfPoint(rayStartWorld), invXf.OfPoint(rayEndWorld));
                XYZ localRayCenter = isIdentity ? rayCenter : invXf.OfPoint(rayCenter);

                foreach (GeometryObject obj in geom)
                {
                    if (obj is Solid solid && solid.Faces.Size > 0)
                    {
                        if (!edgesOnly)
                        {
                            foreach (Face face in solid.Faces)
                            {
                                if (face.Reference == null)
                                    continue;

                                Vec3 faceWorldNormal = Vec3.Zero;
                                if (face is PlanarFace pf)
                                {
                                    XYZ wn = isIdentity ? pf.FaceNormal : accumXf.OfVector(pf.FaceNormal);
                                    if (wn.GetLength() > 1e-9)
                                        faceWorldNormal = ToVec3(wn.Normalize());
                                }

                                if (face.Intersect(localRay, out IntersectionResultArray results) == SetComparisonResult.Overlap && results != null)
                                {
                                    for (int i = 0; i < results.Size; i++)
                                    {
                                        var resItem = results.get_Item(i);
                                        var ptLocal = resItem?.XYZPoint;
                                        if (ptLocal == null) continue;
                                        XYZ worldPt = isIdentity ? ptLocal : accumXf.OfPoint(ptLocal);

                                        Vec3 hitNormal = faceWorldNormal;
                                        if (hitNormal.Length < 0.5 && resItem.UVPoint != null)
                                        {
                                            try
                                            {
                                                XYZ ln = face.ComputeNormal(resItem.UVPoint);
                                                XYZ wn = isIdentity ? ln : accumXf.OfVector(ln);
                                                if (wn.GetLength() > 1e-9)
                                                    hitNormal = ToVec3(wn.Normalize());
                                            }
                                            catch { }
                                        }

                                        candidates.Add(new SpotHostCandidate(
                                            isFace: true,
                                            isEdge: false,
                                            worldPoint: ToVec3(worldPt),
                                            normal: hitNormal,
                                            isRayHit: true));
                                        candidateRefs.Add(face.Reference);
                                    }
                                }
                                else
                                {
                                    var proj = face.Project(localRayCenter);
                                    if (proj != null && proj.XYZPoint != null)
                                    {
                                        XYZ worldPt = isIdentity ? proj.XYZPoint : accumXf.OfPoint(proj.XYZPoint);
                                        Vec3 projNormal = faceWorldNormal;
                                        if (projNormal.Length < 0.5 && proj.UVPoint != null)
                                        {
                                            try
                                            {
                                                XYZ ln = face.ComputeNormal(proj.UVPoint);
                                                XYZ wn = isIdentity ? ln : accumXf.OfVector(ln);
                                                if (wn.GetLength() > 1e-9)
                                                    projNormal = ToVec3(wn.Normalize());
                                            }
                                            catch { }
                                        }

                                        candidates.Add(new SpotHostCandidate(
                                            isFace: true,
                                            isEdge: false,
                                            worldPoint: ToVec3(worldPt),
                                            normal: projNormal,
                                            isRayHit: false));
                                        candidateRefs.Add(face.Reference);
                                    }
                                }
                            }
                        }

                        if (collectEdges)
                        {
                            foreach (Edge edge in solid.Edges)
                            {
                                if (edge.Reference == null)
                                    continue;
                                Curve ec = edge.AsCurve();
                                if (ec == null || !ec.IsBound)
                                    continue;
                                var proj = ec.Project(localRayCenter);
                                if (proj == null || proj.XYZPoint == null)
                                    continue;

                                XYZ worldPt = isIdentity ? proj.XYZPoint : accumXf.OfPoint(proj.XYZPoint);
                                XYZ localDir = ec.GetEndPoint(1) - ec.GetEndPoint(0);
                                Vec3 worldDir = Vec3.Zero;
                                if (localDir.GetLength() > 1e-6)
                                {
                                    XYZ wd = isIdentity ? localDir : accumXf.OfVector(localDir);
                                    if (wd.GetLength() > 1e-6)
                                        worldDir = ToVec3(wd.Normalize());
                                }

                                candidates.Add(new SpotHostCandidate(
                                    isFace: false,
                                    isEdge: true,
                                    worldPoint: ToVec3(worldPt),
                                    normal: worldDir,
                                    isRayHit: false));
                                candidateRefs.Add(edge.Reference);
                            }
                        }
                    }
                    else if (obj is GeometryInstance gi)
                    {
                        // Per Revit API docs, only GetSymbolGeometry() (no args) returns valid Reference objects for spots
                        Transform nextXf = isIdentity ? gi.Transform : accumXf.Multiply(gi.Transform);
                        Walk(gi.GetSymbolGeometry(), nextXf);
                    }
                }
            }

            Walk(elem.get_Geometry(new Options { ComputeReferences = true, View = view }), Transform.Identity);
            if (candidates.Count == 0)
                Walk(elem.get_Geometry(new Options { ComputeReferences = true, DetailLevel = ViewDetailLevel.Fine }), Transform.Identity);

            int bestIdx = DimensionReferenceScoring.SelectBestSpotHostCandidateIndex(
                candidates,
                ToVec3(rayCenter),
                ToVec3(rayDir),
                edgesOnly: edgesOnly);

            if (bestIdx >= 0 && bestIdx < candidateRefs.Count)
            {
                var p = candidates[bestIdx].WorldPoint;
                hitPointFt = new XYZ(p.X, p.Y, p.Z);
                return candidateRefs[bestIdx];
            }

            return null;
        }

        // ------------------------------------------------------------------
        // Reverse inference for pull --drawings (Revit Reference -> IR Anchor + Hint)
        // ------------------------------------------------------------------

        internal static Dictionary<string, object> BuildPulledDimRef(
            Document doc,
            Element targetElem,
            string targetSyncKey,
            Reference r,
            DrawingViewFrame frame,
            CoordContext ctx,
            XYZ dimLineDir)
        {
            string face = "centre";
            string index = null;
            string point = null;
            Dictionary<string, object> hintDict = null;

            List<object> Pt2(XYZ p)
            {
                var (u, v) = frame.UnprojectPoint(p, ctx);
                return new List<object> { Math.Round(u, 4), Math.Round(v, 4) };
            }

            if (targetElem is Grid grid && grid.Curve != null)
            {
                face = "centre";
                hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["line"] = new List<object> { Pt2(grid.Curve.GetEndPoint(0)), Pt2(grid.Curve.GetEndPoint(1)) }
                };
            }
            else if (targetElem is Level level)
            {
                face = "centre";
                XYZ p0 = new XYZ(frame.ViewOriginFt.X, frame.ViewOriginFt.Y, level.ProjectElevation);
                XYZ p1 = p0 + frame.GetPlaneRight(ctx) * 10.0;
                hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["line"] = new List<object> { Pt2(p0), Pt2(p1) }
                };
            }
            else if (targetElem is DetailCurve dc && dc.GeometryCurve != null)
            {
                if (r.ElementReferenceType == ElementReferenceType.REFERENCE_TYPE_LINEAR)
                {
                    face = "centre";
                    hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["line"] = new List<object> { Pt2(dc.GeometryCurve.GetEndPoint(0)), Pt2(dc.GeometryCurve.GetEndPoint(1)) }
                    };
                }
                else
                {
                    XYZ pt = r.GlobalPoint ?? dc.GeometryCurve.GetEndPoint(0);
                    double d0 = pt.DistanceTo(dc.GeometryCurve.GetEndPoint(0));
                    double d1 = pt.DistanceTo(dc.GeometryCurve.GetEndPoint(1));
                    bool isEnd = d1 < d0;
                    face = isEnd ? "end" : "start";
                    point = isEnd ? "end" : "start";
                    hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["point"] = Pt2(isEnd ? dc.GeometryCurve.GetEndPoint(1) : dc.GeometryCurve.GetEndPoint(0))
                    };
                }
            }
            else
            {
                bool semanticAnchorResolved = false;
                if (targetElem is FamilyInstance fi)
                {
                    var rt = fi.GetReferenceType(r);
                    switch (rt)
                    {
                        case FamilyInstanceReferenceType.CenterLeftRight:
                        case FamilyInstanceReferenceType.CenterElevation:
                            face = "centre";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.CenterFrontBack:
                            face = "across";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.Left:
                            face = "left";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.Right:
                            face = "right";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.Front:
                            face = "start";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.Back:
                            face = "end";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.Top:
                            face = "top";
                            semanticAnchorResolved = true;
                            break;
                        case FamilyInstanceReferenceType.Bottom:
                            face = "bottom";
                            semanticAnchorResolved = true;
                            break;
                        default:
                            string refName = fi.GetReferenceName(r);
                            if (!string.IsNullOrWhiteSpace(refName))
                            {
                                face = "plane";
                                index = refName;
                                semanticAnchorResolved = true;
                            }
                            break;
                    }
                }

                GeometryObject go = null;
                try
                {
                    go = targetElem.GetGeometryObjectFromReference(r);
                }
                catch (Autodesk.Revit.Exceptions.ApplicationException)
                {
                    go = null;
                }

                if (go is PlanarFace pf)
                {
                    XYZ n = pf.FaceNormal.Normalize();
                    var bb = pf.GetBoundingBox();
                    var uvMid = new UV(0.5 * (bb.Min.U + bb.Max.U), 0.5 * (bb.Min.V + bb.Max.V));
                    XYZ origin = pf.Evaluate(uvMid);

                    if (!semanticAnchorResolved)
                    {
                        if (targetElem is Wall wall && wall.Location is LocationCurve wlc && wlc.Curve != null)
                        {
                            XYZ wDir = (wlc.Curve.GetEndPoint(1) - wlc.Curve.GetEndPoint(0)).Normalize();
                            XYZ wLeft = new XYZ(-wDir.Y, wDir.X, 0.0).Normalize();
                            if (Math.Abs(n.Z) > 0.85)
                                face = n.Z > 0 ? "top" : "bottom";
                            else if (n.DotProduct(wLeft) > 0.85)
                                face = "left";
                            else if (n.DotProduct(wLeft) < -0.85)
                                face = "right";
                            else if (n.DotProduct(wDir) > 0.85)
                                face = "end";
                            else if (n.DotProduct(wDir) < -0.85)
                                face = "start";
                        }
                        else if (Math.Abs(n.Z) > 0.85)
                        {
                            face = n.Z > 0 ? "top" : "bottom";
                        }
                        else
                        {
                            XYZ pRight = frame.GetPlaneRight(ctx);
                            if (n.DotProduct(pRight) > 0.85) face = "right";
                            else if (n.DotProduct(pRight) < -0.85) face = "left";
                        }
                    }

                    // Build a 2D line hint along the face trace in the view plane (perpendicular to face normal)
                    XYZ viewNorm = frame.GetPlaneNormal();
                    XYZ traceDir = viewNorm.CrossProduct(n);
                    if (traceDir.GetLength() > 1e-6)
                    {
                        traceDir = traceDir.Normalize();
                        hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["line"] = new List<object> { Pt2(origin - traceDir * 1.0), Pt2(origin + traceDir * 1.0) }
                        };
                    }
                    else
                    {
                        hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                        {
                            ["point"] = Pt2(origin)
                        };
                    }
                }
                else if (go is Edge edge && edge.AsCurve() != null)
                {
                    if (!semanticAnchorResolved)
                        face = "edge";
                    Curve ec = edge.AsCurve();
                    XYZ mid = ec.IsBound ? ec.Evaluate(0.5, true) : (r.GlobalPoint ?? XYZ.Zero);
                    hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                    {
                        ["point"] = Pt2(mid)
                    };
                }
            }

            if (hintDict == null)
            {
                XYZ fallbackPt = r.GlobalPoint;
                if (fallbackPt == null)
                {
                    if (targetElem.Location is LocationPoint lp)
                        fallbackPt = lp.Point;
                    else if (targetElem.Location is LocationCurve lc && lc.Curve != null)
                        fallbackPt = lc.Curve.Evaluate(0.5, true);
                    else
                    {
                        var bb = targetElem.get_BoundingBox(frame.View) ?? targetElem.get_BoundingBox(null);
                        fallbackPt = bb != null ? 0.5 * (bb.Min + bb.Max) : XYZ.Zero;
                    }
                }

                hintDict = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["point"] = Pt2(fallbackPt)
                };
            }

            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["target_key"] = targetSyncKey,
                ["link_key"] = null,
                ["anchor"] = new Dictionary<string, object>(StringComparer.Ordinal)
                {
                    ["face"] = face,
                    ["index"] = index,
                    ["point"] = point
                },
                ["hint"] = hintDict
            };
        }
    }
}
