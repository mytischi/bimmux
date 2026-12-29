using System;
using System.Collections.Generic;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Canonical parameter roles resolved across Revit languages and templates for
    /// own-type columns (<c>BimBuilder.OwnTypes</c>) and railing families (<c>BimBuilder.RailingTypes</c>).
    /// </summary>
    internal enum LocalizedParameterKind
    {
        ColumnWidth,
        ColumnRoundDiameter,
        ColumnDepth,
        RailingWidth,
        RailingDepth,
        RailingThickness,
        RailingPanelWidth,
        RailingMaterial
    }

    internal enum ParameterResolutionStatus
    {
        Found,
        ReadOnly,
        NotFound
    }

    internal readonly struct ParameterResolutionResult<T> where T : class
    {
        public ParameterResolutionStatus Status { get; }
        public T Parameter { get; }
        public string MatchedKey { get; }
        public bool MatchedByBuiltIn { get; }

        public ParameterResolutionResult(
            ParameterResolutionStatus status,
            T parameter,
            string matchedKey,
            bool matchedByBuiltIn)
        {
            Status = status;
            Parameter = parameter;
            MatchedKey = matchedKey;
            MatchedByBuiltIn = matchedByBuiltIn;
        }
    }

    internal sealed class LocalizedParameterSpec
    {
        public string CanonicalName { get; }
        public IReadOnlyList<string> BuiltInParameterNames { get; }
        public IReadOnlyList<string> Aliases { get; }

        public LocalizedParameterSpec(
            string canonicalName,
            IReadOnlyList<string> builtInParameterNames,
            IReadOnlyList<string> aliases)
        {
            CanonicalName = canonicalName ?? string.Empty;
            BuiltInParameterNames = builtInParameterNames ?? Array.Empty<string>();
            Aliases = aliases ?? Array.Empty<string>();
        }
    }

    /// <summary>
    /// Pure-managed alias tables and priority parameter resolver (zero RevitAPI dependency)
    /// so localized EN/RU/DE/FR/ES parameter lookup and null/read-only handling can be tested headlessly.
    /// </summary>
    internal static class LocalizedParameterResolver
    {
        private static readonly Dictionary<LocalizedParameterKind, LocalizedParameterSpec> Specs =
            new Dictionary<LocalizedParameterKind, LocalizedParameterSpec>
            {
                [LocalizedParameterKind.ColumnWidth] = new LocalizedParameterSpec(
                    canonicalName: "b",
                    builtInParameterNames: new[]
                    {
                        "FAMILY_WIDTH_PARAM",
                        "GENERIC_WIDTH",
                        "STRUCTURAL_SECTION_COMMON_WIDTH"
                    },
                    aliases: new[]
                    {
                        "b",
                        "Width",
                        "Ширина",
                        "Breite",
                        "Largeur",
                        "Anchura",
                        "Ancho"
                    }),

                [LocalizedParameterKind.ColumnRoundDiameter] = new LocalizedParameterSpec(
                    canonicalName: "b",
                    builtInParameterNames: new[]
                    {
                        "FAMILY_WIDTH_PARAM",
                        "GENERIC_WIDTH",
                        "STRUCTURAL_SECTION_COMMON_DIAMETER"
                    },
                    aliases: new[]
                    {
                        "b",
                        "Diameter",
                        "Диаметр",
                        "Durchmesser",
                        "Diamètre",
                        "Diámetro",
                        "Width",
                        "Ширина",
                        "Breite",
                        "Largeur",
                        "Anchura",
                        "Ancho",
                        "d"
                    }),

                [LocalizedParameterKind.ColumnDepth] = new LocalizedParameterSpec(
                    canonicalName: "h",
                    builtInParameterNames: new[]
                    {
                        "GENERIC_DEPTH",
                        "STRUCTURAL_SECTION_COMMON_HEIGHT"
                    },
                    aliases: new[]
                    {
                        "h",
                        "Depth",
                        "Глубина",
                        "Высота",
                        "Tiefe",
                        "Höhe",
                        "Profondeur",
                        "Hauteur",
                        "Profundidad",
                        "Altura",
                        "Fondo"
                    }),

                [LocalizedParameterKind.RailingWidth] = new LocalizedParameterSpec(
                    canonicalName: "Width",
                    builtInParameterNames: new[]
                    {
                        "FAMILY_WIDTH_PARAM",
                        "GENERIC_WIDTH"
                    },
                    aliases: new[]
                    {
                        "Width",
                        "Ширина",
                        "Breite",
                        "Largeur",
                        "Anchura",
                        "Ancho",
                        "Diameter",
                        "Диаметр",
                        "Durchmesser",
                        "Diamètre",
                        "Diámetro"
                    }),

                [LocalizedParameterKind.RailingDepth] = new LocalizedParameterSpec(
                    canonicalName: "Depth",
                    builtInParameterNames: new[]
                    {
                        "GENERIC_DEPTH"
                    },
                    aliases: new[]
                    {
                        "Depth",
                        "Глубина",
                        "Tiefe",
                        "Profondeur",
                        "Profundidad",
                        "Fondo",
                        "Height",
                        "Высота",
                        "Höhe",
                        "Hauteur",
                        "Altura"
                    }),

                [LocalizedParameterKind.RailingThickness] = new LocalizedParameterSpec(
                    canonicalName: "Thickness",
                    builtInParameterNames: new[]
                    {
                        "GENERIC_THICKNESS",
                        "CURTAIN_WALL_SYSPANEL_THICKNESS"
                    },
                    aliases: new[]
                    {
                        "Thickness",
                        "Толщина",
                        "Dicke",
                        "Stärke",
                        "Épaisseur",
                        "Epaisseur",
                        "Grosor",
                        "Espesor"
                    }),

                [LocalizedParameterKind.RailingPanelWidth] = new LocalizedParameterSpec(
                    canonicalName: "Panel Width",
                    builtInParameterNames: new[]
                    {
                        "STAIRS_RAILING_BALUSTER_WIDTH"
                    },
                    aliases: new[]
                    {
                        "Panel Width",
                        "Ширина панели",
                        "Paneelbreite",
                        "Feldbreite",
                        "Largeur de panneau",
                        "Largeur du panneau",
                        "Anchura de panel",
                        "Ancho de panel"
                    }),

                [LocalizedParameterKind.RailingMaterial] = new LocalizedParameterSpec(
                    canonicalName: "Material",
                    builtInParameterNames: new[]
                    {
                        "MATERIAL_ID_PARAM",
                        "STRUCTURAL_MATERIAL_PARAM"
                    },
                    aliases: new[]
                    {
                        "Material",
                        "Материал",
                        "Matériau",
                        "Materiau",
                        "Materiale",
                        "Materiał"
                    })
            };

        internal static LocalizedParameterSpec GetSpec(LocalizedParameterKind kind) => Specs[kind];

        /// <summary>
        /// Resolves a parameter trying <see cref="LocalizedParameterSpec.BuiltInParameterNames"/> first,
        /// then localized <see cref="LocalizedParameterSpec.Aliases"/>.
        /// When <paramref name="forWrite"/> is <c>true</c>, prefers the first writable candidate and returns
        /// <see cref="ParameterResolutionStatus.ReadOnly"/> only when every matching candidate is read-only.
        /// When <paramref name="forWrite"/> is <c>false</c>, prefers the first candidate matching
        /// <paramref name="isPreferredForRead"/>, falling back to the first matching candidate.
        /// </summary>
        internal static ParameterResolutionResult<T> Resolve<T>(
            LocalizedParameterKind kind,
            Func<string, IEnumerable<T>> lookupByBuiltInName,
            Func<string, IEnumerable<T>> lookupByAlias,
            bool forWrite,
            Func<T, bool> isReadOnly = null,
            Func<T, bool> isPreferredForRead = null) where T : class
        {
            return Resolve(GetSpec(kind), lookupByBuiltInName, lookupByAlias, forWrite, isReadOnly, isPreferredForRead);
        }

        internal static ParameterResolutionResult<T> Resolve<T>(
            LocalizedParameterSpec spec,
            Func<string, IEnumerable<T>> lookupByBuiltInName,
            Func<string, IEnumerable<T>> lookupByAlias,
            bool forWrite,
            Func<T, bool> isReadOnly = null,
            Func<T, bool> isPreferredForRead = null) where T : class
        {
            if (spec == null)
                return new ParameterResolutionResult<T>(ParameterResolutionStatus.NotFound, null, null, false);

            T fallbackCandidate = null;
            string fallbackKey = null;
            bool fallbackBuiltIn = false;

            bool TryInspectCandidates(
                IEnumerable<T> candidates,
                string key,
                bool isBuiltIn,
                out ParameterResolutionResult<T> resolved)
            {
                resolved = default;
                if (candidates == null)
                    return false;

                foreach (var cand in candidates)
                {
                    if (cand == null)
                        continue;

                    if (forWrite)
                    {
                        bool ro = isReadOnly != null && isReadOnly(cand);
                        if (!ro)
                        {
                            resolved = new ParameterResolutionResult<T>(
                                ParameterResolutionStatus.Found, cand, key, isBuiltIn);
                            return true;
                        }
                        if (fallbackCandidate == null)
                        {
                            fallbackCandidate = cand;
                            fallbackKey = key;
                            fallbackBuiltIn = isBuiltIn;
                        }
                    }
                    else
                    {
                        if (isPreferredForRead == null || isPreferredForRead(cand))
                        {
                            resolved = new ParameterResolutionResult<T>(
                                ParameterResolutionStatus.Found, cand, key, isBuiltIn);
                            return true;
                        }
                        if (fallbackCandidate == null)
                        {
                            fallbackCandidate = cand;
                            fallbackKey = key;
                            fallbackBuiltIn = isBuiltIn;
                        }
                    }
                }

                return false;
            }

            if (lookupByBuiltInName != null)
            {
                foreach (var bipName in spec.BuiltInParameterNames)
                {
                    if (string.IsNullOrWhiteSpace(bipName))
                        continue;
                    if (TryInspectCandidates(lookupByBuiltInName(bipName), bipName, isBuiltIn: true, out var res))
                        return res;
                }
            }

            if (lookupByAlias != null)
            {
                foreach (var alias in spec.Aliases)
                {
                    if (string.IsNullOrWhiteSpace(alias))
                        continue;
                    if (TryInspectCandidates(lookupByAlias(alias), alias, isBuiltIn: false, out var res))
                        return res;
                }
            }

            if (fallbackCandidate != null)
            {
                return new ParameterResolutionResult<T>(
                    forWrite ? ParameterResolutionStatus.ReadOnly : ParameterResolutionStatus.Found,
                    fallbackCandidate,
                    fallbackKey,
                    fallbackBuiltIn);
            }

            return new ParameterResolutionResult<T>(ParameterResolutionStatus.NotFound, null, null, false);
        }

        /// <summary>
        /// Case-insensitive display-name matcher over a sequence of named parameters.
        /// </summary>
        internal static IEnumerable<T> MatchByNameCaseInsensitive<T>(
            IEnumerable<T> items,
            Func<T, string> getName,
            string alias) where T : class
        {
            if (items == null || getName == null || string.IsNullOrWhiteSpace(alias))
                yield break;

            string target = alias.Trim();
            foreach (var item in items)
            {
                if (item == null)
                    continue;
                string itemName = getName(item);
                if (!string.IsNullOrWhiteSpace(itemName) &&
                    string.Equals(itemName.Trim(), target, StringComparison.OrdinalIgnoreCase))
                {
                    yield return item;
                }
            }
        }

        /// <summary>
        /// Formats a non-fatal diagnostic message when a localized symbol parameter cannot be written.
        /// </summary>
        internal static string FormatParameterSetFailureMessage(
            string ownerDescription,
            string parameterRole,
            ParameterResolutionStatus status,
            string matchedKey)
        {
            switch (status)
            {
                case ParameterResolutionStatus.ReadOnly:
                    return $"{ownerDescription}: {parameterRole} parameter '{matchedKey}' is read-only and could not be updated.";
                case ParameterResolutionStatus.Found:
                    return $"{ownerDescription}: failed to set {parameterRole} parameter '{matchedKey}'.";
                default:
                    return $"{ownerDescription}: no matching {parameterRole} parameter was found (checked BuiltInParameter and localized aliases).";
            }
        }
    }
}
