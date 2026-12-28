//! Identity and sidecar persistence for BIMCraft <-> IR v0.4 drawings.
//!
//! - BIMCraft-born drawing objects use full-GUID deterministic keys:
//!   `bimcraft/<ir_kind>/<32 lowercase hex>`.
//! - Non-BIMCraft (e.g. Revit-originated) drawing keys are persisted in a sibling
//!   sidecar `<project>.bimc.bimmux.json` so subsequent `--base` round-trips update
//!   records in place without duplicates and preserve original sync keys on re-export.

use crate::bimcraft::deterministic_guid;
use bimmux_ir::errors::{CliError, EXIT_INTERNAL};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Sidecar schema version.
pub const SIDECAR_VERSION: u32 = 1;

/// One tracked drawing entry in `<project>.bimc.bimmux.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SidecarEntry {
    pub kind: String,
    pub bimc_guid: String,
    #[serde(default)]
    pub revit_unique_id: Vec<String>,
    #[serde(default)]
    pub frame: Option<Value>,
}

/// Sibling identity sidecar for drawing objects that BIMCraft cannot tag with `params`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrawingSidecar {
    pub version: u32,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub entries: BTreeMap<String, SidecarEntry>,
}

impl Default for DrawingSidecar {
    fn default() -> Self {
        Self {
            version: SIDECAR_VERSION,
            source_id: String::new(),
            entries: BTreeMap::new(),
        }
    }
}

impl DrawingSidecar {
    pub fn new(source_id: impl Into<String>) -> Self {
        Self {
            version: SIDECAR_VERSION,
            source_id: source_id.into(),
            entries: BTreeMap::new(),
        }
    }

    /// Find an existing sidecar entry whose `bimc_guid` matches `guid` (normalized) and optional `kind`.
    pub fn find_by_bimc_guid(&self, guid: &str, expected_kind: Option<&str>) -> Option<(&str, &SidecarEntry)> {
        let needle = normalize_guid_hex(guid);
        for (sk, entry) in &self.entries {
            if let Some(ek) = expected_kind {
                if entry.kind != ek {
                    continue;
                }
            }
            let same = match (&needle, normalize_guid_hex(&entry.bimc_guid)) {
                (Some(a), Some(b)) => a == &b,
                _ => entry.bimc_guid.eq_ignore_ascii_case(guid),
            };
            if same {
                return Some((sk.as_str(), entry));
            }
        }
        None
    }

    /// Find an entry by its `sync_key`.
    pub fn get_by_sync_key(&self, sync_key: &str) -> Option<&SidecarEntry> {
        self.entries.get(sync_key)
    }

    /// Find an entry by a Revit `UniqueId`.
    pub fn find_by_revit_uid(&self, revit_uid: &str) -> Option<(&str, &SidecarEntry)> {
        let uid = revit_uid.trim();
        if uid.is_empty() {
            return None;
        }
        self.entries
            .iter()
            .find(|(_, entry)| entry.revit_unique_id.iter().any(|u| u == uid))
            .map(|(k, e)| (k.as_str(), e))
    }

    pub fn upsert(
        &mut self,
        sync_key: String,
        kind: String,
        bimc_guid: String,
        revit_uid: Option<&str>,
        frame: Option<Value>,
    ) {
        let mut revit_unique_id = self
            .entries
            .get(&sync_key)
            .map(|e| e.revit_unique_id.clone())
            .unwrap_or_default();
        if let Some(uid) = revit_uid.map(str::trim).filter(|s| !s.is_empty()) {
            if !revit_unique_id.iter().any(|u| u == uid) {
                revit_unique_id.push(uid.to_string());
            }
        }
        self.entries.insert(
            sync_key,
            SidecarEntry {
                kind,
                bimc_guid,
                revit_unique_id,
                frame,
            },
        );
    }
}

/// Normalize a UUID string (with or without hyphens) to 32 lowercase ASCII hex digits.
pub fn normalize_guid_hex(raw: &str) -> Option<String> {
    let hex: String = raw
        .trim()
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex)
    } else {
        None
    }
}

/// Format 32 lowercase hex digits into canonical `8-4-4-4-12` UUID form.
pub fn format_uuid_from_hex(hex32: &str) -> Option<String> {
    if hex32.len() != 32 || !hex32.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let h = hex32.to_ascii_lowercase();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// Build the full-GUID BIMCraft drawing `sync_key`: `bimcraft/<ir_kind>/<32 lowercase hex>`.
///
/// Fails with `DRAWING_GUID_MISSING` if `raw_guid` is absent or not a valid 128-bit GUID.
pub fn bimcraft_drawing_key(
    ir_kind: &str,
    raw_guid: Option<&str>,
    context_label: &str,
) -> Result<String, CliError> {
    let Some(g) = raw_guid.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(CliError::validation(
            "DRAWING_GUID_MISSING",
            format!("BIMCraft drawing object ({context_label}) has no GUID."),
            "Re-save the project in BIMCraft so every drawing record has a 128-bit GUID.",
            Some(json!({ "kind": ir_kind, "object": context_label })),
        ));
    };
    let Some(hex32) = normalize_guid_hex(g) else {
        return Err(CliError::validation(
            "DRAWING_GUID_MISSING",
            format!("BIMCraft drawing object ({context_label}) has non-UUID guid '{g}'."),
            "Re-save the project in BIMCraft so every drawing record carries a valid 32-hex GUID.",
            Some(json!({ "kind": ir_kind, "object": context_label, "guid": g })),
        ));
    };
    Ok(format!("bimcraft/{ir_kind}/{hex32}"))
}

/// Resolve the export `sync_key` (and optional `revit.unique_id`) for a BIMCraft drawing record:
/// if a sidecar entry matches `raw_guid`, restore its original key; otherwise mint
/// `bimcraft/<ir_kind>/<32hex>`.
pub fn resolve_export_identity(
    ir_kind: &str,
    raw_guid: Option<&str>,
    context_label: &str,
    sidecar: Option<&DrawingSidecar>,
) -> Result<(String, Option<String>), CliError> {
    let bimc_key = bimcraft_drawing_key(ir_kind, raw_guid, context_label)?;
    if let (Some(sc), Some(g)) = (sidecar, raw_guid) {
        if let Some((orig_key, entry)) = sc.find_by_bimc_guid(g, Some(ir_kind)) {
            let uid = entry.revit_unique_id.first().cloned();
            return Ok((orig_key.to_string(), uid));
        }
    }
    Ok((bimc_key, None))
}

/// Parse a BIMCraft-originated drawing key `bimcraft/<ir_kind>/<32hex>` back into
/// `(ir_kind, canonical_uuid)`.
pub fn parse_bimcraft_drawing_key(sync_key: &str) -> Option<(&str, String)> {
    let rest = sync_key.strip_prefix("bimcraft/")?;
    let (kind, hex) = rest.split_once('/')?;
    if kind.is_empty() || hex.contains('/') {
        return None;
    }
    let uuid = format_uuid_from_hex(hex)?;
    Some((kind, uuid))
}

/// Deterministic BIMCraft UUID for a new drawing object derived from `(source.id, sync_key)`,
/// so even a lost sidecar never duplicates objects across repeated writes.
pub fn deterministic_drawing_guid(source_id: &str, sync_key: &str) -> String {
    let seed = if source_id.is_empty() {
        sync_key.to_string()
    } else {
        format!("{source_id}:{sync_key}")
    };
    deterministic_guid("drawing", &seed)
}

/// Path to the sibling sidecar `<project>.bimc.bimmux.json` next to `bimc_path`.
pub fn sidecar_path_for(bimc_path: &Path) -> PathBuf {
    let mut os: OsString = bimc_path.as_os_str().to_os_string();
    os.push(".bimmux.json");
    PathBuf::from(os)
}

/// Load `<bimc_path>.bimmux.json` if it exists; returns `Ok(None)` when absent.
pub fn load_sidecar(bimc_path: &Path) -> Result<Option<DrawingSidecar>, CliError> {
    let path = sidecar_path_for(bimc_path);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SIDECAR_READ_FAILED",
            format!("Failed reading drawing sidecar '{}': {e}", path.display()),
        )
        .with_hint("Check file permissions or remove the corrupted sidecar file.")
    })?;
    let parsed: DrawingSidecar = serde_json::from_str(&raw).map_err(|e| {
        CliError::validation(
            "INVALID_DRAWING_SIDECAR",
            format!("Invalid drawing sidecar JSON '{}': {e}", path.display()),
            "Repair or remove the .bimmux.json sidecar next to the .bimc project.",
            Some(json!({ "path": path.display().to_string() })),
        )
    })?;
    Ok(Some(parsed))
}

/// Atomically persist `<bimc_path>.bimmux.json` next to the written `.bimc` project.
pub fn save_sidecar_atomic(bimc_path: &Path, sidecar: &DrawingSidecar) -> Result<(), CliError> {
    let path = sidecar_path_for(bimc_path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let bytes = serde_json::to_vec_pretty(sidecar).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "SIDECAR_SERIALIZE_ERROR",
            format!("Failed serializing drawing sidecar '{}': {e}", path.display()),
        )
    })?;
    crate::atomic_file::replace_file(&path, |file| {
        file.write_all(&bytes).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "SIDECAR_WRITE_FAILED",
                format!("Failed writing drawing sidecar '{}': {e}", path.display()),
            )
        })
    })
}

/// Check if two GUID strings refer to the same 128-bit GUID (or match case-insensitively).
pub fn same_guid(a: &str, b: &str) -> bool {
    match (normalize_guid_hex(a), normalize_guid_hex(b)) {
        (Some(ha), Some(hb)) => ha == hb,
        _ => !a.is_empty() && a.eq_ignore_ascii_case(b),
    }
}
