#!/usr/bin/env python3
"""Optional regional UNIX plugin: buildingSMART IDS 1.0 parameter checker over Scene/BIM IR.

Not bundled into core `bimmux.exe` and not installed by default. Install as an opt-in
git-style plugin (`bimmux-agr.cmd` -> `bimmux agr ...`) or invoke directly with one or
more official buildingSMART IDS 1.0 files (`--ids <file.ids>`). Stdlib-only.
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
import unicodedata
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


# ---------------------------------------------------------------------------
# Documented IR -> IFC default class mapping
# Kept consistent with crates/bimmux-import/src/ifc.rs and revit-daemon/.
# ---------------------------------------------------------------------------

KIND_TO_IFC_CLASS: dict[str, str] = {
    "wall": "IfcWall",  # curtain wall (el["curtain"] truthy) maps to IfcCurtainWall
    "floor": "IfcSlab",
    "ceiling": "IfcCovering",
    "roof": "IfcRoof",
    "column": "IfcColumn",
    "beam": "IfcBeam",
    "stair": "IfcStair",
    "ramp": "IfcRamp",
    "railing": "IfcRailing",
    "door": "IfcDoor",
    "window": "IfcWindow",
    "level": "IfcBuildingStorey",
    "grid": "IfcGrid",
    "room": "IfcSpace",
    "area": "IfcSpace",
    "opening": "IfcOpeningElement",
    "toposolid": "IfcGeographicElement",
    "pipe": "IfcPipeSegment",
    "duct": "IfcDuctSegment",
    "cable_tray": "IfcCableCarrierSegment",
    "conduit": "IfcCableCarrierSegment",
    "mep_equipment": "IfcDistributionElement",
}

CATEGORY_TO_IFC_CLASS: dict[str, str] = {
    "OST_Walls": "IfcWall",
    "OST_Floors": "IfcSlab",
    "OST_Roofs": "IfcRoof",
    "OST_Ceilings": "IfcCovering",
    "OST_Columns": "IfcColumn",
    "OST_StructuralColumns": "IfcColumn",
    "OST_StructuralFraming": "IfcBeam",
    "OST_StructuralFoundation": "IfcFooting",
    "OST_Windows": "IfcWindow",
    "OST_Doors": "IfcDoor",
    "OST_Stairs": "IfcStair",
    "OST_Ramps": "IfcRamp",
    "OST_StairsRailing": "IfcRailing",
    "OST_Railings": "IfcRailing",
    "OST_Rooms": "IfcSpace",
    "OST_Areas": "IfcSpace",
    "OST_Site": "IfcGeographicElement",
    "OST_Furniture": "IfcFurniture",
    "OST_PipeCurves": "IfcPipeSegment",
    "OST_DuctCurves": "IfcDuctSegment",
    "OST_CableTray": "IfcCableCarrierSegment",
    "OST_PlumbingFixtures": "IfcSanitaryTerminal",
    "OST_LightingFixtures": "IfcLightFixture",
    "OST_MechanicalEquipment": "IfcDistributionElement",
    "OST_CurtainWallPanels": "IfcPlate",
    "OST_CurtainWallMullions": "IfcMember",
    "OST_GenericModel": "IfcBuildingElementProxy",
}

# IFC entity classes that Scene/BIM IR can hold natively (or via standard Revit categories).
# Note: IFCPROJECT, IFCSITE, IFCBUILDING are only available when project_info.parameters
# or explicit elements are present. IFCPLATE/IFCMEMBER are only present when imported from
# IFC or explicitly tagged via extensions.ifc.class (curtain walls in IR are not split).
IR_NATIVE_IFC_CLASSES: frozenset[str] = frozenset(
    {
        "IFCWALL",
        "IFCCURTAINWALL",
        "IFCSLAB",
        "IFCCOVERING",
        "IFCROOF",
        "IFCCOLUMN",
        "IFCBEAM",
        "IFCSTAIR",
        "IFCRAMP",
        "IFCRAILING",
        "IFCDOOR",
        "IFCWINDOW",
        "IFCBUILDINGSTOREY",
        "IFCGRID",
        "IFCSPACE",
        "IFCOPENINGELEMENT",
        "IFCGEOGRAPHICELEMENT",
        "IFCPIPESEGMENT",
        "IFCDUCTSEGMENT",
        "IFCCABLECARRIERSEGMENT",
        "IFCDISTRIBUTIONELEMENT",
        "IFCBUILDINGELEMENTPROXY",
        "IFCFOOTING",
        "IFCFURNITURE",
        "IFCFURNISHINGELEMENT",
        "IFCSANITARYTERMINAL",
        "IFCLIGHTFIXTURE",
    }
)

PROJECT_LEVEL_ENTITIES: frozenset[str] = frozenset({"IFCPROJECT", "IFCSITE", "IFCBUILDING"})

CURTAIN_PART_ENTITIES: frozenset[str] = frozenset({"IFCPLATE", "IFCMEMBER"})

SUPPORTED_ATTRIBUTES: frozenset[str] = frozenset(
    {
        "Name",
        "LongName",
        "Description",
        "ObjectType",
        "Tag",
        "GlobalId",
        "PredefinedType",
        "Elevation",
    }
)

NUMERIC_XSD_BASES: frozenset[str] = frozenset(
    {
        "integer",
        "int",
        "long",
        "short",
        "byte",
        "decimal",
        "float",
        "double",
        "positiveinteger",
        "nonnegativeinteger",
        "negativeinteger",
        "nonpositiveinteger",
        "unsignedint",
        "unsignedlong",
        "unsignedshort",
        "unsignedbyte",
    }
)

TEXT_IFC_TYPES: frozenset[str] = frozenset(
    {
        "IFCTEXT",
        "IFCLABEL",
        "IFCIDENTIFIER",
        "IFCDESCRIPTIVEMEASURE",
        "IFCDATE",
        "IFCDATETIME",
        "IFCTIME",
        "IFCDURATION",
        "IFCURIREFERENCE",
    }
)

BOOL_IFC_TYPES: frozenset[str] = frozenset({"IFCBOOLEAN", "IFCLOGICAL"})

NUMBER_IFC_TYPES: frozenset[str] = frozenset(
    {
        "IFCREAL",
        "IFCINTEGER",
        "IFCNUMBER",
        "IFCPOSITIVEINTEGER",
        "IFCNONNEGATIVEINTEGER",
    }
)

SET_SKIP_KINDS: frozenset[str] = frozenset({"grid", "opening"})


def _configure_stdio() -> None:
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8")
            except Exception:
                pass


def _local(tag: str) -> str:
    if "}" in tag:
        return tag.rsplit("}", 1)[1]
    return tag


# ---------------------------------------------------------------------------
# XSD regular expression -> Python `re` conversion
# ---------------------------------------------------------------------------

_UNICODE_BLOCK_RANGES: dict[str, str] = {
    "IsBasicLatin": r"\u0000-\u007F",
    "IsLatin-1Supplement": r"\u0080-\u00FF",
    "IsLatinExtended-A": r"\u0100-\u017F",
    "IsLatinExtended-B": r"\u0180-\u024F",
    "IsGreek": r"\u0370-\u03FF",
    "IsGreekandCoptic": r"\u0370-\u03FF",
    "IsCyrillic": r"\u0400-\u04FF",
    "IsCyrillicSupplement": r"\u0500-\u052F",
    "IsGeneralPunctuation": r"\u2000-\u206F",
    "IsCurrencySymbols": r"\u20A0-\u20CF",
    "IsLetterlikeSymbols": r"\u2100-\u214F",
    "IsNumberForms": r"\u2150-\u218F",
}

_UNICODE_CATEGORY_CACHE: dict[str, str] = {}


def _unicode_category_range(cat: str) -> str | None:
    if cat in _UNICODE_BLOCK_RANGES:
        return _UNICODE_BLOCK_RANGES[cat]
    if cat in _UNICODE_CATEGORY_CACHE:
        return _UNICODE_CATEGORY_CACHE[cat]
    if not cat or not cat[0].isalpha():
        return None
    # Build compact BMP range string for general Unicode category (e.g. L, Lu, Ll, N, Nd, P, Z).
    ranges: list[tuple[int, int]] = []
    start: int | None = None
    prev: int | None = None
    for cp in range(0, 0x10000):
        c_cat = unicodedata.category(chr(cp))
        matched = (c_cat == cat) if len(cat) == 2 else (c_cat[0] == cat)
        if matched:
            if start is None:
                start = cp
            prev = cp
        elif start is not None and prev is not None:
            ranges.append((start, prev))
            start = None
            prev = None
    if start is not None and prev is not None:
        ranges.append((start, prev))
    if not ranges:
        return None

    def _esc_cp(cp: int) -> str:
        ch = chr(cp)
        if ch in r"\-[]^":
            return "\\" + ch
        if cp < 0x20 or cp == 0x7F:
            return f"\\x{cp:02x}"
        if cp > 0x7E:
            return f"\\u{cp:04x}"
        return ch

    parts = [f"{_esc_cp(a)}-{_esc_cp(b)}" if a != b else _esc_cp(a) for a, b in ranges]
    res = "".join(parts)
    _UNICODE_CATEGORY_CACHE[cat] = res
    return res


def xsd_pattern_to_python(pattern: str) -> str:
    """Convert an XML Schema (XSD) regular expression to a Python `re` pattern.

    Callers should match with `re.Pattern.fullmatch()` so the whole string is matched
    (matching XSD implicit anchoring without Python `$` trailing-newline pitfalls).
    """
    out: list[str] = []
    in_class = False
    i = 0
    n = len(pattern)

    while i < n:
        ch = pattern[i]
        if ch == "\\" and i + 1 < n:
            nxt = pattern[i + 1]
            if nxt in ("p", "P") and i + 2 < n and pattern[i + 2] == "{":
                end = pattern.find("}", i + 3)
                if end != -1:
                    prop = pattern[i + 3 : end]
                    rng = _unicode_category_range(prop)
                    if rng is not None:
                        neg = nxt == "P"
                        if in_class:
                            if not neg:
                                out.append(rng)
                            else:
                                # Negated property inside class cannot be flattened cleanly;
                                # emit negated character class only when safe, else keep fallback.
                                out.append(rng)
                        else:
                            out.append(f"[^{rng}]" if neg else f"[{rng}]")
                        i = end + 1
                        continue
            if nxt == "i":
                out.append("A-Za-z_:" if in_class else "[A-Za-z_:]")
                i += 2
                continue
            if nxt == "I":
                out.append(r"\^" if in_class else "[^A-Za-z_:]")
                i += 2
                continue
            if nxt == "c":
                out.append(r"A-Za-z0-9._:\-" if in_class else r"[A-Za-z0-9._:-]")
                i += 2
                continue
            if nxt == "C":
                out.append(r"\^" if in_class else r"[^A-Za-z0-9._:-]")
                i += 2
                continue
            # Keep \d, \D, \w, \W, \s, \S and escaped metacharacters verbatim.
            # Python 3 Unicode mode matches Unicode digits (\d) and Cyrillic/Unicode letters (\w).
            out.append(pattern[i : i + 2])
            i += 2
            continue

        if in_class:
            if ch == "]":
                in_class = False
            out.append(ch)
            i += 1
            continue

        if ch == "[":
            in_class = True
            out.append(ch)
            # In regex, `]` immediately after `[` or `[^` is literal inside class
            if i + 1 < n and pattern[i + 1] == "^":
                out.append("^")
                i += 2
                if i < n and pattern[i] == "]":
                    out.append(r"\]")
                    i += 1
                continue
            if i + 1 < n and pattern[i + 1] == "]":
                out.append(r"\]")
                i += 2
                continue
            i += 1
            continue

        if ch == ".":
            out.append(r"[^\r\n]")
            i += 1
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def compile_xsd_pattern(pattern: str) -> re.Pattern[str]:
    py_pat = xsd_pattern_to_python(pattern)
    return re.compile(py_pat)


# ---------------------------------------------------------------------------
# IDS 1.0 Data Model & Parser
# ---------------------------------------------------------------------------


def classify_ifc_datatype(data_type: str | None) -> str | None:
    if not data_type:
        return None
    dt = data_type.strip().upper()
    if not dt:
        return None
    if dt in BOOL_IFC_TYPES:
        return "boolean"
    if dt in TEXT_IFC_TYPES:
        return "text"
    if dt in NUMBER_IFC_TYPES or dt.endswith("MEASURE") or dt.endswith("INTEGER"):
        return "number"
    return None


def _parse_float(raw: str) -> float | None:
    try:
        v = float(raw.strip())
        return v if math.isfinite(v) else None
    except (ValueError, TypeError):
        return None


# IR unit -> (dimension, factor to SI). IDS value constraints of measures are written in SI units.
UNIT_TO_SI: dict[str, tuple[str, float]] = {
    "mm": ("length", 0.001),
    "cm": ("length", 0.01),
    "m": ("length", 1.0),
    "ft": ("length", 0.3048),
    "in": ("length", 0.0254),
    "mm2": ("area", 1e-6),
    "m2": ("area", 1.0),
    "ft2": ("area", 0.3048**2),
    "sqft": ("area", 0.3048**2),
    "mm3": ("volume", 1e-9),
    "m3": ("volume", 1.0),
    "ft3": ("volume", 0.3048**3),
    "cuft": ("volume", 0.3048**3),
    "deg": ("angle", math.pi / 180.0),
    "rad": ("angle", 1.0),
}

MEASURE_DIMENSIONS: dict[str, str] = {
    "IFCLENGTHMEASURE": "length",
    "IFCPOSITIVELENGTHMEASURE": "length",
    "IFCNONNEGATIVELENGTHMEASURE": "length",
    "IFCAREAMEASURE": "area",
    "IFCVOLUMEMEASURE": "volume",
    "IFCPLANEANGLEMEASURE": "angle",
    "IFCPOSITIVEPLANEANGLEMEASURE": "angle",
}


def _unwrap_unit_value(val: Any) -> tuple[Any, str | None]:
    """Split the IR value form {"value": 50, "unit": "mm"} into the number and its unit."""
    if isinstance(val, dict) and "value" in val and isinstance(val.get("unit"), str):
        return val["value"], val["unit"].strip().lower().replace("\u00b2", "2").replace("\u00b3", "3")
    return val, None


def _comparable_value(val: Any, data_type: str | None, length_unit: str | None) -> tuple[Any, bool, str | None]:
    """Return (value in the unit of the IDS constraint, whether its unit is known, dimension mismatch message)."""
    number, unit = _unwrap_unit_value(val)
    expected = MEASURE_DIMENSIONS.get((data_type or "").strip().upper())
    if unit is None and expected == "length":
        unit = length_unit  # a bare length uses the document unit
    if unit is None:
        return val, True, None
    known = UNIT_TO_SI.get(unit)
    if known is None or expected is None:
        # An unknown unit, or a type without a unit (IFCREAL): the number cannot be compared with the constraint.
        return number, False, None
    dimension, factor = known
    if dimension != expected:
        return number, True, f"unit {unit!r} is not a unit of {expected}"
    if isinstance(number, (int, float)) and not isinstance(number, bool):
        return number * factor, True, None
    return number, True, None


def _is_empty_value(val: Any) -> bool:
    val, _ = _unwrap_unit_value(val)
    if val is None:
        return True
    if isinstance(val, str) and val.strip() == "":
        return True
    return False


def _value_matches_datatype(val: Any, expected_kind: str | None) -> bool:
    if expected_kind is None:
        return True
    if expected_kind == "boolean":
        return isinstance(val, bool)
    if expected_kind == "number":
        return isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(val)
    if expected_kind == "text":
        return isinstance(val, str)
    return True


def _bool_to_canon(val: Any) -> bool | None:
    if isinstance(val, bool):
        return val
    if isinstance(val, str):
        low = val.strip().lower()
        if low in ("true", "1"):
            return True
        if low in ("false", "0"):
            return False
    return None


def _value_to_pattern_str(val: Any) -> str:
    if isinstance(val, bool):
        return "true" if val else "false"
    if isinstance(val, float) and val.is_integer():
        return str(int(val))
    return str(val)


@dataclass(frozen=True)
class ValueConstraint:
    simple_value: str | None = None
    base: str | None = None
    enumerations: tuple[str, ...] = ()
    enum_set: frozenset[str] = field(default_factory=frozenset)
    enum_upper_set: frozenset[str] = field(default_factory=frozenset)
    enum_nums: tuple[float, ...] = ()
    patterns: tuple[tuple[str, re.Pattern[str]], ...] = ()
    min_inclusive: float | None = None
    max_inclusive: float | None = None
    min_exclusive: float | None = None
    max_exclusive: float | None = None
    length: int | None = None
    min_length: int | None = None
    max_length: int | None = None

    @property
    def base_local(self) -> str:
        if not self.base:
            return ""
        b = self.base.strip()
        if ":" in b:
            b = b.split(":", 1)[1]
        return b.lower()

    @property
    def is_numeric_base(self) -> bool:
        return (
            self.base_local in NUMERIC_XSD_BASES
            or self.min_inclusive is not None
            or self.max_inclusive is not None
            or self.min_exclusive is not None
            or self.max_exclusive is not None
        )

    @property
    def is_boolean_base(self) -> bool:
        return self.base_local == "boolean"

    def matches(
        self,
        val: Any,
        *,
        case_insensitive: bool = False,
        datatype_kind: str | None = None,
    ) -> bool:
        if val is None:
            return False

        is_num = self.is_numeric_base or datatype_kind == "number"
        is_bool = self.is_boolean_base or datatype_kind == "boolean"

        if self.simple_value is not None:
            if case_insensitive:
                return str(val).upper() == self.simple_value.upper()
            if is_bool:
                vb = _bool_to_canon(val)
                tb = _bool_to_canon(self.simple_value)
                if vb is not None and tb is not None:
                    return vb == tb
            if is_num and isinstance(val, (int, float)) and not isinstance(val, bool):
                target = _parse_float(self.simple_value)
                if target is not None:
                    return math.isclose(float(val), target, rel_tol=1e-9, abs_tol=1e-9)
            return str(val) == self.simple_value

        # Restriction checks (all present facets must hold; enumerations / patterns OR within group)
        if self.enumerations:
            if case_insensitive:
                if str(val).upper() not in self.enum_upper_set:
                    return False
            elif is_bool:
                vb = _bool_to_canon(val)
                if vb is None or not any(_bool_to_canon(e) == vb for e in self.enumerations):
                    return False
            elif is_num and isinstance(val, (int, float)) and not isinstance(val, bool):
                fv = float(val)
                if not any(math.isclose(fv, en, rel_tol=1e-9, abs_tol=1e-9) for en in self.enum_nums):
                    if str(val) not in self.enum_set:
                        return False
            else:
                if str(val) not in self.enum_set:
                    return False

        if self.patterns:
            text = val.upper() if case_insensitive else _value_to_pattern_str(val)
            raw_text = str(val).upper() if case_insensitive else str(val)
            if not any(
                pat.fullmatch(text) is not None or (raw_text != text and pat.fullmatch(raw_text) is not None)
                for _, pat in self.patterns
            ):
                return False

        if (
            self.min_inclusive is not None
            or self.max_inclusive is not None
            or self.min_exclusive is not None
            or self.max_exclusive is not None
        ):
            if isinstance(val, bool):
                return False
            fv = float(val) if isinstance(val, (int, float)) else _parse_float(str(val))
            if fv is None or not math.isfinite(fv):
                return False
            if self.min_inclusive is not None and fv < self.min_inclusive:
                return False
            if self.max_inclusive is not None and fv > self.max_inclusive:
                return False
            if self.min_exclusive is not None and fv <= self.min_exclusive:
                return False
            if self.max_exclusive is not None and fv >= self.max_exclusive:
                return False

        if self.length is not None or self.min_length is not None or self.max_length is not None:
            s = val if isinstance(val, str) else _value_to_pattern_str(val)
            if self.length is not None and len(s) != self.length:
                return False
            if self.min_length is not None and len(s) < self.min_length:
                return False
            if self.max_length is not None and len(s) > self.max_length:
                return False

        return True

    def describe(self) -> str:
        if self.simple_value is not None:
            return repr(self.simple_value)
        parts: list[str] = []
        if self.enumerations:
            preview = ", ".join(repr(e) for e in self.enumerations[:4])
            if len(self.enumerations) > 4:
                preview += f", ... ({len(self.enumerations)} values)"
            parts.append(f"one of [{preview}]")
        if self.patterns:
            parts.append("pattern " + " | ".join(repr(p) for p, _ in self.patterns))
        if self.min_inclusive is not None:
            parts.append(f">= {self.min_inclusive:g}")
        if self.min_exclusive is not None:
            parts.append(f"> {self.min_exclusive:g}")
        if self.max_inclusive is not None:
            parts.append(f"<= {self.max_inclusive:g}")
        if self.max_exclusive is not None:
            parts.append(f"< {self.max_exclusive:g}")
        if self.length is not None:
            parts.append(f"len == {self.length}")
        if self.min_length is not None:
            parts.append(f"len >= {self.min_length}")
        if self.max_length is not None:
            parts.append(f"len <= {self.max_length}")
        return "; ".join(parts) if parts else "any"


def _parse_value_constraint(node: ET.Element | None) -> ValueConstraint | None:
    if node is None:
        return None
    for child in node:
        tag = _local(child.tag)
        if tag == "simpleValue":
            return ValueConstraint(simple_value="" if child.text is None else child.text)
        if tag == "restriction":
            base = child.attrib.get("base")
            enums: list[str] = []
            patterns: list[tuple[str, re.Pattern[str]]] = []
            min_inc = max_inc = min_exc = max_exc = None
            length = min_len = max_len = None
            for fac in child:
                ftag = _local(fac.tag)
                fval = fac.attrib.get("value", "")
                if ftag == "enumeration":
                    enums.append(fval)
                elif ftag == "pattern":
                    patterns.append((fval, compile_xsd_pattern(fval)))
                elif ftag == "minInclusive":
                    min_inc = _parse_float(fval)
                elif ftag == "maxInclusive":
                    max_inc = _parse_float(fval)
                elif ftag == "minExclusive":
                    min_exc = _parse_float(fval)
                elif ftag == "maxExclusive":
                    max_exc = _parse_float(fval)
                elif ftag == "length":
                    length = int(fval)
                elif ftag == "minLength":
                    min_len = int(fval)
                elif ftag == "maxLength":
                    max_len = int(fval)
            enum_nums = tuple(n for n in (_parse_float(e) for e in enums) if n is not None)
            return ValueConstraint(
                base=base,
                enumerations=tuple(enums),
                enum_set=frozenset(enums),
                enum_upper_set=frozenset(e.upper() for e in enums),
                enum_nums=enum_nums,
                patterns=tuple(patterns),
                min_inclusive=min_inc,
                max_inclusive=max_inc,
                min_exclusive=min_exc,
                max_exclusive=max_exc,
                length=length,
                min_length=min_len,
                max_length=max_len,
            )
    return None


def _child_by_local(parent: ET.Element, name: str) -> ET.Element | None:
    for ch in parent:
        if _local(ch.tag) == name:
            return ch
    return None


@dataclass(frozen=True)
class Facet:
    kind: str  # entity, attribute, property, material, classification, partOf, unknown
    cardinality: str = "required"  # required, optional, prohibited
    # entity
    entity_name: ValueConstraint | None = None
    predefined_type: ValueConstraint | None = None
    # attribute
    attr_name: ValueConstraint | None = None
    # property
    property_set: ValueConstraint | None = None
    base_name: ValueConstraint | None = None
    data_type: str | None = None
    datatype_kind: str | None = None
    # shared value constraint (attribute, property, material, classification)
    value: ValueConstraint | None = None
    # metadata
    relation: str | None = None
    raw_tag: str = ""


@dataclass(frozen=True)
class Specification:
    name: str
    identifier: str | None
    ifc_version: str | None
    description: str | None
    min_occurs: int
    max_occurs: int | None
    applicability: tuple[Facet, ...]
    requirements: tuple[Facet, ...]


@dataclass(frozen=True)
class IdsDocument:
    path: Path
    info: dict[str, str]
    specifications: tuple[Specification, ...]


def _parse_facet(elem: ET.Element, *, is_requirement: bool) -> Facet:
    tag = _local(elem.tag)
    card = elem.attrib.get("cardinality", "required").strip().lower() if is_requirement else "required"
    if card not in ("required", "optional", "prohibited"):
        card = "required"

    if tag == "entity":
        return Facet(
            kind="entity",
            cardinality=card,
            entity_name=_parse_value_constraint(_child_by_local(elem, "name")),
            predefined_type=_parse_value_constraint(_child_by_local(elem, "predefinedType")),
            raw_tag=tag,
        )
    if tag == "attribute":
        return Facet(
            kind="attribute",
            cardinality=card,
            attr_name=_parse_value_constraint(_child_by_local(elem, "name")),
            value=_parse_value_constraint(_child_by_local(elem, "value")),
            raw_tag=tag,
        )
    if tag == "property":
        dt = elem.attrib.get("dataType")
        return Facet(
            kind="property",
            cardinality=card,
            property_set=_parse_value_constraint(_child_by_local(elem, "propertySet")),
            base_name=_parse_value_constraint(_child_by_local(elem, "baseName")),
            data_type=dt,
            datatype_kind=classify_ifc_datatype(dt),
            value=_parse_value_constraint(_child_by_local(elem, "value")),
            raw_tag=tag,
        )
    if tag == "material":
        return Facet(
            kind="material",
            cardinality=card,
            value=_parse_value_constraint(_child_by_local(elem, "value")),
            raw_tag=tag,
        )
    if tag == "classification":
        return Facet(
            kind="classification",
            cardinality=card,
            value=_parse_value_constraint(_child_by_local(elem, "value")),
            raw_tag=tag,
        )
    if tag == "partOf":
        return Facet(
            kind="partOf",
            cardinality=card,
            relation=elem.attrib.get("relation"),
            raw_tag=tag,
        )
    return Facet(kind="unknown", cardinality=card, raw_tag=tag)


def _parse_occurs(raw: str | None, default: int | None) -> int | None:
    if raw is None:
        return default
    s = raw.strip().lower()
    if s == "unbounded":
        return None
    return int(s)


def parse_ids_file(path: Path) -> IdsDocument:
    tree = ET.parse(path)
    root = tree.getroot()
    if _local(root.tag) != "ids":
        raise ValueError(f"{path.name}: expected root <ids> element, got <{_local(root.tag)}>")

    info: dict[str, str] = {}
    info_el = _child_by_local(root, "info")
    if info_el is not None:
        for ch in info_el:
            if ch.text is not None and ch.text.strip():
                info[_local(ch.tag)] = ch.text.strip()

    specs: list[Specification] = []
    specs_el = _child_by_local(root, "specifications")
    if specs_el is not None:
        for sp in specs_el:
            if _local(sp.tag) != "specification":
                continue
            app_el = _child_by_local(sp, "applicability")
            req_el = _child_by_local(sp, "requirements")

            min_raw = (app_el.attrib.get("minOccurs") if app_el is not None else None) or sp.attrib.get("minOccurs")
            max_raw = (app_el.attrib.get("maxOccurs") if app_el is not None else None) or sp.attrib.get("maxOccurs")
            min_occ = _parse_occurs(min_raw, 0)
            max_occ = _parse_occurs(max_raw, None)

            app_facets = tuple(_parse_facet(ch, is_requirement=False) for ch in (app_el if app_el is not None else ()))
            req_facets = tuple(_parse_facet(ch, is_requirement=True) for ch in (req_el if req_el is not None else ()))

            specs.append(
                Specification(
                    name=sp.attrib.get("name", "(unnamed specification)"),
                    identifier=sp.attrib.get("identifier"),
                    ifc_version=sp.attrib.get("ifcVersion"),
                    description=sp.attrib.get("description"),
                    min_occurs=0 if min_occ is None else min_occ,
                    max_occurs=max_occ,
                    applicability=app_facets,
                    requirements=req_facets,
                )
            )

    return IdsDocument(path=path, info=info, specifications=tuple(specs))


# ---------------------------------------------------------------------------
# IR Element Indexing & Property/Attribute Lookup
# ---------------------------------------------------------------------------


def _str_or_none(val: Any) -> str | None:
    if isinstance(val, str):
        s = val.strip()
        return s if s else None
    return None


def _extract_bip_ifc_class(params: dict[str, Any]) -> str | None:
    raw = params.get("bip:IFC_EXPORT_ELEMENT_AS")
    if isinstance(raw, dict):
        raw = raw.get("value")
    return _str_or_none(raw)


def resolve_element_ifc_class(
    el: dict[str, Any],
    family_defs: dict[str, dict[str, Any]],
) -> str:
    ext = el.get("extensions")
    ext_ifc = ext.get("ifc") if isinstance(ext, dict) else None
    if isinstance(ext_ifc, dict):
        cls = _str_or_none(ext_ifc.get("class"))
        if cls:
            return cls

    cls = _str_or_none(el.get("ifc_class"))
    if cls:
        return cls

    params = el.get("parameters")
    if isinstance(params, dict):
        bip_cls = _extract_bip_ifc_class(params)
        if bip_cls:
            return bip_cls

    kind = str(el.get("kind") or "").strip().lower()
    if kind == "wall":
        return "IfcCurtainWall" if el.get("curtain") else "IfcWall"
    if kind in KIND_TO_IFC_CLASS:
        return KIND_TO_IFC_CLASS[kind]

    # family_instance / component_family / direct_shape: consult family_definition & category
    fref = el.get("family_ref") or el.get("family_id")
    fdef = family_defs.get(str(fref)) if fref else None
    if isinstance(fdef, dict):
        fd_ext = fdef.get("extensions")
        fd_ifc = fd_ext.get("ifc") if isinstance(fd_ext, dict) else None
        if isinstance(fd_ifc, dict):
            cls = _str_or_none(fd_ifc.get("class"))
            if cls:
                return cls
        cls = _str_or_none(fdef.get("ifc_class"))
        if cls:
            return cls

    cat = _str_or_none(el.get("category"))
    if not cat and isinstance(fdef, dict):
        cat = _str_or_none(fdef.get("category"))
    if cat and cat in CATEGORY_TO_IFC_CLASS:
        return CATEGORY_TO_IFC_CLASS[cat]

    return "IfcBuildingElementProxy"


def _build_prop_maps(
    *layers: dict[str, Any] | None,
) -> tuple[
    dict[tuple[str, str], Any],
    dict[str, Any],
    dict[str, list[tuple[str | None, str, Any]]],
]:
    """Merge parameter dicts from lowest to highest precedence into prefixed & unprefixed maps."""
    prefixed: dict[tuple[str, str], Any] = {}
    unprefixed: dict[str, Any] = {}
    for layer in layers:
        if not isinstance(layer, dict):
            continue
        for k, v in layer.items():
            if not isinstance(k, str):
                continue
            if "." in k:
                pset, base = k.split(".", 1)
                if pset and base:
                    prefixed[(pset, base)] = v
                    continue
            unprefixed[k] = v

    by_base: dict[str, list[tuple[str | None, str, Any]]] = {}
    for (pset, base), v in prefixed.items():
        by_base.setdefault(base, []).append((pset, base, v))
    for base, v in unprefixed.items():
        by_base.setdefault(base, []).append((None, base, v))
    return prefixed, unprefixed, by_base


@dataclass
class ElementRecord:
    sync_key: str
    raw: dict[str, Any] | None
    kind: str
    ifc_class: str
    ifc_class_upper: str
    predefined_type: str | None
    object_type: str | None
    attrs: dict[str, Any]
    material: str | None
    prefixed_props: dict[tuple[str, str], Any]
    unprefixed_props: dict[str, Any]
    by_base: dict[str, list[tuple[str | None, str, Any]]]
    length_unit: str | None = None  # unit of bare length values; None for IFC imports, which keep the values of the file

    def lookup_properties(
        self,
        pset_constraint: ValueConstraint | None,
        name_constraint: ValueConstraint | None,
    ) -> tuple[list[tuple[str | None, str, Any]], list[str]]:
        """Return (matching_entries, wrong_pset_names_seen)."""
        if name_constraint is None:
            return [], []

        if name_constraint.simple_value is not None:
            candidates = self.by_base.get(name_constraint.simple_value, ())
        else:
            candidates = []
            for base, entries in self.by_base.items():
                if name_constraint.matches(base):
                    candidates.extend(entries)

        matched_prefixed: list[tuple[str | None, str, Any]] = []
        matched_unprefixed: list[tuple[str | None, str, Any]] = []
        wrong_psets: list[str] = []

        for pset, base, val in candidates:
            if pset is not None:
                if pset_constraint is None or pset_constraint.matches(pset):
                    matched_prefixed.append((pset, base, val))
                else:
                    wrong_psets.append(pset)
            else:
                matched_unprefixed.append((None, base, val))

        if matched_prefixed:
            return matched_prefixed, wrong_psets
        return matched_unprefixed, wrong_psets


@dataclass
class ModelIndex:
    records: list[ElementRecord]
    by_class_upper: dict[str, list[ElementRecord]]
    has_project_info: bool
    curtain_wall_count: int
    unchecked_curtain_mullion_walls: int
    unchecked_curtain_panel_walls: int
    is_ifc_import: bool
    has_storey_refs: bool


def _build_element_record(
    el: dict[str, Any],
    family_defs: dict[str, dict[str, Any]],
) -> ElementRecord:
    ifc_class = resolve_element_ifc_class(el, family_defs)
    ifc_upper = ifc_class.upper()
    ext = el.get("extensions")
    ext_ifc = ext.get("ifc") if isinstance(ext, dict) else None
    if not isinstance(ext_ifc, dict):
        ext_ifc = {}

    params = el.get("parameters") if isinstance(el.get("parameters"), dict) else {}
    type_params = el.get("type_parameters") if isinstance(el.get("type_parameters"), dict) else {}
    psets = ext_ifc.get("psets") if isinstance(ext_ifc.get("psets"), dict) else {}
    quantities = ext_ifc.get("quantities") if isinstance(ext_ifc.get("quantities"), dict) else {}

    prefixed, unprefixed, by_base = _build_prop_maps(type_params, quantities, psets, params)

    predefined = (
        _str_or_none(ext_ifc.get("predefined_type"))
        or _str_or_none(params.get("PredefinedType"))
        or _str_or_none(el.get("predefined_type"))
    )
    obj_type = (
        _str_or_none(ext_ifc.get("object_type"))
        or _str_or_none(params.get("ObjectType"))
        or _str_or_none(el.get("type_name"))
    )

    # For IfcSpace imported by bimmux-import, IFC Name is stored in space_number and LongName in long_name.
    ifc_name = _str_or_none(ext_ifc.get("space_number")) if ifc_upper == "IFCSPACE" else None
    if ifc_name is None:
        ifc_name = _str_or_none(el.get("name"))

    long_name = _str_or_none(ext_ifc.get("long_name")) or _str_or_none(params.get("LongName"))
    if long_name is None and ifc_upper in ("IFCSPACE", "IFCBUILDINGSTOREY"):
        long_name = _str_or_none(el.get("name"))

    desc = (
        _str_or_none(el.get("description"))
        or _str_or_none(ext_ifc.get("description"))
        or _str_or_none(params.get("Description"))
    )
    tag = (
        _str_or_none(ext_ifc.get("tag"))
        or _str_or_none(el.get("tag"))
        or _str_or_none(params.get("Tag"))
    )
    global_id = _str_or_none(ext_ifc.get("global_id")) or _str_or_none(el.get("ifc_guid"))

    attrs: dict[str, Any] = {
        "Name": ifc_name,
        "LongName": long_name,
        "Description": desc,
        "ObjectType": obj_type,
        "Tag": tag,
        "GlobalId": global_id,
        "PredefinedType": predefined,
        "Elevation": el.get("elevation"),
    }

    material = _str_or_none(el.get("material"))

    return ElementRecord(
        sync_key=str(el.get("sync_key") or ""),
        raw=el,
        kind=str(el.get("kind") or "").lower(),
        ifc_class=ifc_class,
        ifc_class_upper=ifc_upper,
        predefined_type=predefined,
        object_type=obj_type,
        attrs=attrs,
        material=material,
        prefixed_props=prefixed,
        unprefixed_props=unprefixed,
        by_base=by_base,
    )


def _build_project_info_records(
    doc: dict[str, Any],
    existing_classes: set[str],
) -> tuple[list[ElementRecord], bool]:
    pinfo = doc.get("project_info")
    if not isinstance(pinfo, dict):
        return [], False

    base_params = pinfo.get("parameters") if isinstance(pinfo.get("parameters"), dict) else None
    has_any_section = any(isinstance(pinfo.get(k), dict) for k in ("project", "site", "building"))
    if base_params is None and not has_any_section:
        return [], False

    records: list[ElementRecord] = []
    for cls_name, section_key in (
        ("IfcProject", "project"),
        ("IfcSite", "site"),
        ("IfcBuilding", "building"),
    ):
        cls_upper = cls_name.upper()
        if cls_upper in existing_classes:
            continue
        sec = pinfo.get(section_key) if isinstance(pinfo.get(section_key), dict) else {}
        sec_params = sec.get("parameters") if isinstance(sec.get("parameters"), dict) else None
        if base_params is None and sec_params is None:
            continue

        prefixed, unprefixed, by_base = _build_prop_maps(base_params, sec_params)
        name_val = _str_or_none(sec.get("name")) or _str_or_none(pinfo.get("name"))
        desc_val = _str_or_none(sec.get("description")) or _str_or_none(pinfo.get("description"))
        gid_val = _str_or_none(sec.get("global_id")) or _str_or_none(sec.get("ifc_guid")) or _str_or_none(pinfo.get("global_id"))
        attrs = {
            "Name": name_val,
            "LongName": _str_or_none(sec.get("long_name")) or name_val,
            "Description": desc_val,
            "ObjectType": _str_or_none(sec.get("object_type")),
            "Tag": _str_or_none(sec.get("tag")),
            "GlobalId": gid_val,
            "PredefinedType": _str_or_none(sec.get("predefined_type")),
            "Elevation": None,
        }
        records.append(
            ElementRecord(
                sync_key=f"project_info/{section_key}",
                raw=None,
                kind=section_key,
                ifc_class=cls_name,
                ifc_class_upper=cls_upper,
                predefined_type=attrs["PredefinedType"],
                object_type=attrs["ObjectType"],
                attrs=attrs,
                material=None,
                prefixed_props=prefixed,
                unprefixed_props=unprefixed,
                by_base=by_base,
            )
        )
    return records, bool(records)


def _effective_curtain_panel_params(
    cw: dict[str, Any],
    panel_type: str | None,
) -> dict[str, Any]:
    effective: dict[str, Any] = {}
    common = cw.get("panel_parameters")
    if isinstance(common, dict):
        effective.update(common)
    by_type = cw.get("panel_parameters_by_type")
    if isinstance(by_type, dict) and panel_type:
        trimmed = panel_type.strip()
        overlay = by_type.get(trimmed)
        if not isinstance(overlay, dict):
            low = trimmed.lower()
            for k, v in by_type.items():
                if isinstance(k, str) and k.strip().lower() == low and isinstance(v, dict):
                    overlay = v
                    break
        if isinstance(overlay, dict):
            effective.update(overlay)
    return effective


def _curtain_wall_part_presence(
    cw: dict[str, Any],
    st_cw: dict[str, Any] | None,
    occupied_cells: set[tuple[int, int]],
) -> tuple[bool | None, bool | None, list[str] | None]:
    """Determine (has_mullions, has_panels, known_panel_types) for a curtain wall.

    Returns True when the IR indicates at least one part, False when it proves zero parts,
    and None when the IR does not contain enough information to tell.
    When panel types occurring in the wall are known from the IR, ``known_panel_types`` lists them.
    """
    cols_raw = cw.get("columns")
    rows_raw = cw.get("rows")
    cols = len(cols_raw) if isinstance(cols_raw, list) and len(cols_raw) > 0 else 1
    rows = len(rows_raw) if isinstance(rows_raw, list) and len(rows_raw) > 0 else 1

    has_mullions: bool | None
    if isinstance(cw.get("mullion_parameters"), dict):
        has_mullions = True
    elif isinstance(st_cw, dict):
        st_mullions = st_cw.get("mullions")
        if not isinstance(st_mullions, dict):
            has_mullions = False
        else:
            edges: set[tuple[str, int, int]] = set()
            for i in range(cols + 1):
                slot = "left" if i == 0 else ("right" if i == cols else "vertical")
                if _str_or_none(st_mullions.get(slot)):
                    for r in range(rows):
                        edges.add(("v", i, r))
            for j in range(rows + 1):
                slot = "bottom" if j == 0 else ("top" if j == rows else "horizontal")
                if _str_or_none(st_mullions.get(slot)):
                    for c in range(cols):
                        edges.add(("h", j, c))
            for rem in cw.get("remove_mullions") or []:
                if not isinstance(rem, dict):
                    continue
                try:
                    c = int(rem["column"])
                    r = int(rem["row"])
                except (KeyError, TypeError, ValueError):
                    continue
                side = str(rem.get("side") or "").strip().lower()
                if side == "left":
                    edges.discard(("v", c, r))
                elif side == "right":
                    edges.discard(("v", c + 1, r))
                elif side == "bottom":
                    edges.discard(("h", r, c))
                elif side == "top":
                    edges.discard(("h", r + 1, c))
            has_mullions = len(edges) > 0
    else:
        has_mullions = None

    valid_occupied = {(c, r) for (c, r) in occupied_cells if 0 <= c < cols and 0 <= r < rows}
    free_cells = cols * rows - len(valid_occupied)

    override_by_cell: dict[tuple[int, int], str] = {}
    for p in cw.get("panels") or []:
        if not isinstance(p, dict):
            continue
        ptype = _str_or_none(p.get("type"))
        if not ptype:
            continue
        try:
            pc, pr = int(p["column"]), int(p["row"])
        except (KeyError, TypeError, ValueError):
            continue
        if 0 <= pc < cols and 0 <= pr < rows and (pc, pr) not in valid_occupied:
            override_by_cell[(pc, pr)] = ptype

    pbt_raw = cw.get("panel_parameters_by_type")
    pbt_types = (
        [k.strip() for k in pbt_raw.keys() if isinstance(k, str) and k.strip()]
        if isinstance(pbt_raw, dict)
        else []
    )
    has_panel_params_obj = isinstance(cw.get("panel_parameters"), dict)

    has_panels: bool | None
    known_panel_types: list[str] | None = None

    if isinstance(st_cw, dict):
        types_set: set[str] = set(override_by_cell.values())
        default_cells = free_cells - len(override_by_cell)
        default_panel = _str_or_none(st_cw.get("panel"))
        if default_cells > 0 and default_panel:
            types_set.add(default_panel)
        if types_set:
            has_panels = True
            known_panel_types = sorted(types_set)
        elif pbt_types:
            has_panels = True
            known_panel_types = sorted(set(pbt_types))
        elif has_panel_params_obj:
            has_panels = True
        else:
            has_panels = False
    elif free_cells > 0 and len(override_by_cell) == free_cells:
        has_panels = True
        known_panel_types = sorted(set(override_by_cell.values()))
    elif pbt_types:
        has_panels = True
        known_panel_types = sorted(set(override_by_cell.values()) | set(pbt_types))
    elif has_panel_params_obj or len(override_by_cell) > 0:
        has_panels = True
    elif free_cells <= 0:
        has_panels = False
    else:
        has_panels = None

    return has_mullions, has_panels, known_panel_types


def _build_virtual_curtain_part_record(
    wall_el: dict[str, Any],
    wall_sync_key: str,
    part_suffix: str,
    ifc_class: str,
    part_params: dict[str, Any] | None,
    *,
    object_type: str | None = None,
) -> ElementRecord:
    prefixed, unprefixed, by_base = _build_prop_maps(part_params)
    attrs: dict[str, Any] = {
        "Name": None,
        "LongName": None,
        "Description": None,
        "ObjectType": object_type,
        "Tag": None,
        "GlobalId": None,
        "PredefinedType": None,
        "Elevation": None,
    }
    return ElementRecord(
        sync_key=f"{wall_sync_key}#{part_suffix}",
        raw=wall_el,
        kind=f"curtain_{part_suffix.split('/', 1)[0]}",
        ifc_class=ifc_class,
        ifc_class_upper=ifc_class.upper(),
        predefined_type=None,
        object_type=object_type,
        attrs=attrs,
        material=None,
        prefixed_props=prefixed,
        unprefixed_props=unprefixed,
        by_base=by_base,
    )


def build_model_index(doc: dict[str, Any]) -> ModelIndex:
    family_defs: dict[str, dict[str, Any]] = {}
    for fd in doc.get("family_definitions") or []:
        if not isinstance(fd, dict):
            continue
        fkey = fd.get("key") or fd.get("id")
        if fkey:
            family_defs[str(fkey)] = fd

    curtain_wall_types: dict[str, dict[str, Any]] = {}
    for st in doc.get("system_types") or []:
        if not isinstance(st, dict):
            continue
        if str(st.get("kind") or "").strip().lower() != "wall":
            continue
        st_name = _str_or_none(st.get("name"))
        st_cw = st.get("curtain")
        if st_name and isinstance(st_cw, dict):
            curtain_wall_types[st_name.lower()] = st_cw

    insert_cells_by_wall: dict[str, set[tuple[int, int]]] = {}
    for el in doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        host_key = _str_or_none(el.get("host_sync_key"))
        cell = el.get("cell")
        if host_key and isinstance(cell, dict):
            try:
                c, r = int(cell["column"]), int(cell["row"])
            except (KeyError, TypeError, ValueError):
                continue
            if c >= 0 and r >= 0:
                insert_cells_by_wall.setdefault(host_key, set()).add((c, r))

    records: list[ElementRecord] = []
    by_class_upper: dict[str, list[ElementRecord]] = {}
    curtain_wall_count = 0
    unchecked_curtain_mullion_walls = 0
    unchecked_curtain_panel_walls = 0
    has_storey_refs = False

    for el in doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        if el.get("level") or (
            isinstance(el.get("extensions"), dict)
            and isinstance(el["extensions"].get("ifc"), dict)
            and el["extensions"]["ifc"].get("storey")
        ):
            has_storey_refs = True
        rec = _build_element_record(el, family_defs)
        records.append(rec)
        by_class_upper.setdefault(rec.ifc_class_upper, []).append(rec)

        cw = el.get("curtain")
        if str(el.get("kind") or "").lower() == "wall" and isinstance(cw, dict):
            curtain_wall_count += 1
            wall_sk = str(el.get("sync_key") or "")
            type_name = _str_or_none(el.get("type_name"))
            st_cw = curtain_wall_types.get(type_name.lower()) if type_name else None
            occupied = insert_cells_by_wall.get(wall_sk, set())
            has_mullions, has_panels, known_panel_types = _curtain_wall_part_presence(cw, st_cw, occupied)

            if has_mullions is True:
                mp = cw.get("mullion_parameters") if isinstance(cw.get("mullion_parameters"), dict) else {}
                mrec = _build_virtual_curtain_part_record(el, wall_sk, "mullions", "IfcMember", mp)
                records.append(mrec)
                by_class_upper.setdefault(mrec.ifc_class_upper, []).append(mrec)
            elif has_mullions is None:
                unchecked_curtain_mullion_walls += 1

            if has_panels is True:
                if known_panel_types:
                    for ptype in known_panel_types:
                        eff = _effective_curtain_panel_params(cw, ptype)
                        prec = _build_virtual_curtain_part_record(
                            el, wall_sk, f"panels/{ptype}", "IfcPlate", eff, object_type=ptype
                        )
                        records.append(prec)
                        by_class_upper.setdefault(prec.ifc_class_upper, []).append(prec)
                else:
                    pp = cw.get("panel_parameters") if isinstance(cw.get("panel_parameters"), dict) else {}
                    prec = _build_virtual_curtain_part_record(el, wall_sk, "panels", "IfcPlate", pp)
                    records.append(prec)
                    by_class_upper.setdefault(prec.ifc_class_upper, []).append(prec)
            elif has_panels is None:
                unchecked_curtain_panel_walls += 1

    pinfo_records, has_pinfo = _build_project_info_records(doc, set(by_class_upper.keys()))
    for rec in pinfo_records:
        records.append(rec)
        by_class_upper.setdefault(rec.ifc_class_upper, []).append(rec)

    source = doc.get("source") if isinstance(doc.get("source"), dict) else {}
    tool = str(source.get("tool") or "").lower()
    is_ifc_import = "bimmux-import" in tool or "ifc" in tool
    if not is_ifc_import:
        for rec in records:
            rec.length_unit = str(doc.get("units") or "mm").strip().lower()

    return ModelIndex(
        records=records,
        by_class_upper=by_class_upper,
        has_project_info=has_pinfo,
        curtain_wall_count=curtain_wall_count,
        unchecked_curtain_mullion_walls=unchecked_curtain_mullion_walls,
        unchecked_curtain_panel_walls=unchecked_curtain_panel_walls,
        is_ifc_import=is_ifc_import,
        has_storey_refs=has_storey_refs,
    )


# ---------------------------------------------------------------------------
# Facet & Specification Evaluation
# ---------------------------------------------------------------------------


def _eval_entity_match(rec: ElementRecord, facet: Facet) -> tuple[bool, str | None]:
    if facet.entity_name is not None:
        if not facet.entity_name.matches(rec.ifc_class_upper, case_insensitive=True):
            return False, f"entity class {rec.ifc_class} != {facet.entity_name.describe()}"
    if facet.predefined_type is not None:
        pt = rec.predefined_type
        if pt is None:
            return False, f"missing PredefinedType (expected {facet.predefined_type.describe()})"
        matched = facet.predefined_type.matches(pt, case_insensitive=True)
        if not matched and pt.upper() == "USERDEFINED" and rec.object_type is not None:
            matched = facet.predefined_type.matches(rec.object_type, case_insensitive=True)
        if not matched:
            return False, f"PredefinedType={pt!r} does not match {facet.predefined_type.describe()}"
    return True, None


def _eval_facet(rec: ElementRecord, facet: Facet, *, for_requirement: bool) -> tuple[str, str | None]:
    """Evaluate a single facet against an element.

    Returns (outcome, detail) where outcome is 'pass', 'fail', or 'not_checked'.
    """
    card = facet.cardinality if for_requirement else "required"

    if facet.kind == "partOf":
        return "not_checked", "partOf facet is not checked in IR"
    if facet.kind == "classification":
        return "not_checked", "classification facet is not checked in IR"
    if facet.kind == "unknown":
        return "not_checked", f"unsupported IDS facet <{facet.raw_tag}> is not checked"

    if facet.kind == "entity":
        matched, reason = _eval_entity_match(rec, facet)
        if card == "prohibited":
            return ("fail", f"prohibited entity {rec.ifc_class}") if matched else ("pass", None)
        if card == "optional":
            return ("pass", None)
        return ("pass", None) if matched else ("fail", reason)

    if facet.kind == "material":
        if rec.material is None:
            return "not_checked", "material not present on IR element"
        matched = facet.value is None or facet.value.matches(rec.material)
        if card == "prohibited":
            if matched:
                return "fail", f"prohibited material {rec.material!r}"
            return "pass", None
        if matched:
            return "pass", None
        exp = facet.value.describe() if facet.value else "non-empty"
        return "fail", f"material={rec.material!r} (expected {exp})"

    if facet.kind == "attribute":
        if facet.attr_name is None:
            return "not_checked", "attribute facet without name"
        if facet.attr_name.simple_value is not None:
            aname = facet.attr_name.simple_value
            if aname not in SUPPORTED_ATTRIBUTES:
                return "not_checked", f"attribute {aname!r} is not stored in IR"
            val = rec.attrs.get(aname)
            present = not _is_empty_value(val)
            if card == "prohibited":
                if not present:
                    return "pass", None
                if facet.value is None or facet.value.matches(val):
                    return "fail", f"prohibited attribute {aname}={val!r}"
                return "pass", None
            if not present:
                if card == "optional":
                    return "pass", None
                return "fail", f"missing attribute {aname}"
            if facet.value is not None and not facet.value.matches(val):
                return "fail", f"wrong attribute {aname}={val!r} (expected {facet.value.describe()})"
            return "pass", None
        # Restriction on attribute name: evaluate across supported attributes.
        matched_attrs = [a for a in SUPPORTED_ATTRIBUTES if facet.attr_name.matches(a)]
        if not matched_attrs:
            return "not_checked", f"attribute matching {facet.attr_name.describe()} is not stored in IR"
        any_present = False
        any_match = False
        for aname in matched_attrs:
            val = rec.attrs.get(aname)
            if not _is_empty_value(val):
                any_present = True
                if facet.value is None or facet.value.matches(val):
                    any_match = True
        if card == "prohibited":
            return ("fail", f"prohibited attribute matching {facet.attr_name.describe()}") if any_match else ("pass", None)
        if not any_present:
            return ("pass", None) if card == "optional" else ("fail", f"missing attribute {facet.attr_name.describe()}")
        return ("pass", None) if any_match else ("fail", f"attribute {facet.attr_name.describe()} value mismatch")

    if facet.kind == "property":
        pset_label = facet.property_set.simple_value if (facet.property_set and facet.property_set.simple_value) else (
            facet.property_set.describe() if facet.property_set else "*"
        )
        base_label = facet.base_name.simple_value if (facet.base_name and facet.base_name.simple_value) else (
            facet.base_name.describe() if facet.base_name else "*"
        )
        prop_label = f"{pset_label}.{base_label}"

        matches, wrong_psets = rec.lookup_properties(facet.property_set, facet.base_name)
        non_empty = [(p, b, v) for (p, b, v) in matches if not _is_empty_value(v)]

        if card == "prohibited":
            if not non_empty:
                return "pass", None
            if facet.value is None:
                return "fail", f"prohibited property {prop_label} is present"
            unit_unknown = False
            for _, _, v in non_empty:
                cmp_val, unit_known, mismatch = _comparable_value(v, facet.data_type, rec.length_unit)
                if mismatch is not None or not _value_matches_datatype(cmp_val, facet.datatype_kind):
                    continue
                if not unit_known:
                    unit_unknown = True
                elif facet.value.matches(cmp_val, datatype_kind=facet.datatype_kind):
                    return "fail", f"prohibited property {prop_label}={v!r}"
            if unit_unknown:
                return "not_checked", f"unit of {prop_label} cannot be compared with the IDS value"
            return "pass", None

        if not non_empty:
            if card == "optional":
                return "pass", None
            if wrong_psets:
                sets_txt = ", ".join(sorted(set(wrong_psets)))
                return "fail", f"missing {prop_label} (found only in {sets_txt})"
            if matches:
                return "fail", f"empty {prop_label}"
            return "fail", f"missing {prop_label}"

        # At least one matching property exists; check datatype and value constraint.
        dt_errors: list[str] = []
        val_errors: list[str] = []
        unit_unknown = False
        for _, _, v in non_empty:
            cmp_val, unit_known, mismatch = _comparable_value(v, facet.data_type, rec.length_unit)
            if mismatch is not None:
                dt_errors.append(f"wrong type {prop_label}={v!r} ({mismatch})")
                continue
            if not _value_matches_datatype(cmp_val, facet.datatype_kind):
                dt_errors.append(
                    f"wrong type {prop_label}={v!r} ({type(v).__name__}, expected {facet.datatype_kind}/{facet.data_type})"
                )
                continue
            if facet.value is not None and not unit_known:
                unit_unknown = True
                continue
            if facet.value is not None and not facet.value.matches(cmp_val, datatype_kind=facet.datatype_kind):
                val_errors.append(f"wrong {prop_label}={v!r} (expected {facet.value.describe()})")
                continue
            return "pass", None

        if unit_unknown:
            return "not_checked", f"unit of {prop_label} cannot be compared with the IDS value"
        if val_errors:
            return "fail", val_errors[0]
        return "fail", dt_errors[0]

    return "not_checked", f"unhandled facet kind {facet.kind}"


def _candidate_records_for_spec(spec: Specification, index: ModelIndex) -> list[ElementRecord]:
    entity_facets = [f for f in spec.applicability if f.kind == "entity" and f.entity_name is not None]
    if not entity_facets:
        return index.records

    # Narrow candidates using the first entity facet's exact name / enum / restriction.
    ef = entity_facets[0]
    ec = ef.entity_name
    assert ec is not None
    if ec.simple_value is not None:
        return index.by_class_upper.get(ec.simple_value.upper(), [])
    if ec.enumerations:
        out: list[ElementRecord] = []
        for cls_up in ec.enum_upper_set:
            out.extend(index.by_class_upper.get(cls_up, ()))
        return out
    out = []
    for cls_up, recs in index.by_class_upper.items():
        if ec.matches(cls_up, case_insensitive=True):
            out.extend(recs)
    return out


def _uncheckable_entity_reason(spec: Specification, index: ModelIndex) -> str | None:
    """When 0 candidates match entity facets, determine whether IR cannot hold that entity."""
    entity_facets = [f for f in spec.applicability if f.kind == "entity" and f.entity_name is not None]
    if not entity_facets:
        return None

    targets: list[str] = []
    for ef in entity_facets:
        ec = ef.entity_name
        assert ec is not None
        if ec.simple_value is not None:
            targets.append(ec.simple_value.upper())
        elif ec.enumerations:
            targets.extend(e.upper() for e in ec.enumerations)
        else:
            # Pattern-based entity name: check if any native IR class matches
            if any(ec.matches(c, case_insensitive=True) for c in IR_NATIVE_IFC_CLASSES):
                return None
            return f"entity matching {ec.describe()} is not represented in Scene/BIM IR"

    if not targets:
        return None

    # If ANY target class already exists in the model, the entity IS representable here.
    if any(t in index.by_class_upper for t in targets):
        return None

    # Project / Site / Building without project_info.parameters
    if all(t in PROJECT_LEVEL_ENTITIES for t in targets) and not index.has_project_info:
        label = "/".join(targets)
        return f"IR has no project_info.parameters for {label}"

    # Curtain wall parts (IfcPlate / IfcMember) when IR cannot tell whether curtain walls have them
    if all(t in CURTAIN_PART_ENTITIES for t in targets):
        unchecked_m = index.unchecked_curtain_mullion_walls if "IFCMEMBER" in targets else 0
        unchecked_p = index.unchecked_curtain_panel_walls if "IFCPLATE" in targets else 0
        if unchecked_m > 0 or unchecked_p > 0:
            bits: list[str] = []
            if unchecked_m > 0:
                bits.append(f"mullions on {unchecked_m} curtain wall(s)")
            if unchecked_p > 0:
                bits.append(f"panels on {unchecked_p} curtain wall(s)")
            return "cannot tell from IR whether there are " + " or ".join(bits)
        if index.curtain_wall_count > 0:
            return None
        if not index.is_ifc_import:
            return f"{'/'.join(targets)} is only present when imported from IFC or tagged with extensions.ifc.class"

    # bimmux-import omits spatial/aggregate containers without own geometry
    if index.is_ifc_import:
        if targets == ["IFCBUILDINGSTOREY"] and index.has_storey_refs:
            return "IfcBuildingStorey not included in imported IR (pass --include-levels to bimmux import read)"
        if targets == ["IFCCURTAINWALL"] and (
            "IFCMEMBER" in index.by_class_upper or "IFCPLATE" in index.by_class_upper
        ):
            return "IfcCurtainWall container omitted by bimmux-import (parts imported as IfcMember/IfcPlate)"
        if targets == ["IFCSTAIR"] and "IFCSTAIRFLIGHT" in index.by_class_upper:
            return "IfcStair container omitted by bimmux-import (flights imported as IfcStairFlight)"

    # Any other entity outside IR's native IFC classes
    if not any(t in IR_NATIVE_IFC_CLASSES for t in targets):
        return f"entity {'/'.join(targets)} is not represented in Scene/BIM IR"

    return None


def evaluate_specification(
    spec: Specification,
    index: ModelIndex,
    element_failures: dict[int, list[tuple[str, list[str]]]],
) -> dict[str, Any]:
    candidates = _candidate_records_for_spec(spec, index)

    # Check if applicability contains inherently uncheckable facets (partOf, classification, unknown, unsupported attr)
    app_unchecked_reasons: list[str] = []
    for fac in spec.applicability:
        if fac.kind in ("partOf", "classification", "unknown"):
            app_unchecked_reasons.append(f"applicability uses {fac.raw_tag} (not checked in IR)")
        elif fac.kind == "attribute" and fac.attr_name and fac.attr_name.simple_value:
            if fac.attr_name.simple_value not in SUPPORTED_ATTRIBUTES:
                app_unchecked_reasons.append(
                    f"applicability attribute {fac.attr_name.simple_value!r} is not stored in IR"
                )

    if app_unchecked_reasons:
        return {
            "name": spec.name,
            "identifier": spec.identifier,
            "ifc_version": spec.ifc_version,
            "min_occurs": spec.min_occurs,
            "max_occurs": spec.max_occurs,
            "status": "not_checked",
            "applicable": 0,
            "passed": 0,
            "failed": 0,
            "not_checked": 0,
            "not_checked_reason": "; ".join(app_unchecked_reasons),
            "occurrence_error": None,
            "failures": [],
        }

    if not candidates:
        ent_reason = _uncheckable_entity_reason(spec, index)
        if ent_reason is not None:
            return {
                "name": spec.name,
                "identifier": spec.identifier,
                "ifc_version": spec.ifc_version,
                "min_occurs": spec.min_occurs,
                "max_occurs": spec.max_occurs,
                "status": "not_checked",
                "applicable": 0,
                "passed": 0,
                "failed": 0,
                "not_checked": 0,
                "not_checked_reason": ent_reason,
                "occurrence_error": None,
                "failures": [],
            }

    # Filter candidates through all applicability facets.
    applicable: list[ElementRecord] = []
    app_material_unchecked = 0
    for rec in candidates:
        matched = True
        had_unchecked = False
        for fac in spec.applicability:
            outcome, _ = _eval_facet(rec, fac, for_requirement=False)
            if outcome == "fail":
                matched = False
                break
            if outcome == "not_checked":
                had_unchecked = True
        if matched and had_unchecked:
            app_material_unchecked += 1
        elif matched:
            applicable.append(rec)

    if app_material_unchecked > 0 and not applicable:
        return {
            "name": spec.name,
            "identifier": spec.identifier,
            "ifc_version": spec.ifc_version,
            "min_occurs": spec.min_occurs,
            "max_occurs": spec.max_occurs,
            "status": "not_checked",
            "applicable": 0,
            "passed": 0,
            "failed": 0,
            "not_checked": app_material_unchecked,
            "not_checked_reason": "applicability material not present on IR elements",
            "occurrence_error": None,
            "failures": [],
        }

    # Prohibited specification: minOccurs=0, maxOccurs=0
    prohibited_spec = spec.min_occurs == 0 and spec.max_occurs == 0

    passed_c = 0
    failed_c = 0
    not_checked_c = app_material_unchecked
    failures: list[dict[str, Any]] = []
    req_unchecked_reasons: set[str] = set()
    if app_material_unchecked > 0:
        req_unchecked_reasons.add("applicability material not present on some IR elements")

    entity_facets = [f for f in spec.applicability if f.kind == "entity" and f.entity_name is not None]
    if entity_facets:
        if (
            index.unchecked_curtain_mullion_walls > 0
            and all(ef.entity_name.matches("IFCMEMBER", case_insensitive=True) for ef in entity_facets if ef.entity_name)
        ):
            not_checked_c += index.unchecked_curtain_mullion_walls
            req_unchecked_reasons.add(
                f"cannot tell from IR whether {index.unchecked_curtain_mullion_walls} curtain wall(s) have mullions"
            )
        if (
            index.unchecked_curtain_panel_walls > 0
            and all(ef.entity_name.matches("IFCPLATE", case_insensitive=True) for ef in entity_facets if ef.entity_name)
        ):
            not_checked_c += index.unchecked_curtain_panel_walls
            req_unchecked_reasons.add(
                f"cannot tell from IR whether {index.unchecked_curtain_panel_walls} curtain wall(s) have panels"
            )

    for rec in applicable:
        if prohibited_spec:
            failed_c += 1
            reasons = [f"element matches prohibited specification (maxOccurs=0)"]
            failures.append({"sync_key": rec.sync_key, "ifc_class": rec.ifc_class, "reasons": reasons})
            if rec.raw is not None:
                element_failures.setdefault(id(rec.raw), []).append((spec.name, reasons))
            continue

        el_fail_reasons: list[str] = []
        el_unchecked: list[str] = []
        for fac in spec.requirements:
            outcome, detail = _eval_facet(rec, fac, for_requirement=True)
            if outcome == "fail" and detail:
                el_fail_reasons.append(detail)
            elif outcome == "not_checked" and detail:
                el_unchecked.append(detail)
                req_unchecked_reasons.add(detail)

        if el_fail_reasons:
            failed_c += 1
            failures.append({"sync_key": rec.sync_key, "ifc_class": rec.ifc_class, "reasons": el_fail_reasons})
            if rec.raw is not None:
                element_failures.setdefault(id(rec.raw), []).append((spec.name, el_fail_reasons))
        elif el_unchecked:
            not_checked_c += 1
        else:
            passed_c += 1

    occ_error: str | None = None
    if prohibited_spec and len(applicable) > 0:
        occ_error = f"prohibited specification matched {len(applicable)} element(s) (maxOccurs=0)"
    elif len(applicable) < spec.min_occurs:
        occ_error = f"expected at least {spec.min_occurs} applicable element(s), found {len(applicable)}"
    elif spec.max_occurs is not None and len(applicable) > spec.max_occurs:
        occ_error = f"expected at most {spec.max_occurs} applicable element(s), found {len(applicable)}"

    if failed_c > 0 or occ_error is not None:
        status = "fail"
    elif not_checked_c > 0:
        status = "not_checked"
    else:
        status = "pass"

    return {
        "name": spec.name,
        "identifier": spec.identifier,
        "ifc_version": spec.ifc_version,
        "min_occurs": spec.min_occurs,
        "max_occurs": spec.max_occurs,
        "status": status,
        "applicable": len(applicable),
        "passed": passed_c,
        "failed": failed_c,
        "not_checked": not_checked_c,
        "not_checked_reason": "; ".join(sorted(req_unchecked_reasons)) if req_unchecked_reasons else None,
        "occurrence_error": occ_error,
        "failures": failures,
    }


# ---------------------------------------------------------------------------
# Constant Parameter Filling (`--set KEY=VALUE`)
# ---------------------------------------------------------------------------

_INT_RE = re.compile(r"^[+-]?(?:0|[1-9]\d*)$")
_FLOAT_RE = re.compile(r"^[+-]?(?:\d+\.\d+|\d+[eE][+-]?\d+|\d+\.\d+[eE][+-]?\d+)$")


def parse_set_arg(expr: str) -> tuple[str, Any]:
    if "=" not in expr:
        raise ValueError(f"invalid --set value {expr!r}: expected KEY=VALUE")
    key, raw_val = expr.split("=", 1)
    key = key.strip()
    if not key:
        raise ValueError(f"invalid --set value {expr!r}: empty key")
    low = raw_val.strip().lower()
    if low == "true":
        return key, True
    if low == "false":
        return key, False
    stripped = raw_val.strip()
    if _INT_RE.fullmatch(stripped):
        return key, int(stripped)
    if _FLOAT_RE.fullmatch(stripped):
        fv = float(stripped)
        if math.isfinite(fv):
            return key, fv
    return key, raw_val


def _has_existing_param(
    key: str,
    params: dict[str, Any],
    psets: dict[str, Any] | None = None,
) -> bool:
    if key in params and not _is_empty_value(params[key]):
        return True
    if psets and key in psets and not _is_empty_value(psets[key]):
        return True
    # If setting an unprefixed key, do not overwrite an existing prefixed key with same base name.
    if "." not in key:
        suffix = "." + key
        for src in (params, psets or {}):
            for k, v in src.items():
                if isinstance(k, str) and k.endswith(suffix) and not _is_empty_value(v):
                    return True
    return False


def apply_constant_sets(doc: dict[str, Any], assignments: list[tuple[str, Any]]) -> int:
    if not assignments:
        return 0
    filled = 0
    for el in doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        kind = str(el.get("kind") or "").lower()
        if kind in SET_SKIP_KINDS:
            continue
        params = el.get("parameters")
        if not isinstance(params, dict):
            params = {}
            el["parameters"] = params
        ext = el.get("extensions")
        ext_ifc = ext.get("ifc") if isinstance(ext, dict) else None
        psets = ext_ifc.get("psets") if isinstance(ext_ifc, dict) and isinstance(ext_ifc.get("psets"), dict) else None
        for key, val in assignments:
            if not _has_existing_param(key, params, psets):
                params[key] = val
                filled += 1

        curtain = el.get("curtain")
        if kind == "wall" and isinstance(curtain, dict):
            m_params = curtain.get("mullion_parameters")
            if isinstance(m_params, dict):
                for key, val in assignments:
                    if not _has_existing_param(key, m_params):
                        m_params[key] = val
                        filled += 1
            p_params = curtain.get("panel_parameters")
            if isinstance(p_params, dict):
                for key, val in assignments:
                    if not _has_existing_param(key, p_params):
                        p_params[key] = val
                        filled += 1
            p_by_type = curtain.get("panel_parameters_by_type")
            if isinstance(p_by_type, dict):
                common_p = p_params if isinstance(p_params, dict) else {}
                for type_params in p_by_type.values():
                    if not isinstance(type_params, dict):
                        continue
                    for key, val in assignments:
                        if not _has_existing_param(key, common_p) and not _has_existing_param(key, type_params):
                            type_params[key] = val
                            filled += 1

    pinfo = doc.get("project_info")
    if isinstance(pinfo, dict) and isinstance(pinfo.get("parameters"), dict):
        pparams = pinfo["parameters"]
        for key, val in assignments:
            if not _has_existing_param(key, pparams):
                pparams[key] = val
                filled += 1
    return filled


# ---------------------------------------------------------------------------
# Full Check Orchestration, Annotations, and Reporting
# ---------------------------------------------------------------------------


def check_ids(
    doc: dict[str, Any],
    ids_docs: list[IdsDocument],
    *,
    input_label: str = "-",
) -> dict[str, Any]:
    index = build_model_index(doc)
    element_failures: dict[int, list[tuple[str, list[str]]]] = {}

    ids_reports: list[dict[str, Any]] = []
    specs_pass = 0
    specs_fail = 0
    specs_not_checked = 0
    total_applicable = 0
    total_passed = 0
    total_failed = 0
    total_not_checked = 0

    for ids_doc in ids_docs:
        spec_reports: list[dict[str, Any]] = []
        for spec in ids_doc.specifications:
            srep = evaluate_specification(spec, index, element_failures)
            spec_reports.append(srep)
            if srep["status"] == "pass":
                specs_pass += 1
            elif srep["status"] == "fail":
                specs_fail += 1
            else:
                specs_not_checked += 1
            total_applicable += srep["applicable"]
            total_passed += srep["passed"]
            total_failed += srep["failed"]
            total_not_checked += srep["not_checked"]

        ids_reports.append(
            {
                "file": ids_doc.path.name,
                "path": str(ids_doc.path),
                "info": ids_doc.info,
                "specifications": spec_reports,
            }
        )

    # Annotate failed IR elements with exact missing/wrong properties.
    for el in doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        fails = element_failures.get(id(el))
        if not fails:
            continue
        spec_names: list[str] = []
        issues: list[str] = []
        for sname, reasons in fails:
            if sname not in spec_names:
                spec_names.append(sname)
            for r in reasons:
                issues.append(f"[{sname}] {r}")

        msg = f"IDS fail ({len(issues)} issue(s)): " + "; ".join(issues[:6])
        if len(issues) > 6:
            msg += f"; ... (+{len(issues) - 6} more)"

        anns = el.setdefault("annotations", [])
        if isinstance(anns, list):
            anns.append(
                {
                    "filter": "bimmux-agr",
                    "domain": "agr",
                    "status": "fail",
                    "message": msg,
                    "color_rgb": [220, 60, 60],
                    "metrics": {
                        "failed_specs_count": len(spec_names),
                        "failed_specs": "; ".join(spec_names),
                        "issues_count": len(issues),
                        "issues": "; ".join(issues),
                    },
                }
            )

    total_specs = specs_pass + specs_fail + specs_not_checked
    level = "error" if specs_fail > 0 else ("warn" if specs_not_checked > 0 else "info")
    diag_msg = (
        f"AGR IDS check ({len(ids_docs)} file(s), {total_specs} specs): "
        f"{specs_pass} pass, {specs_fail} fail, {specs_not_checked} not checked "
        f"(elements: {total_passed} passed, {total_failed} failed, {total_not_checked} not checked)."
    )

    diags = doc.setdefault("diagnostics", [])
    if isinstance(diags, list):
        diags.append(
            {
                "filter": "bimmux-agr",
                "level": level,
                "code": "AGR_IDS_SUMMARY",
                "message": diag_msg,
                "metrics": {
                    "ids_files": len(ids_docs),
                    "specifications_total": total_specs,
                    "specifications_pass": specs_pass,
                    "specifications_fail": specs_fail,
                    "specifications_not_checked": specs_not_checked,
                    "elements_applicable": total_applicable,
                    "elements_passed": total_passed,
                    "elements_failed": total_failed,
                    "elements_not_checked": total_not_checked,
                },
            }
        )

    return {
        "schema_version": "1.0",
        "input": input_label,
        "ok": specs_fail == 0,
        "summary": {
            "ids_files": len(ids_docs),
            "specifications_total": total_specs,
            "specifications_pass": specs_pass,
            "specifications_fail": specs_fail,
            "specifications_not_checked": specs_not_checked,
            "elements_applicable": total_applicable,
            "elements_passed": total_passed,
            "elements_failed": total_failed,
            "elements_not_checked": total_not_checked,
        },
        "ids_files": ids_reports,
    }


def format_stderr_report(report: dict[str, Any]) -> str:
    lines: list[str] = []
    for f_rep in report["ids_files"]:
        info = f_rep.get("info") or {}
        meta_bits = []
        if info.get("title"):
            meta_bits.append(f"title={info['title']!r}")
        if info.get("version"):
            meta_bits.append(f"version={info['version']}")
        if info.get("date"):
            meta_bits.append(f"date={info['date']}")
        meta_str = f" ({', '.join(meta_bits)})" if meta_bits else ""
        lines.append(f"[bimmux-agr] IDS: {f_rep['file']}{meta_str}")
        for sp in f_rep["specifications"]:
            tag = sp["status"].upper().replace("_", " ")
            extra = ""
            if sp.get("occurrence_error"):
                extra = f" | {sp['occurrence_error']}"
            elif sp.get("not_checked_reason"):
                extra = f" | {sp['not_checked_reason']}"
            lines.append(
                f"  [{tag:11s}] {sp['name']}: "
                f"applicable={sp['applicable']} passed={sp['passed']} "
                f"failed={sp['failed']} not_checked={sp['not_checked']}{extra}"
            )
    s = report["summary"]
    lines.append(
        f"[bimmux-agr] total specs={s['specifications_total']} "
        f"(pass={s['specifications_pass']} fail={s['specifications_fail']} "
        f"not_checked={s['specifications_not_checked']}) | "
        f"elements: applicable={s['elements_applicable']} passed={s['elements_passed']} "
        f"failed={s['elements_failed']} not_checked={s['elements_not_checked']}"
    )
    return "\n".join(lines) + "\n"


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="bimmux-agr",
        description="Optional buildingSMART IDS 1.0 parameter checker over Scene/BIM IR (stdlib-only).",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument(
        "--ids",
        action="append",
        default=[],
        metavar="FILE.ids",
        help="Official buildingSMART IDS 1.0 XML file to check against (repeatable; required)",
    )
    parser.add_argument("-o", "--out", help="Write annotated IR JSON to file instead of stdout")
    parser.add_argument("--report", help="Write structured IDS check JSON report to file")
    parser.add_argument(
        "--set",
        dest="sets",
        action="append",
        default=[],
        metavar="KEY=VALUE",
        help="Fill missing/empty parameter KEY with typed constant VALUE (number/boolean/text; repeatable)",
    )
    parser.add_argument(
        "--fail-on",
        choices=["none", "fail", "warn"],
        default="none",
        help="Exit with code 2 on failed specs ('fail') or failed/not-checked specs ('warn')",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    _configure_stdio()
    parser = build_parser()
    args = parser.parse_args(argv)

    if not args.ids:
        sys.stderr.write(
            "[bimmux-agr] error: --ids <file.ids> is required. "
            "Pass one or more official buildingSMART IDS 1.0 (.ids) files; "
            "bundled legacy AGR rules were removed because they are outdated.\n"
        )
        sys.stderr.flush()
        return 2

    try:
        assignments = [parse_set_arg(expr) for expr in args.sets]
    except ValueError as exc:
        sys.stderr.write(f"[bimmux-agr] error: {exc}\n")
        sys.stderr.flush()
        return 2

    ids_docs: list[IdsDocument] = []
    for ids_arg in args.ids:
        ids_path = Path(ids_arg)
        if not ids_path.is_file():
            sys.stderr.write(f"[bimmux-agr] error: IDS file not found: {ids_path}\n")
            sys.stderr.flush()
            return 2
        try:
            ids_docs.append(parse_ids_file(ids_path))
        except (ET.ParseError, ValueError) as exc:
            sys.stderr.write(f"[bimmux-agr] error parsing IDS file {ids_path}: {exc}\n")
            sys.stderr.flush()
            return 2

    if args.input == "-":
        raw = sys.stdin.read()
    else:
        in_path = Path(args.input)
        if not in_path.is_file():
            sys.stderr.write(f"[bimmux-agr] error: input IR file not found: {in_path}\n")
            sys.stderr.flush()
            return 2
        raw = in_path.read_text(encoding="utf-8")

    try:
        doc = json.loads(raw)
    except json.JSONDecodeError as exc:
        sys.stderr.write(f"[bimmux-agr] error: invalid JSON input: {exc}\n")
        sys.stderr.flush()
        return 2

    if assignments:
        apply_constant_sets(doc, assignments)

    report = check_ids(doc, ids_docs, input_label=args.input)
    sys.stderr.write(format_stderr_report(report))
    sys.stderr.flush()

    if args.report:
        rep_path = Path(args.report)
        rep_path.parent.mkdir(parents=True, exist_ok=True)
        rep_path.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    else:
        sys.stdout.write(json.dumps(doc, ensure_ascii=False) + "\n")
        sys.stdout.flush()

    s = report["summary"]
    if args.fail_on == "fail" and s["specifications_fail"] > 0:
        return 2
    if args.fail_on == "warn" and (s["specifications_fail"] > 0 or s["specifications_not_checked"] > 0):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
