using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Linq;
using Autodesk.Revit.DB;
using Autodesk.Revit.UI;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Pure-managed PNG border padder and codec helper with ZERO RevitAPI/GDI+/WPF dependencies.
    /// Pads standalone non-sheet 2D view PNGs with a solid white border so Revit's FitToPage export
    /// never clips outermost drafting lines or grid bubbles against pixel row/col 0.
    /// </summary>
    internal static class PngBorderPadder
    {
        public const int DefaultNonSheetMarginPx = 24;

        private static readonly byte[] PngSignature = { 0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A };
        private static readonly uint[] Crc32Table = BuildCrc32Table();

        private static uint[] BuildCrc32Table()
        {
            var table = new uint[256];
            for (uint n = 0; n < 256; n++)
            {
                uint c = n;
                for (int k = 0; k < 8; k++)
                {
                    c = (c & 1) != 0 ? (0xEDB88320U ^ (c >> 1)) : (c >> 1);
                }
                table[n] = c;
            }
            return table;
        }

        private static uint ComputeCrc32(byte[] typeBytes, byte[] data)
        {
            uint c = 0xFFFFFFFFU;
            for (int i = 0; i < typeBytes.Length; i++)
                c = Crc32Table[(c ^ typeBytes[i]) & 0xFF] ^ (c >> 8);
            if (data != null)
            {
                for (int i = 0; i < data.Length; i++)
                    c = Crc32Table[(c ^ data[i]) & 0xFF] ^ (c >> 8);
            }
            return c ^ 0xFFFFFFFFU;
        }

        private static uint ComputeAdler32(byte[] data)
        {
            const uint mod = 65521;
            uint s1 = 1;
            uint s2 = 0;
            for (int i = 0; i < data.Length; i++)
            {
                s1 = (s1 + data[i]) % mod;
                s2 = (s2 + s1) % mod;
            }
            return (s2 << 16) | s1;
        }

        private static int ReadInt32BE(byte[] buf, int offset)
        {
            return (buf[offset] << 24) | (buf[offset + 1] << 16) | (buf[offset + 2] << 8) | buf[offset + 3];
        }

        private static void WriteUInt32BE(Stream s, uint val)
        {
            s.WriteByte((byte)((val >> 24) & 0xFF));
            s.WriteByte((byte)((val >> 16) & 0xFF));
            s.WriteByte((byte)((val >> 8) & 0xFF));
            s.WriteByte((byte)(val & 0xFF));
        }

        private static void WriteChunk(Stream s, string type, byte[] data)
        {
            byte[] typeBytes = { (byte)type[0], (byte)type[1], (byte)type[2], (byte)type[3] };
            WriteUInt32BE(s, (uint)(data?.Length ?? 0));
            s.Write(typeBytes, 0, 4);
            if (data != null && data.Length > 0)
                s.Write(data, 0, data.Length);
            WriteUInt32BE(s, ComputeCrc32(typeBytes, data));
        }

        private static int PaethPredictor(int a, int b, int c)
        {
            int p = a + b - c;
            int pa = Math.Abs(p - a);
            int pb = Math.Abs(p - b);
            int pc = Math.Abs(p - c);
            if (pa <= pb && pa <= pc) return a;
            if (pb <= pc) return b;
            return c;
        }

        /// <summary>
        /// Pure-managed policy helper deciding whether a captured Revit view should receive a white PNG border.
        /// Sheets (<c>DrawingSheet</c>) are NEVER padded so sheet pixel-to-paper-mm coordinates remain exact.
        /// 3D perspective/isometric views are also left unpadded.
        /// </summary>
        public static bool ShouldPadCapturedViewType(string viewTypeName)
        {
            if (string.IsNullOrWhiteSpace(viewTypeName))
                return false;
            string norm = viewTypeName.Trim();
            if (string.Equals(norm, "DrawingSheet", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(norm, "ThreeD", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(norm, "Rendering", StringComparison.OrdinalIgnoreCase) ||
                string.Equals(norm, "Walkthrough", StringComparison.OrdinalIgnoreCase))
            {
                return false;
            }
            return true;
        }

        /// <summary>
        /// Decodes an 8-bit non-interlaced PNG into tightly packed RGBA bytes (<c>width * height * 4</c>).
        /// </summary>
        public static bool TryDecodePngToRgba(byte[] pngBytes, out int width, out int height, out byte[] rgba, out bool hadAlpha)
        {
            width = 0;
            height = 0;
            rgba = null;
            hadAlpha = false;

            if (pngBytes == null || pngBytes.Length < 33)
                return false;
            for (int i = 0; i < 8; i++)
            {
                if (pngBytes[i] != PngSignature[i])
                    return false;
            }

            int colorType = -1;
            int bitDepth = 0;
            int interlace = 0;
            byte[] palette = null;
            byte[] trns = null;

            using (var idatStream = new MemoryStream())
            {
                int pos = 8;
                while (pos + 12 <= pngBytes.Length)
                {
                    int len = ReadInt32BE(pngBytes, pos);
                    if (len < 0 || pos + 12L + len > pngBytes.Length)
                        return false;

                    string chunkType = new string(new[]
                    {
                        (char)pngBytes[pos + 4],
                        (char)pngBytes[pos + 5],
                        (char)pngBytes[pos + 6],
                        (char)pngBytes[pos + 7]
                    });
                    int dataOff = pos + 8;

                    if (chunkType == "IHDR")
                    {
                        if (len < 13) return false;
                        width = ReadInt32BE(pngBytes, dataOff);
                        height = ReadInt32BE(pngBytes, dataOff + 4);
                        bitDepth = pngBytes[dataOff + 8];
                        colorType = pngBytes[dataOff + 9];
                        byte comp = pngBytes[dataOff + 10];
                        byte filt = pngBytes[dataOff + 11];
                        interlace = pngBytes[dataOff + 12];
                        if (width <= 0 || height <= 0 || bitDepth != 8 || comp != 0 || filt != 0 || interlace != 0)
                            return false;
                    }
                    else if (chunkType == "PLTE")
                    {
                        palette = new byte[len];
                        Buffer.BlockCopy(pngBytes, dataOff, palette, 0, len);
                    }
                    else if (chunkType == "tRNS")
                    {
                        trns = new byte[len];
                        Buffer.BlockCopy(pngBytes, dataOff, trns, 0, len);
                    }
                    else if (chunkType == "IDAT")
                    {
                        idatStream.Write(pngBytes, dataOff, len);
                    }
                    else if (chunkType == "IEND")
                    {
                        break;
                    }

                    pos += 12 + len;
                }

                if (width <= 0 || height <= 0 || colorType < 0)
                    return false;

                int srcBpp;
                switch (colorType)
                {
                    case 0: srcBpp = 1; hadAlpha = false; break;
                    case 2: srcBpp = 3; hadAlpha = false; break;
                    case 3:
                        if (palette == null || palette.Length < 3) return false;
                        srcBpp = 1;
                        hadAlpha = trns != null && trns.Length > 0;
                        break;
                    case 4: srcBpp = 2; hadAlpha = true; break;
                    case 6: srcBpp = 4; hadAlpha = true; break;
                    default: return false;
                }

                byte[] zlibData = idatStream.ToArray();
                if (zlibData.Length < 6)
                    return false;
                // Check zlib header (CMF, FLG)
                int cmf = zlibData[0];
                int flg = zlibData[1];
                if ((cmf & 0x0F) != 8 || (flg & 0x20) != 0 || ((cmf * 256 + flg) % 31) != 0)
                    return false;

                int stride = width * srcBpp;
                int expectedRawLen = height * (1 + stride);
                byte[] raw = new byte[expectedRawLen];

                using (var rawMs = new MemoryStream(zlibData, 2, zlibData.Length - 2))
                using (var deflate = new DeflateStream(rawMs, CompressionMode.Decompress))
                {
                    int readTotal = 0;
                    while (readTotal < expectedRawLen)
                    {
                        int n = deflate.Read(raw, readTotal, expectedRawLen - readTotal);
                        if (n <= 0) break;
                        readTotal += n;
                    }
                    if (readTotal < expectedRawLen)
                        return false;
                }

                byte[] prevRow = new byte[stride];
                byte[] currRow = new byte[stride];
                rgba = new byte[width * height * 4];

                for (int y = 0; y < height; y++)
                {
                    int rowStart = y * (1 + stride);
                    byte filter = raw[rowStart];
                    int srcOff = rowStart + 1;

                    for (int i = 0; i < stride; i++)
                    {
                        int x = raw[srcOff + i];
                        int a = i >= srcBpp ? currRow[i - srcBpp] : 0;
                        int b = prevRow[i];
                        int c = i >= srcBpp ? prevRow[i - srcBpp] : 0;
                        int recon;
                        switch (filter)
                        {
                            case 0: recon = x; break;
                            case 1: recon = (x + a) & 0xFF; break;
                            case 2: recon = (x + b) & 0xFF; break;
                            case 3: recon = (x + ((a + b) >> 1)) & 0xFF; break;
                            case 4: recon = (x + PaethPredictor(a, b, c)) & 0xFF; break;
                            default: return false;
                        }
                        currRow[i] = (byte)recon;
                    }

                    int dstRow = y * width * 4;
                    for (int px = 0; px < width; px++)
                    {
                        int di = dstRow + px * 4;
                        switch (colorType)
                        {
                            case 0:
                                byte g = currRow[px];
                                rgba[di] = g; rgba[di + 1] = g; rgba[di + 2] = g; rgba[di + 3] = 255;
                                break;
                            case 2:
                                int s2 = px * 3;
                                rgba[di] = currRow[s2]; rgba[di + 1] = currRow[s2 + 1]; rgba[di + 2] = currRow[s2 + 2]; rgba[di + 3] = 255;
                                break;
                            case 3:
                                int idx = currRow[px];
                                int pOff = idx * 3;
                                if (pOff + 2 >= palette.Length) return false;
                                rgba[di] = palette[pOff];
                                rgba[di + 1] = palette[pOff + 1];
                                rgba[di + 2] = palette[pOff + 2];
                                rgba[di + 3] = (trns != null && idx < trns.Length) ? trns[idx] : (byte)255;
                                break;
                            case 4:
                                int s4 = px * 2;
                                byte g4 = currRow[s4];
                                rgba[di] = g4; rgba[di + 1] = g4; rgba[di + 2] = g4; rgba[di + 3] = currRow[s4 + 1];
                                break;
                            case 6:
                                int s6 = px * 4;
                                rgba[di] = currRow[s6]; rgba[di + 1] = currRow[s6 + 1]; rgba[di + 2] = currRow[s6 + 2]; rgba[di + 3] = currRow[s6 + 3];
                                break;
                        }
                    }

                    var tmp = prevRow;
                    prevRow = currRow;
                    currRow = tmp;
                }

                return true;
            }
        }

        /// <summary>
        /// Encodes tightly packed RGB (<paramref name="includeAlpha"/> = false, 3 bpp) or RGBA (4 bpp)
        /// pixel data as a valid uncompressed-filter PNG byte array.
        /// </summary>
        public static byte[] EncodePng(int width, int height, byte[] pixels, bool includeAlpha)
        {
            int bpp = includeAlpha ? 4 : 3;
            int stride = width * bpp;
            byte[] scanlines = new byte[height * (1 + stride)];
            for (int y = 0; y < height; y++)
            {
                int dstOff = y * (1 + stride);
                scanlines[dstOff] = 0; // Filter: None
                Buffer.BlockCopy(pixels, y * stride, scanlines, dstOff + 1, stride);
            }

            byte[] zlibPayload;
            using (var zMs = new MemoryStream())
            {
                zMs.WriteByte(0x78);
                zMs.WriteByte(0x9C);
                using (var deflate = new DeflateStream(zMs, CompressionLevel.Fastest, leaveOpen: true))
                {
                    deflate.Write(scanlines, 0, scanlines.Length);
                }
                WriteUInt32BE(zMs, ComputeAdler32(scanlines));
                zlibPayload = zMs.ToArray();
            }

            byte[] ihdr = new byte[13];
            ihdr[0] = (byte)((width >> 24) & 0xFF);
            ihdr[1] = (byte)((width >> 16) & 0xFF);
            ihdr[2] = (byte)((width >> 8) & 0xFF);
            ihdr[3] = (byte)(width & 0xFF);
            ihdr[4] = (byte)((height >> 24) & 0xFF);
            ihdr[5] = (byte)((height >> 16) & 0xFF);
            ihdr[6] = (byte)((height >> 8) & 0xFF);
            ihdr[7] = (byte)(height & 0xFF);
            ihdr[8] = 8;
            ihdr[9] = includeAlpha ? (byte)6 : (byte)2;
            ihdr[10] = 0;
            ihdr[11] = 0;
            ihdr[12] = 0;

            using (var outMs = new MemoryStream())
            {
                outMs.Write(PngSignature, 0, PngSignature.Length);
                WriteChunk(outMs, "IHDR", ihdr);
                WriteChunk(outMs, "IDAT", zlibPayload);
                WriteChunk(outMs, "IEND", Array.Empty<byte>());
                return outMs.ToArray();
            }
        }

        /// <summary>
        /// Pads <paramref name="pngBytes"/> with <paramref name="marginPx"/> solid opaque white pixels
        /// on all 4 sides. Returns original bytes unchanged if <paramref name="marginPx"/> &lt;= 0 or if
        /// decoding fails.
        /// </summary>
        public static byte[] PadPngWhiteBorder(byte[] pngBytes, int marginPx, out bool padded)
        {
            padded = false;
            if (pngBytes == null || pngBytes.Length == 0 || marginPx <= 0)
                return pngBytes;

            if (!TryDecodePngToRgba(pngBytes, out int srcW, out int srcH, out byte[] srcRgba, out bool hadAlpha))
                return pngBytes;

            int dstW = srcW + 2 * marginPx;
            int dstH = srcH + 2 * marginPx;
            int bpp = hadAlpha ? 4 : 3;
            byte[] dst = new byte[dstW * dstH * bpp];
            for (int i = 0; i < dst.Length; i++)
                dst[i] = 255;

            for (int y = 0; y < srcH; y++)
            {
                int srcRow = y * srcW * 4;
                int dstRow = ((y + marginPx) * dstW + marginPx) * bpp;
                if (hadAlpha)
                {
                    Buffer.BlockCopy(srcRgba, srcRow, dst, dstRow, srcW * 4);
                }
                else
                {
                    for (int x = 0; x < srcW; x++)
                    {
                        int si = srcRow + x * 4;
                        int di = dstRow + x * 3;
                        dst[di] = srcRgba[si];
                        dst[di + 1] = srcRgba[si + 1];
                        dst[di + 2] = srcRgba[si + 2];
                    }
                }
            }

            padded = true;
            return EncodePng(dstW, dstH, dst, hadAlpha);
        }

        /// <summary>
        /// Copies <paramref name="srcPath"/> to <paramref name="dstPath"/>, adding a solid white
        /// <paramref name="marginPx"/> border when <paramref name="shouldPad"/> is <c>true</c>.
        /// </summary>
        public static int CopyOrPadPngFile(string srcPath, string dstPath, bool shouldPad, int marginPx = DefaultNonSheetMarginPx)
        {
            if (!shouldPad || marginPx <= 0)
            {
                File.Copy(srcPath, dstPath, overwrite: true);
                return 0;
            }

            byte[] raw = File.ReadAllBytes(srcPath);
            byte[] paddedBytes = PadPngWhiteBorder(raw, marginPx, out bool padded);
            File.WriteAllBytes(dstPath, paddedBytes);
            return padded ? marginPx : 0;
        }
    }

    /// <summary>
    /// Captures crisp PNG screenshots of Revit views (auto-configured isometric 3D view with optional
    /// tight SectionBox around tracked/specified sync_keys, or the active/named view without modifying the document).
    /// </summary>
    internal static class ViewCapturer
    {
        private const string DefaultInspectViewName = "Bimmux_Inspect_3D";
        internal const double DefaultExtentMarginFraction = 0.12;
        internal const int PaddedExtentSafetyMarginPx = 8;

        /// <summary>
        /// Pure-managed policy helper deciding whether a captured Revit view should expand its
        /// export extent before ExportImage runs (non-sheet 2D views such as DraftingView,
        /// FloorPlan, CeilingPlan, Section, Elevation, Detail).
        /// </summary>
        internal static bool ShouldExpandCaptureExtent(string viewTypeName)
        {
            return PngBorderPadder.ShouldPadCapturedViewType(viewTypeName);
        }

        /// <summary>
        /// Pure-managed predicate deciding whether the active-UIView zoom + VisibleRegionOfCurrentView
        /// export path may run. Never switches <c>UIDocument.ActiveView</c> during background captures
        /// so interactive Revit windows never flash or change tabs.
        /// </summary>
        internal static bool CanUseUiViewExtentPadding(bool isNonSheet2D, bool isAlreadyActiveView)
        {
            return isNonSheet2D && isAlreadyActiveView;
        }

        /// <summary>
        /// Pure-managed predicate deciding whether non-active 2D views may use temporary rolled-back
        /// white extent anchors inside a <see cref="TransactionGroup"/> so <c>SetOfViews</c> +
        /// <c>FitToPage</c> exports genuine pre-pad white canvas margin without switching
        /// <c>UIDocument.ActiveView</c>, bypassing <c>bimmux guard lock</c>, checking out elements
        /// on workshared models, modifying read-only documents, or polluting the undo stack.
        /// </summary>
        internal static bool CanUseTemporaryExtentPadding(
            bool isNonSheet2D,
            bool isReadOnly,
            bool isModifiable,
            bool isGuardProtected,
            bool isWorkshared,
            double extentMarginFraction)
        {
            return isNonSheet2D &&
                   !isReadOnly &&
                   !isModifiable &&
                   !isGuardProtected &&
                   !isWorkshared &&
                   !double.IsNaN(extentMarginFraction) &&
                   !double.IsInfinity(extentMarginFraction) &&
                   extentMarginFraction > 0.0;
        }

        /// <summary>
        /// Pure-managed orthogonal projection of a 3D point onto a plane defined by
        /// (<paramref name="planeOrigin"/>, <paramref name="planeNormalUnit"/>) so temporary
        /// <c>DetailCurve</c> anchors always lie strictly in the target view's sketch plane.
        /// </summary>
        internal static (double X, double Y, double Z) ProjectPointOntoPlane(
            (double X, double Y, double Z) point,
            (double X, double Y, double Z) planeOrigin,
            (double X, double Y, double Z) planeNormalUnit)
        {
            double dist =
                (point.X - planeOrigin.X) * planeNormalUnit.X +
                (point.Y - planeOrigin.Y) * planeNormalUnit.Y +
                (point.Z - planeOrigin.Z) * planeNormalUnit.Z;
            return (
                point.X - dist * planeNormalUnit.X,
                point.Y - dist * planeNormalUnit.Y,
                point.Z - dist * planeNormalUnit.Z);
        }

        /// <summary>
        /// Pure-managed guard deciding whether an annotation/datum bounding box in a cropped 2D view
        /// should be unioned with the view's model crop box when computing capture extent padding.
        /// Includes protruding grid bubbles, level heads, callout tags, and notes without letting
        /// stray distant datums blow up the captured framing.
        /// </summary>
        internal static bool ShouldUnionAnnotationExtentWithCrop(
            double cropMinU,
            double cropMinV,
            double cropMaxU,
            double cropMaxV,
            double annMinU,
            double annMinV,
            double annMaxU,
            double annMaxV,
            double maxExpansionFactor = 2.0,
            double minAllowanceFt = 20.0)
        {
            if (!IsReasonableCoordinate(cropMinU) || !IsReasonableCoordinate(cropMinV) ||
                !IsReasonableCoordinate(cropMaxU) || !IsReasonableCoordinate(cropMaxV) ||
                !IsReasonableCoordinate(annMinU) || !IsReasonableCoordinate(annMinV) ||
                !IsReasonableCoordinate(annMaxU) || !IsReasonableCoordinate(annMaxV))
            {
                return false;
            }

            double cLoU = Math.Min(cropMinU, cropMaxU);
            double cHiU = Math.Max(cropMinU, cropMaxU);
            double cLoV = Math.Min(cropMinV, cropMaxV);
            double cHiV = Math.Max(cropMinV, cropMaxV);
            double aLoU = Math.Min(annMinU, annMaxU);
            double aHiU = Math.Max(annMinU, annMaxU);
            double aLoV = Math.Min(annMinV, annMaxV);
            double aHiV = Math.Max(annMinV, annMaxV);

            double factor = (double.IsNaN(maxExpansionFactor) || double.IsInfinity(maxExpansionFactor) || maxExpansionFactor < 0.0)
                ? 0.0
                : maxExpansionFactor;
            double allowance = (double.IsNaN(minAllowanceFt) || double.IsInfinity(minAllowanceFt) || minAllowanceFt < 0.0)
                ? 0.0
                : minAllowanceFt;

            double allowU = Math.Max(allowance, (cHiU - cLoU) * factor);
            double allowV = Math.Max(allowance, (cHiV - cLoV) * factor);

            return aLoU >= cLoU - allowU &&
                   aHiU <= cHiU + allowU &&
                   aLoV >= cLoV - allowV &&
                   aHiV <= cHiV + allowV;
        }

        /// <summary>
        /// Pure-managed helper computing the short detail-line length (in feet) used for invisible
        /// white corner anchors on uncropped 2D / drafting views.
        /// </summary>
        internal static double ComputeAnchorSegmentLengthFeet(double spanU, double shortCurveToleranceFt)
        {
            double tol = (double.IsNaN(shortCurveToleranceFt) || double.IsInfinity(shortCurveToleranceFt) || shortCurveToleranceFt <= 0.0)
                ? 0.0025
                : shortCurveToleranceFt;
            double minLen = Math.Max(1e-3, tol * 4.0);
            double safeSpan = (double.IsNaN(spanU) || double.IsInfinity(spanU) || spanU <= 0.0) ? 0.0 : spanU;
            double candidate = Math.Max(minLen, Math.Min(safeSpan * 0.005, 0.05));
            if (safeSpan > minLen * 4.0)
                candidate = Math.Min(candidate, safeSpan * 0.25);
            return candidate;
        }

        /// <summary>
        /// Encodes an RGB triplet into Revit's <c>LINE_COLOR</c> integer parameter layout
        /// (<c>R | (G &lt;&lt; 8) | (B &lt;&lt; 16)</c>).
        /// </summary>
        internal static int EncodeRevitColorInt(byte r, byte g, byte b)
        {
            return r | (g << 8) | (b << 16);
        }

        /// <summary>
        /// Pure-managed 2D extent expander: expands [minX..maxX, minY..maxY] symmetrically by
        /// <paramref name="marginFraction"/> of each span (default 12%) so Revit's rasterizer
        /// renders genuine white canvas margin around outermost strokes before ExportImage runs.
        /// Handles reversed bounds and degenerate 1D/0D extents cleanly.
        /// </summary>
        internal static (double MinX, double MinY, double MaxX, double MaxY) ExpandViewExtentWithMargin(
            double minX,
            double minY,
            double maxX,
            double maxY,
            double marginFraction = DefaultExtentMarginFraction)
        {
            double loX = Math.Min(minX, maxX);
            double hiX = Math.Max(minX, maxX);
            double loY = Math.Min(minY, maxY);
            double hiY = Math.Max(minY, maxY);

            double frac = (double.IsNaN(marginFraction) || double.IsInfinity(marginFraction) || marginFraction < 0.0)
                ? 0.0
                : marginFraction;

            double spanX = hiX - loX;
            double spanY = hiY - loY;

            const double eps = 1e-6;
            double padX;
            double padY;
            if (spanX > eps && spanY > eps)
            {
                padX = spanX * frac;
                padY = spanY * frac;
            }
            else if (spanX > eps)
            {
                padX = spanX * frac;
                padY = frac > 0.0 ? Math.Max(spanX * frac, 1e-3) : 0.0;
            }
            else if (spanY > eps)
            {
                padY = spanY * frac;
                padX = frac > 0.0 ? Math.Max(spanY * frac, 1e-3) : 0.0;
            }
            else
            {
                double minHalf = frac > 0.0 ? Math.Max(frac, 1e-3) : 0.0;
                padX = minHalf;
                padY = minHalf;
            }

            return (loX - padX, loY - padY, hiX + padX, hiY + padY);
        }

        public static Dictionary<string, object> Capture(
            UIApplication uiapp,
            Dictionary<string, object> paramObj,
            List<Dictionary<string, object>> warnings)
        {
            var uiDoc = uiapp.ActiveUIDocument;
            var doc = uiDoc?.Document;
            if (doc == null)
                throw new InvalidOperationException("No active Revit document is open.");

            string outPath = JsonCodec.GetString(paramObj, "out_path", string.Empty);
            if (string.IsNullOrWhiteSpace(outPath))
                throw new ArgumentException("'out_path' is required for capture_views.");

            string viewMode = (JsonCodec.GetString(paramObj, "view_mode", "iso3d") ?? "iso3d").Trim().ToLowerInvariant();
            string requestedViewName = JsonCodec.GetString(paramObj, "view_name", string.Empty);
            string displayStyleStr = (JsonCodec.GetString(paramObj, "display_style", "shaded") ?? "shaded").Trim().ToLowerInvariant();
            string detailLevelStr = (JsonCodec.GetString(paramObj, "detail_level", "fine") ?? "fine").Trim().ToLowerInvariant();
            int widthPx = Math.Max(320, Math.Min(4096, JsonCodec.GetInt(paramObj, "width_px", 1600)));
            bool trackedOnlyBox = JsonCodec.GetBool(paramObj, "tracked_only_box", true);
            bool useSectionBox = JsonCodec.GetBool(paramObj, "section_box", true);
            double paddingMm = GetDouble(paramObj, "padding_mm", 1500.0);
            var syncKeys = GetStringList(paramObj, "sync_keys");

            View targetView;
            bool sectionBoxApplied = false;
            int framedCount = 0;

            if (viewMode == "active")
            {
                targetView = uiDoc.ActiveView;
                if (targetView == null)
                    throw new InvalidOperationException("Active Revit document has no active view.");
            }
            else if (viewMode == "named")
            {
                if (string.IsNullOrWhiteSpace(requestedViewName))
                    throw new ArgumentException("'view_name' is required when view_mode='named'.");
                targetView = FindViewByName(doc, requestedViewName);
                if (targetView == null)
                    throw new InvalidOperationException($"View '{requestedViewName}' was not found in '{doc.Title}'.");
            }
            else
            {
                // Auto-create or reuse a dedicated non-perspective 3D inspection view
                string inspectName = string.IsNullOrWhiteSpace(requestedViewName)
                    ? DefaultInspectViewName
                    : requestedViewName.Trim();

                var style = ParseDisplayStyle(displayStyleStr);
                var detail = ParseDetailLevel(detailLevelStr);

                var targetElements = ResolveFramingElements(doc, syncKeys, trackedOnlyBox);
                BoundingBoxXYZ rawBox = ComputeCombinedBoundingBox(targetElements, out framedCount);

                using (var tx = new Transaction(doc, "bimmux: configure inspect 3D view"))
                {
                    tx.Start();

                    View3D view3d = FindInspect3DView(doc, inspectName);
                    if (view3d == null)
                    {
                        var vft = new FilteredElementCollector(doc)
                            .OfClass(typeof(ViewFamilyType))
                            .Cast<ViewFamilyType>()
                            .FirstOrDefault(x => x.ViewFamily == ViewFamily.ThreeDimensional);

                        if (vft == null)
                            throw new InvalidOperationException("No 3D ViewFamilyType found in document.");

                        view3d = View3D.CreateIsometric(doc, vft.Id);
                        TrySetViewName(view3d, inspectName);
                    }

                    // Detach view template if any, so display style and section box apply reliably
                    if (view3d.ViewTemplateId != ElementId.InvalidElementId)
                    {
                        try { view3d.ViewTemplateId = ElementId.InvalidElementId; } catch { }
                    }

                    try { view3d.DisplayStyle = style; } catch { }
                    try { view3d.DetailLevel = detail; } catch { }

                    // Hide the blue Section Box wireframe cage itself for clean screenshots
                    try
                    {
                        var secBoxCatId = new ElementId(BuiltInCategory.OST_SectionBox);
                        if (view3d.CanCategoryBeHidden(secBoxCatId))
                            view3d.SetCategoryHidden(secBoxCatId, true);
                    }
                    catch { }

                    XYZ center = XYZ.Zero;
                    double diagFt = 40.0;

                    if (rawBox != null)
                    {
                        center = new XYZ(
                            0.5 * (rawBox.Min.X + rawBox.Max.X),
                            0.5 * (rawBox.Min.Y + rawBox.Max.Y),
                            0.5 * (rawBox.Min.Z + rawBox.Max.Z));
                        diagFt = Math.Max(15.0, rawBox.Max.DistanceTo(rawBox.Min));

                        if (useSectionBox)
                        {
                            double padFt = UnitUtils.ConvertToInternalUnits(Math.Max(100.0, paddingMm), UnitTypeId.Millimeters);
                            double bottomPadFt = Math.Min(padFt, 3.0);
                            var secBox = new BoundingBoxXYZ
                            {
                                Min = new XYZ(rawBox.Min.X - padFt, rawBox.Min.Y - padFt, rawBox.Min.Z - bottomPadFt),
                                Max = new XYZ(rawBox.Max.X + padFt, rawBox.Max.Y + padFt, rawBox.Max.Z + padFt)
                            };
                            view3d.SetSectionBox(secBox);
                            view3d.IsSectionBoxActive = true;
                            sectionBoxApplied = true;
                        }
                        else
                        {
                            view3d.IsSectionBoxActive = false;
                        }
                    }
                    else
                    {
                        view3d.IsSectionBoxActive = false;
                    }

                    var orient = BuildOrientation(viewMode, center, diagFt);
                    view3d.SetOrientation(orient);

                    doc.Regenerate();
                    tx.Commit();
                    targetView = view3d;
                }
            }

            // Export PNG into an isolated temp folder because Revit appends " - 3D View - <name>.png"
            string fullOutPath = Path.GetFullPath(outPath);
            string outDir = Path.GetDirectoryName(fullOutPath);
            if (!string.IsNullOrEmpty(outDir))
                Directory.CreateDirectory(outDir);

            string tempDir = Path.Combine(Path.GetTempPath(), "bimmux_cap_" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(tempDir);

            bool shouldPad = PngBorderPadder.ShouldPadCapturedViewType(targetView.ViewType.ToString());
            bool shouldExpandExtent = ShouldExpandCaptureExtent(targetView.ViewType.ToString());
            bool isAlreadyActiveView = uiDoc?.ActiveView != null && uiDoc.ActiveView.Id == targetView.Id;
            bool hasExplicitMarginPx = paramObj != null && paramObj.ContainsKey("margin_px") && paramObj["margin_px"] != null;
            int requestedMarginPx = Math.Max(0, Math.Min(128, JsonCodec.GetInt(paramObj, "margin_px", PngBorderPadder.DefaultNonSheetMarginPx)));
            double extentMarginFraction = Math.Max(0.0, Math.Min(0.5, GetDouble(paramObj, "extent_margin_fraction", DefaultExtentMarginFraction)));
            int appliedMarginPx = 0;
            bool usedPaddedUiView = false;
            bool usedTempAnchorPadding = false;

            try
            {
                string tempPrefix = Path.Combine(tempDir, "capture");
                string produced = null;

                if (CanUseUiViewExtentPadding(shouldExpandExtent, isAlreadyActiveView) && extentMarginFraction > 0.0)
                {
                    usedPaddedUiView = TryExportViaPaddedUiView(
                        uiDoc,
                        doc,
                        targetView,
                        tempDir,
                        tempPrefix,
                        widthPx,
                        extentMarginFraction,
                        out produced);
                }

                if (!usedPaddedUiView && shouldExpandExtent && extentMarginFraction > 0.0)
                {
                    // Fail closed: never open transactions on guarded (bimmux guard lock),
                    // workshared (central element checkout persists past TransactionGroup.RollBack),
                    // read-only, or already-modifiable documents.
                    bool isGuardProtected = true;
                    try
                    {
                        isGuardProtected = GuardPolicy.IsProtected(
                            doc,
                            Process.GetCurrentProcess().Id,
                            uiapp.Application?.VersionNumber,
                            out _);
                    }
                    catch
                    {
                        isGuardProtected = true;
                    }

                    bool isWorkshared = true;
                    try { isWorkshared = doc.IsWorkshared; }
                    catch { isWorkshared = true; }

                    if (CanUseTemporaryExtentPadding(
                        shouldExpandExtent,
                        doc.IsReadOnly,
                        doc.IsModifiable,
                        isGuardProtected,
                        isWorkshared,
                        extentMarginFraction))
                    {
                        usedTempAnchorPadding = TryExportNonActive2DWithExtentAnchors(
                            doc,
                            targetView,
                            tempDir,
                            tempPrefix,
                            widthPx,
                            extentMarginFraction,
                            isGuardProtected,
                            isWorkshared,
                            out produced);
                    }
                }

                if (!usedPaddedUiView && !usedTempAnchorPadding)
                {
                    var opts = new ImageExportOptions
                    {
                        FilePath = tempPrefix,
                        ExportRange = ExportRange.SetOfViews,
                        ZoomType = ZoomFitType.FitToPage,
                        FitDirection = FitDirectionType.Horizontal,
                        PixelSize = widthPx,
                        ImageResolution = ImageResolution.DPI_150,
                        HLRandWFViewsFileType = ImageFileType.PNG,
                        ShadowViewsFileType = ImageFileType.PNG,
                        ShouldCreateWebSite = false
                    };
                    opts.SetViewsAndSheets(new List<ElementId> { targetView.Id });

                    doc.ExportImage(opts);

                    produced = Directory.GetFiles(tempDir, "*.png")
                        .OrderByDescending(f => new FileInfo(f).Length)
                        .FirstOrDefault();
                }

                if (string.IsNullOrEmpty(produced) || !File.Exists(produced))
                    throw new InvalidOperationException($"Revit ExportImage did not produce a PNG for view '{targetView.Name}'.");

                bool usedExtentPadding = usedPaddedUiView || usedTempAnchorPadding;
                int marginToApply = shouldPad
                    ? (usedExtentPadding && !hasExplicitMarginPx ? PaddedExtentSafetyMarginPx : requestedMarginPx)
                    : 0;
                appliedMarginPx = PngBorderPadder.CopyOrPadPngFile(produced, fullOutPath, marginToApply > 0, marginToApply);
            }
            finally
            {
                try { Directory.Delete(tempDir, recursive: true); } catch { }
            }

            bool finalExtentPadded = usedPaddedUiView || usedTempAnchorPadding;
            var fi = new FileInfo(fullOutPath);
            return new Dictionary<string, object>(StringComparer.Ordinal)
            {
                ["path"] = fullOutPath,
                ["document"] = doc.Title ?? string.Empty,
                ["view_id"] = targetView.Id.Value,
                ["view_name"] = targetView.Name ?? string.Empty,
                ["view_type"] = targetView.ViewType.ToString(),
                ["view_mode"] = viewMode,
                ["display_style"] = targetView.DisplayStyle.ToString(),
                ["width_px"] = widthPx,
                ["margin_px"] = appliedMarginPx,
                ["export_extent_padded"] = finalExtentPadded,
                ["export_extent_strategy"] = usedPaddedUiView
                    ? "uiview_zoom"
                    : (usedTempAnchorPadding ? "temporary_margin_anchors" : "none"),
                ["export_range"] = usedPaddedUiView ? "VisibleRegionOfCurrentView" : "SetOfViews",
                ["file_size_bytes"] = fi.Exists ? fi.Length : 0L,
                ["section_box_applied"] = sectionBoxApplied,
                ["framed_elements_count"] = framedCount
            };
        }

        private static bool IsReasonableCoordinate(double v)
        {
            return !double.IsNaN(v) && !double.IsInfinity(v) && Math.Abs(v) < 1e5;
        }

        private static bool TryComputeViewContentExtent2D(
            Document doc,
            View view,
            out XYZ origin,
            out XYZ right,
            out XYZ up,
            out XYZ viewDir,
            out double minU,
            out double minV,
            out double maxU,
            out double maxV,
            out double planeW,
            out bool cropActive,
            out double cropMinU,
            out double cropMinV,
            out double cropMaxU,
            out double cropMaxV)
        {
            origin = XYZ.Zero;
            right = XYZ.BasisX;
            up = XYZ.BasisY;
            viewDir = XYZ.BasisZ;
            minU = minV = maxU = maxV = planeW = 0.0;
            cropActive = false;
            cropMinU = cropMinV = cropMaxU = cropMaxV = 0.0;

            if (doc == null || view == null)
                return false;

            origin = view.Origin ?? XYZ.Zero;
            right = view.RightDirection;
            up = view.UpDirection;
            viewDir = view.ViewDirection;
            if (right == null || up == null || right.GetLength() < 1e-6 || up.GetLength() < 1e-6)
                return false;
            right = right.Normalize();
            up = up.Normalize();
            viewDir = (viewDir != null && viewDir.GetLength() >= 1e-6)
                ? viewDir.Normalize()
                : right.CrossProduct(up).Normalize();

            try { cropActive = view.CropBoxActive; } catch { cropActive = false; }

            double accMinU = double.PositiveInfinity, accMaxU = double.NegativeInfinity;
            double accMinV = double.PositiveInfinity, accMaxV = double.NegativeInfinity;
            double accMinW = double.PositiveInfinity, accMaxW = double.NegativeInfinity;
            int found = 0;

            XYZ vOrigin = origin;
            XYZ vRight = right;
            XYZ vUp = up;
            XYZ vDir = viewDir;

            bool TryProjectBBox(BoundingBoxXYZ bb, out double bMinU, out double bMinV, out double bMaxU, out double bMaxV, out double bMinW, out double bMaxW)
            {
                bMinU = bMinV = bMinW = double.PositiveInfinity;
                bMaxU = bMaxV = bMaxW = double.NegativeInfinity;
                if (bb == null || bb.Min == null || bb.Max == null ||
                    !IsReasonableCoordinate(bb.Min.X) || !IsReasonableCoordinate(bb.Min.Y) || !IsReasonableCoordinate(bb.Min.Z) ||
                    !IsReasonableCoordinate(bb.Max.X) || !IsReasonableCoordinate(bb.Max.Y) || !IsReasonableCoordinate(bb.Max.Z))
                {
                    return false;
                }

                var xf = bb.Transform;
                bool hasXf = xf != null && !xf.IsIdentity;
                double[] xs = { bb.Min.X, bb.Max.X };
                double[] ys = { bb.Min.Y, bb.Max.Y };
                double[] zs = { bb.Min.Z, bb.Max.Z };
                int pts = 0;
                for (int ix = 0; ix < 2; ix++)
                for (int iy = 0; iy < 2; iy++)
                for (int iz = 0; iz < 2; iz++)
                {
                    XYZ pt = new XYZ(xs[ix], ys[iy], zs[iz]);
                    if (hasXf) pt = xf.OfPoint(pt);
                    if (!IsReasonableCoordinate(pt.X) || !IsReasonableCoordinate(pt.Y) || !IsReasonableCoordinate(pt.Z))
                        continue;
                    XYZ rel = pt - vOrigin;
                    double u = rel.DotProduct(vRight);
                    double v = rel.DotProduct(vUp);
                    double w = rel.DotProduct(vDir);
                    if (!IsReasonableCoordinate(u) || !IsReasonableCoordinate(v) || !IsReasonableCoordinate(w))
                        continue;
                    if (u < bMinU) bMinU = u;
                    if (u > bMaxU) bMaxU = u;
                    if (v < bMinV) bMinV = v;
                    if (v > bMaxV) bMaxV = v;
                    if (w < bMinW) bMinW = w;
                    if (w > bMaxW) bMaxW = w;
                    pts++;
                }
                return pts > 0 && !double.IsInfinity(bMinU) && !double.IsInfinity(bMinV);
            }

            if (cropActive)
            {
                bool hasCropBounds = false;
                try
                {
                    var cb = view.CropBox;
                    if (TryProjectBBox(cb, out cropMinU, out cropMinV, out cropMaxU, out cropMaxV, out _, out _))
                    {
                        accMinU = cropMinU;
                        accMaxU = cropMaxU;
                        accMinV = cropMinV;
                        accMaxV = cropMaxV;
                        hasCropBounds = true;
                        found++;
                    }
                }
                catch { }

                if (hasCropBounds)
                {
                    // Also union visible view-specific annotations and datums (Grid bubbles, Level heads,
                    // tags, dimensions, callouts) that legitimately extend beyond the model crop box.
                    foreach (Element el in new FilteredElementCollector(doc, view.Id).WhereElementIsNotElementType())
                    {
                        if (el == null || el.Id == view.Id || el is View || el is Viewport)
                            continue;
                        if (el.Category != null)
                        {
                            long catId = el.Category.Id.Value;
                            if (catId == (long)BuiltInCategory.OST_SectionBox ||
                                catId == (long)BuiltInCategory.OST_Cameras)
                                continue;
                        }

                        bool isAnnotationOrDatum = el.ViewSpecific || el is Grid || el is Level;
                        if (!isAnnotationOrDatum)
                            continue;

                        BoundingBoxXYZ bb = null;
                        try { bb = el.get_BoundingBox(view); } catch { }
                        if (TryProjectBBox(bb, out double eMinU, out double eMinV, out double eMaxU, out double eMaxV, out _, out _) &&
                            ShouldUnionAnnotationExtentWithCrop(cropMinU, cropMinV, cropMaxU, cropMaxV, eMinU, eMinV, eMaxU, eMaxV))
                        {
                            if (eMinU < accMinU) accMinU = eMinU;
                            if (eMaxU > accMaxU) accMaxU = eMaxU;
                            if (eMinV < accMinV) accMinV = eMinV;
                            if (eMaxV > accMaxV) accMaxV = eMaxV;
                            found++;
                        }
                    }

                    minU = accMinU;
                    minV = accMinV;
                    maxU = accMaxU;
                    maxV = accMaxV;
                    planeW = 0.0;
                    return true;
                }
            }

            void AccumulatePoint(XYZ pt)
            {
                if (pt == null || !IsReasonableCoordinate(pt.X) || !IsReasonableCoordinate(pt.Y) || !IsReasonableCoordinate(pt.Z))
                    return;
                XYZ rel = pt - vOrigin;
                double u = rel.DotProduct(vRight);
                double v = rel.DotProduct(vUp);
                double w = rel.DotProduct(vDir);
                if (!IsReasonableCoordinate(u) || !IsReasonableCoordinate(v) || !IsReasonableCoordinate(w))
                    return;
                if (u < accMinU) accMinU = u;
                if (u > accMaxU) accMaxU = u;
                if (v < accMinV) accMinV = v;
                if (v > accMaxV) accMaxV = v;
                if (w < accMinW) accMinW = w;
                if (w > accMaxW) accMaxW = w;
                found++;
            }

            foreach (Element el in new FilteredElementCollector(doc, view.Id).WhereElementIsNotElementType())
            {
                if (el == null || el.Id == view.Id || el is View || el is Viewport)
                    continue;

                BoundingBoxXYZ bb = null;
                try { bb = el.get_BoundingBox(view); } catch { }
                if (TryProjectBBox(bb, out double eMinU, out double eMinV, out double eMaxU, out double eMaxV, out double eMinW, out double eMaxW))
                {
                    if (eMinU < accMinU) accMinU = eMinU;
                    if (eMaxU > accMaxU) accMaxU = eMaxU;
                    if (eMinV < accMinV) accMinV = eMinV;
                    if (eMaxV > accMaxV) accMaxV = eMaxV;
                    if (eMinW < accMinW) accMinW = eMinW;
                    if (eMaxW > accMaxW) accMaxW = eMaxW;
                    found++;
                    continue;
                }

                if (el is CurveElement ce && ce.GeometryCurve != null && ce.GeometryCurve.IsBound)
                {
                    try
                    {
                        AccumulatePoint(ce.GeometryCurve.GetEndPoint(0));
                        AccumulatePoint(ce.GeometryCurve.GetEndPoint(1));
                    }
                    catch { }
                }
            }

            if (found == 0 || double.IsInfinity(accMinU) || double.IsInfinity(accMinV))
                return false;

            minU = accMinU;
            minV = accMinV;
            maxU = accMaxU;
            maxV = accMaxV;
            planeW = double.IsInfinity(accMinW) ? 0.0 : 0.5 * (accMinW + accMaxW);
            return true;
        }

        private static bool TryComputePaddedViewZoomCorners(
            Document doc,
            View view,
            double marginFraction,
            out XYZ corner1,
            out XYZ corner2)
        {
            corner1 = null;
            corner2 = null;
            if (!TryComputeViewContentExtent2D(
                doc, view,
                out XYZ origin, out XYZ right, out XYZ up, out XYZ viewDir,
                out double minU, out double minV, out double maxU, out double maxV,
                out double planeW, out _, out _, out _, out _, out _))
            {
                return false;
            }

            var (eMinU, eMinV, eMaxU, eMaxV) = ExpandViewExtentWithMargin(minU, minV, maxU, maxV, marginFraction);
            corner1 = origin + right * eMinU + up * eMinV + viewDir * planeW;
            corner2 = origin + right * eMaxU + up * eMaxV + viewDir * planeW;
            return true;
        }

        private static bool TryPlaceWhiteDetailLineAnchors(
            Document doc,
            View targetView,
            XYZ pMin,
            XYZ pMax,
            XYZ right,
            XYZ viewDir,
            double spanU)
        {
            try
            {
                // Never unhide user-hidden categories (OST_Lines) — hidden lines must not appear in captured PNGs.
                var linesCatId = new ElementId(BuiltInCategory.OST_Lines);
                if (targetView.CanCategoryBeHidden(linesCatId) && targetView.GetCategoryHidden(linesCatId))
                    return false;

                // Project anchor endpoints strictly onto the view's sketch plane (when present, else
                // the plane through targetView.Origin normal to viewDir) so NewDetailCurve never throws
                // on uncropped model 2D views whose 3D elements sit off the sketch plane.
                Plane sketchPlane = null;
                try { sketchPlane = targetView.SketchPlane?.GetPlane(); } catch { }
                XYZ planeOrigin = sketchPlane != null ? sketchPlane.Origin : (targetView.Origin ?? XYZ.Zero);
                XYZ planeNormal = (sketchPlane != null && sketchPlane.Normal != null && sketchPlane.Normal.GetLength() > 1e-6)
                    ? sketchPlane.Normal.Normalize()
                    : ((viewDir != null && viewDir.GetLength() > 1e-6) ? viewDir.Normalize() : XYZ.BasisZ);

                XYZ ToPlane(XYZ pt)
                {
                    var proj = ProjectPointOntoPlane(
                        (pt.X, pt.Y, pt.Z),
                        (planeOrigin.X, planeOrigin.Y, planeOrigin.Z),
                        (planeNormal.X, planeNormal.Y, planeNormal.Z));
                    return new XYZ(proj.X, proj.Y, proj.Z);
                }

                double segLenFt = ComputeAnchorSegmentLengthFeet(spanU, doc.Application.ShortCurveTolerance);
                XYZ a0 = ToPlane(pMin);
                XYZ a1 = ToPlane(pMin + right * segLenFt);
                XYZ b0 = ToPlane(pMax - right * segLenFt);
                XYZ b1 = ToPlane(pMax);
                if (a0.DistanceTo(a1) <= doc.Application.ShortCurveTolerance ||
                    b0.DistanceTo(b1) <= doc.Application.ShortCurveTolerance)
                {
                    return false;
                }

                var lineMin = Line.CreateBound(a0, a1);
                var lineMax = Line.CreateBound(b0, b1);

                var dcMin = doc.Create.NewDetailCurve(targetView, lineMin);
                var dcMax = doc.Create.NewDetailCurve(targetView, lineMax);
                if (dcMin == null || dcMax == null)
                    return false;

                var whiteOgs = new OverrideGraphicSettings();
                whiteOgs.SetProjectionLineColor(new Color(255, 255, 255));
                whiteOgs.SetProjectionLineWeight(1);
                var solidPatId = LinePatternElement.GetSolidPatternId();
                if (solidPatId != null && solidPatId != ElementId.InvalidElementId)
                    whiteOgs.SetProjectionLinePatternId(solidPatId);

                targetView.SetElementOverrides(dcMin.Id, whiteOgs);
                targetView.SetElementOverrides(dcMax.Id, whiteOgs);
                return true;
            }
            catch
            {
                return false;
            }
        }

        private static bool TryPlaceWhiteTextAnchors(
            Document doc,
            View targetView,
            XYZ pMin,
            XYZ pMax)
        {
            try
            {
                // Never unhide user-hidden categories (OST_TextNotes) — hidden notes must not appear in captured PNGs.
                var textCatId = new ElementId(BuiltInCategory.OST_TextNotes);
                if (targetView.CanCategoryBeHidden(textCatId) && targetView.GetCategoryHidden(textCatId))
                    return false;

                var seedType = new FilteredElementCollector(doc)
                    .OfClass(typeof(TextNoteType))
                    .Cast<TextNoteType>()
                    .FirstOrDefault(t => t != null && t.IsValidObject);
                if (seedType == null)
                    return false;

                string tmpTypeName = "__bimmux_cap_pad_" + Guid.NewGuid().ToString("N").Substring(0, 8);
                if (!(seedType.Duplicate(tmpTypeName) is TextNoteType whiteType))
                    return false;

                var colParam = whiteType.get_Parameter(BuiltInParameter.LINE_COLOR);
                if (colParam != null && !colParam.IsReadOnly)
                    colParam.Set(EncodeRevitColorInt(255, 255, 255));

                var bgParam = whiteType.get_Parameter(BuiltInParameter.TEXT_BACKGROUND);
                if (bgParam != null && !bgParam.IsReadOnly)
                    bgParam.Set(1); // Transparent

                var boxParam = whiteType.get_Parameter(BuiltInParameter.TEXT_BOX_VISIBILITY);
                if (boxParam != null && !boxParam.IsReadOnly)
                    boxParam.Set(0); // No border

                var sizeParam = whiteType.get_Parameter(BuiltInParameter.TEXT_SIZE);
                if (sizeParam != null && !sizeParam.IsReadOnly)
                    sizeParam.Set(0.5 * ViewCoordProjector.FeetPerMm);

                var opts = new TextNoteOptions(whiteType.Id)
                {
                    HorizontalAlignment = HorizontalTextAlignment.Center,
                    VerticalAlignment = VerticalTextAlignment.Middle
                };

                var n1 = TextNote.Create(doc, targetView.Id, pMin, ".", opts);
                var n2 = TextNote.Create(doc, targetView.Id, pMax, ".", opts);
                return n1 != null && n2 != null;
            }
            catch
            {
                return false;
            }
        }

        private static bool TryExportNonActive2DWithExtentAnchors(
            Document doc,
            View targetView,
            string tempDir,
            string tempPrefix,
            int widthPx,
            double marginFraction,
            bool isGuardProtected,
            bool isWorkshared,
            out string producedPng)
        {
            producedPng = null;
            if (doc == null || targetView == null)
                return false;
            if (!CanUseTemporaryExtentPadding(
                isNonSheet2D: true,
                doc.IsReadOnly,
                doc.IsModifiable,
                isGuardProtected,
                isWorkshared,
                marginFraction))
            {
                return false;
            }

            if (!TryComputeViewContentExtent2D(
                doc, targetView,
                out XYZ origin, out XYZ right, out XYZ up, out XYZ viewDir,
                out double minU, out double minV, out double maxU, out double maxV,
                out _, out bool cropActive,
                out double cropMinU, out double cropMinV, out double cropMaxU, out double cropMaxV))
            {
                return false;
            }

            var (eMinU, eMinV, eMaxU, eMaxV) = ExpandViewExtentWithMargin(minU, minV, maxU, maxV, marginFraction);
            // Place anchors directly on the view plane passing through view.Origin (planeW = 0)
            XYZ pMin = origin + right * eMinU + up * eMinV;
            XYZ pMax = origin + right * eMaxU + up * eMaxV;

            using (var txGroup = new TransactionGroup(doc, "bimmux: temporary capture extent padding"))
            {
                try
                {
                    txGroup.Start();
                    bool anchorsPlaced = false;

                    using (var tx = new Transaction(doc, "bimmux: place temporary capture margin anchors"))
                    {
                        tx.Start();

                        if (cropActive)
                        {
                            // DetailCurves are clipped by model CropBox, whereas TextNotes are only clipped
                            // by Annotation Crop. Prefer bounded ViewCropRegionShapeManager offset expansion
                            // so distant annotations intentionally outside the crop remain clipped, falling
                            // back to disabling VIEWER_ANNOTATION_CROP_ACTIVE only if offset expansion is unavailable.
                            var annCropParam = targetView.get_Parameter(BuiltInParameter.VIEWER_ANNOTATION_CROP_ACTIVE);
                            if (annCropParam != null && annCropParam.AsInteger() != 0)
                            {
                                bool expandedAnnotationCrop = false;
                                try
                                {
                                    var csm = targetView.GetCropRegionShapeManager();
                                    if (csm != null && csm.CanHaveAnnotationCrop)
                                    {
                                        double scale = Math.Max(1.0, (double)targetView.Scale);
                                        double bufPaperFt = 10.0 * ViewCoordProjector.FeetPerMm;
                                        double needLeft = Math.Max(0.0, cropMinU - eMinU) / scale + bufPaperFt;
                                        double needRight = Math.Max(0.0, eMaxU - cropMaxU) / scale + bufPaperFt;
                                        double needBottom = Math.Max(0.0, cropMinV - eMinV) / scale + bufPaperFt;
                                        double needTop = Math.Max(0.0, eMaxV - cropMaxV) / scale + bufPaperFt;
                                        if (csm.LeftAnnotationCropOffset < needLeft) csm.LeftAnnotationCropOffset = needLeft;
                                        if (csm.RightAnnotationCropOffset < needRight) csm.RightAnnotationCropOffset = needRight;
                                        if (csm.BottomAnnotationCropOffset < needBottom) csm.BottomAnnotationCropOffset = needBottom;
                                        if (csm.TopAnnotationCropOffset < needTop) csm.TopAnnotationCropOffset = needTop;
                                        expandedAnnotationCrop = true;
                                    }
                                }
                                catch
                                {
                                    expandedAnnotationCrop = false;
                                }

                                if (!expandedAnnotationCrop && !annCropParam.IsReadOnly)
                                {
                                    annCropParam.Set(0);
                                }
                            }

                            anchorsPlaced = TryPlaceWhiteTextAnchors(doc, targetView, pMin, pMax);
                        }
                        else
                        {
                            // Uncropped 2D views (e.g. DraftingView): prefer symmetric white DetailCurve corner
                            // anchors projected onto the view sketch plane, falling back to white TextNote anchors.
                            anchorsPlaced = TryPlaceWhiteDetailLineAnchors(doc, targetView, pMin, pMax, right, viewDir, eMaxU - eMinU);
                            if (!anchorsPlaced)
                                anchorsPlaced = TryPlaceWhiteTextAnchors(doc, targetView, pMin, pMax);
                        }

                        if (!anchorsPlaced)
                        {
                            tx.RollBack();
                            return false;
                        }

                        doc.Regenerate();
                        tx.Commit();
                    }

                    // Transaction is now closed while TransactionGroup stays open, so ExportImage succeeds
                    // and finally rolls back the entire TransactionGroup cleanly (zero undo pollution).
                    var opts = new ImageExportOptions
                    {
                        FilePath = tempPrefix,
                        ExportRange = ExportRange.SetOfViews,
                        ZoomType = ZoomFitType.FitToPage,
                        FitDirection = FitDirectionType.Horizontal,
                        PixelSize = widthPx,
                        ImageResolution = ImageResolution.DPI_150,
                        HLRandWFViewsFileType = ImageFileType.PNG,
                        ShadowViewsFileType = ImageFileType.PNG,
                        ShouldCreateWebSite = false
                    };
                    opts.SetViewsAndSheets(new List<ElementId> { targetView.Id });

                    doc.ExportImage(opts);

                    producedPng = Directory.GetFiles(tempDir, "*.png")
                        .OrderByDescending(f => new FileInfo(f).Length)
                        .FirstOrDefault();

                    return !string.IsNullOrEmpty(producedPng) && File.Exists(producedPng);
                }
                catch
                {
                    producedPng = null;
                    try
                    {
                        foreach (var leftover in Directory.GetFiles(tempDir, "*.png"))
                            File.Delete(leftover);
                    }
                    catch { }
                    return false;
                }
                finally
                {
                    if (txGroup.HasStarted() && !txGroup.HasEnded())
                    {
                        try { txGroup.RollBack(); } catch { }
                    }
                }
            }
        }

        private static bool TryExportViaPaddedUiView(
            UIDocument uiDoc,
            Document doc,
            View targetView,
            string tempDir,
            string tempPrefix,
            int widthPx,
            double marginFraction,
            out string producedPng)
        {
            producedPng = null;
            if (uiDoc == null || doc == null || targetView == null)
                return false;

            // Never switch ActiveView in an interactive Revit session (avoids window flashing).
            if (uiDoc.ActiveView == null || uiDoc.ActiveView.Id != targetView.Id)
                return false;

            if (!TryComputePaddedViewZoomCorners(doc, targetView, marginFraction, out XYZ corner1, out XYZ corner2))
                return false;

            UIView uiView = null;
            IList<XYZ> prevZoomCorners = null;

            try
            {
                uiView = uiDoc.GetOpenUIViews().FirstOrDefault(v => v.ViewId == targetView.Id);
                if (uiView == null)
                    return false;

                try { prevZoomCorners = uiView.GetZoomCorners(); } catch { }

                uiView.ZoomAndCenterRectangle(corner1, corner2);
                try { uiDoc.RefreshActiveView(); } catch { }

                var opts = new ImageExportOptions
                {
                    FilePath = tempPrefix,
                    ExportRange = ExportRange.VisibleRegionOfCurrentView,
                    ZoomType = ZoomFitType.FitToPage,
                    FitDirection = FitDirectionType.Horizontal,
                    PixelSize = widthPx,
                    ImageResolution = ImageResolution.DPI_150,
                    HLRandWFViewsFileType = ImageFileType.PNG,
                    ShadowViewsFileType = ImageFileType.PNG,
                    ShouldCreateWebSite = false
                };

                doc.ExportImage(opts);

                producedPng = Directory.GetFiles(tempDir, "*.png")
                    .OrderByDescending(f => new FileInfo(f).Length)
                    .FirstOrDefault();

                return !string.IsNullOrEmpty(producedPng) && File.Exists(producedPng);
            }
            catch
            {
                producedPng = null;
                try
                {
                    foreach (var leftover in Directory.GetFiles(tempDir, "*.png"))
                        File.Delete(leftover);
                }
                catch { }
                return false;
            }
            finally
            {
                if (uiView != null && prevZoomCorners != null && prevZoomCorners.Count == 2)
                {
                    try { uiView.ZoomAndCenterRectangle(prevZoomCorners[0], prevZoomCorners[1]); } catch { }
                }
            }
        }

        private static View FindViewByName(Document doc, string name)
        {
            return new FilteredElementCollector(doc)
                .OfClass(typeof(View))
                .Cast<View>()
                .FirstOrDefault(v => !v.IsTemplate && string.Equals(v.Name, name, StringComparison.OrdinalIgnoreCase));
        }

        private static View3D FindInspect3DView(Document doc, string name)
        {
            return new FilteredElementCollector(doc)
                .OfClass(typeof(View3D))
                .Cast<View3D>()
                .FirstOrDefault(v => !v.IsTemplate && !v.IsPerspective &&
                                     string.Equals(v.Name, name, StringComparison.OrdinalIgnoreCase));
        }

        private static void TrySetViewName(View3D view, string desired)
        {
            try
            {
                view.Name = desired;
            }
            catch
            {
                try { view.Name = desired + "_" + DateTime.UtcNow.ToString("HHmmss"); } catch { }
            }
        }

        private static List<Element> ResolveFramingElements(Document doc, List<string> syncKeys, bool trackedOnly)
        {
            var result = new List<Element>();
            var tracked = ElementTracker.ScanTrackedElements(doc);

            if (syncKeys.Count > 0)
            {
                foreach (var key in syncKeys)
                {
                    if (tracked.TryGetValue(key, out var rec) && rec.Element != null)
                        result.Add(rec.Element);
                }
                if (result.Count > 0)
                    return result;
            }

            if (trackedOnly && tracked.Count > 0)
            {
                foreach (var rec in tracked.Values)
                {
                    if (rec.Element != null)
                        result.Add(rec.Element);
                }
                if (result.Count > 0)
                    return result;
            }

            // Fallback: all physical 3D model elements in the document
            var collector = new FilteredElementCollector(doc)
                .WhereElementIsNotElementType()
                .WhereElementIsViewIndependent();

            foreach (var el in collector)
            {
                if (el == null || el.Category == null) continue;
                if (el.Category.CategoryType != CategoryType.Model) continue;
                if (el is Level || el is Grid) continue;
                result.Add(el);
            }

            return result;
        }

        private static BoundingBoxXYZ ComputeCombinedBoundingBox(List<Element> elements, out int count)
        {
            count = 0;
            double minX = double.PositiveInfinity, minY = double.PositiveInfinity, minZ = double.PositiveInfinity;
            double maxX = double.NegativeInfinity, maxY = double.NegativeInfinity, maxZ = double.NegativeInfinity;

            foreach (var el in elements)
            {
                if (el == null || el is Level || el is Grid) continue;
                BoundingBoxXYZ bb = null;
                try { bb = el.get_BoundingBox(null); } catch { }
                if (bb == null || bb.Min == null || bb.Max == null) continue;
                if (double.IsNaN(bb.Min.X) || double.IsInfinity(bb.Min.X)) continue;
                if (bb.Max.DistanceTo(bb.Min) < 1e-6) continue;

                minX = Math.Min(minX, bb.Min.X);
                minY = Math.Min(minY, bb.Min.Y);
                minZ = Math.Min(minZ, bb.Min.Z);
                maxX = Math.Max(maxX, bb.Max.X);
                maxY = Math.Max(maxY, bb.Max.Y);
                maxZ = Math.Max(maxZ, bb.Max.Z);
                count++;
            }

            if (count == 0 || double.IsInfinity(minX))
                return null;

            return new BoundingBoxXYZ
            {
                Min = new XYZ(minX, minY, minZ),
                Max = new XYZ(maxX, maxY, maxZ)
            };
        }

        private static ViewOrientation3D BuildOrientation(string viewMode, XYZ center, double diagFt)
        {
            double dist = Math.Max(30.0, diagFt * 2.2);
            XYZ offsetDir;

            switch (viewMode)
            {
                case "iso3d_ne":
                    offsetDir = new XYZ(1.0, 1.0, 0.78).Normalize();
                    break;
                case "iso3d_sw":
                    offsetDir = new XYZ(-1.0, -1.0, 0.78).Normalize();
                    break;
                case "iso3d_nw":
                    offsetDir = new XYZ(-1.0, 1.0, 0.78).Normalize();
                    break;
                case "top":
                    return new ViewOrientation3D(
                        center + new XYZ(0.0, 0.0, dist),
                        XYZ.BasisY,
                        new XYZ(0.0, 0.0, -1.0));
                case "front":
                case "south":
                    return new ViewOrientation3D(
                        center + new XYZ(0.0, -dist, 0.0),
                        XYZ.BasisZ,
                        XYZ.BasisY);
                case "east":
                case "right":
                    return new ViewOrientation3D(
                        center + new XYZ(dist, 0.0, 0.0),
                        XYZ.BasisZ,
                        new XYZ(-1.0, 0.0, 0.0));
                case "iso3d":
                case "iso3d_se":
                default:
                    // Classic architectural SE isometric view (front-right-above)
                    offsetDir = new XYZ(1.0, -1.0, 0.78).Normalize();
                    break;
            }

            XYZ eye = center + offsetDir * dist;
            XYZ forward = (center - eye).Normalize();
            XYZ right = forward.CrossProduct(XYZ.BasisZ).Normalize();
            XYZ up = right.CrossProduct(forward).Normalize();
            return new ViewOrientation3D(eye, up, forward);
        }

        private static DisplayStyle ParseDisplayStyle(string style)
        {
            switch (style)
            {
                case "hidden_line":
                case "hlr":
                    return DisplayStyle.HLR;
                case "consistent":
                case "flat":
                    return DisplayStyle.FlatColors;
                case "realistic":
                    return DisplayStyle.RealisticWithEdges;
                case "wireframe":
                    return DisplayStyle.Wireframe;
                case "shaded":
                default:
                    return DisplayStyle.ShadingWithEdges;
            }
        }

        private static ViewDetailLevel ParseDetailLevel(string level)
        {
            switch (level)
            {
                case "coarse": return ViewDetailLevel.Coarse;
                case "medium": return ViewDetailLevel.Medium;
                case "fine":
                default: return ViewDetailLevel.Fine;
            }
        }

        private static double GetDouble(Dictionary<string, object> dict, string key, double fallback)
        {
            if (dict == null || !dict.TryGetValue(key, out var val) || val == null)
                return fallback;
            try { return Convert.ToDouble(val); }
            catch { return fallback; }
        }

        private static List<string> GetStringList(Dictionary<string, object> dict, string key)
        {
            var list = new List<string>();
            if (dict == null || !dict.TryGetValue(key, out var val) || !(val is IList<object> raw))
                return list;
            foreach (var item in raw)
            {
                var s = Convert.ToString(item);
                if (!string.IsNullOrWhiteSpace(s))
                    list.Add(s.Trim());
            }
            return list;
        }
    }
}
