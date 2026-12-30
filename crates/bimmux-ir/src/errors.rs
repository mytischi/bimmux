use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const EXIT_OK: u8 = 0;
pub const EXIT_INTERNAL: u8 = 1;
pub const EXIT_VALIDATION_OR_DIFF: u8 = 2;
pub const EXIT_UNREACHABLE: u8 = 3;
pub const EXIT_REVIT_API: u8 = 4;
pub const EXIT_PARTIAL: u8 = 5;

#[derive(Debug, Clone)]
pub struct CliErrorInner {
    pub exit_code: u8,
    pub code: String,
    pub message: String,
    pub hint: Option<String>,
    pub retryable: bool,
    pub context: Option<Value>,
    pub warnings: Vec<Value>,
    pub req_id: Option<String>,
    pub logged_by_daemon: bool,
}

#[derive(Debug, Clone)]
pub struct CliError(Box<CliErrorInner>);

impl std::ops::Deref for CliError {
    type Target = CliErrorInner;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for CliError {}

impl CliError {
    pub fn new(exit_code: u8, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self(Box::new(CliErrorInner {
            exit_code,
            code: code.into(),
            message: message.into(),
            hint: None,
            retryable: false,
            context: None,
            warnings: Vec::new(),
            req_id: None,
            logged_by_daemon: false,
        }))
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.0.hint = Some(hint.into());
        self
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.0.retryable = retryable;
        self
    }

    pub fn with_context(mut self, ctx: Value) -> Self {
        self.0.context = Some(ctx);
        self
    }

    pub fn unreachable(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self::new(EXIT_UNREACHABLE, code, message)
            .with_hint(hint)
            .with_retryable(true)
    }

    pub fn validation(
        code: impl Into<String>,
        message: impl Into<String>,
        hint: impl Into<String>,
        ctx: Option<Value>,
    ) -> Self {
        let mut e = Self::new(EXIT_VALIDATION_OR_DIFF, code, message)
            .with_hint(hint)
            .with_retryable(false);
        if let Some(c) = ctx {
            e.0.context = Some(c);
        }
        e
    }

    pub fn from_rpc(resp: &Value) -> Self {
        let err = resp.get("error");
        let code = err
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("REVIT_API_ERROR")
            .to_string();
        let message = err
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown daemon error")
            .to_string();
        let hint = err
            .and_then(|e| e.get("hint"))
            .and_then(Value::as_str)
            .map(|s| s.to_string());
        let retryable = err
            .and_then(|e| e.get("retryable"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let context = err.and_then(|e| e.get("context")).cloned();
        let warnings = resp
            .get("warnings")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let req_id = resp.get("id").and_then(Value::as_str).map(|s| s.to_string());

        let exit_code = match code.as_str() {
            "DAEMON_NOT_READY" | "REVIT_UI_TIMEOUT" | "REVIT_EVENT_REJECTED" => EXIT_UNREACHABLE,
            "INVALID_PARAMS"
            | "INVALID_REQUEST"
            | "INVALID_EXPORT_CONFIG"
            | "IFC_CONFIG_NOT_FOUND"
            | "IFC_CONFIG_UNREADABLE"
            | "IFC_CONFIG_INVALID"
            | "IFC_PSETS_NOT_FOUND"
            | "IFC_PSETS_UNREADABLE"
            | "IFC_PSETS_INVALID"
            | "SHORT_CURVE"
            | "UNCLOSED_LOOP"
            | "REVIT_LOSSY_BLOCKED"
            | "INVALID_FAMILY_POLICY" => EXIT_VALIDATION_OR_DIFF,
            _ => EXIT_REVIT_API,
        };

        Self(Box::new(CliErrorInner {
            exit_code,
            code,
            message,
            hint,
            retryable,
            context,
            warnings,
            req_id,
            logged_by_daemon: true,
        }))
    }

    pub fn to_json_envelope(&self) -> Value {
        let mut err_obj = serde_json::Map::new();
        err_obj.insert("code".into(), Value::String(self.code.clone()));
        err_obj.insert("message".into(), Value::String(self.message.clone()));
        err_obj.insert("retryable".into(), Value::Bool(self.retryable));
        if let Some(h) = &self.hint {
            err_obj.insert("hint".into(), Value::String(h.clone()));
        }
        if let Some(c) = &self.context {
            err_obj.insert("context".into(), c.clone());
        }

        let mut root = serde_json::Map::new();
        root.insert("ok".into(), Value::Bool(false));
        root.insert("exit_code".into(), Value::Number(self.exit_code.into()));
        if let Some(id) = &self.req_id {
            root.insert("req_id".into(), Value::String(id.clone()));
        }
        root.insert("error".into(), Value::Object(err_obj));
        if !self.warnings.is_empty() {
            root.insert("warnings".into(), Value::Array(self.warnings.clone()));
        }
        Value::Object(root)
    }

    pub fn format_human(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(&mut out, "error [{}]: {}", self.code, self.message);
        if let Some(h) = &self.hint {
            let _ = writeln!(&mut out, "  hint: {}", h);
        }
        if self.retryable {
            let _ = writeln!(&mut out, "  retryable: true");
        }
        if let Some(ctx) = &self.context {
            if let Some(ts) = ctx.get("timeout_status").and_then(Value::as_object) {
                let phase = ts.get("phase").and_then(Value::as_str).unwrap_or("unknown");
                let still_running = ts
                    .get("still_running_in_revit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let committed = ts
                    .get("committed_elements")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let in_flight = ts
                    .get("in_flight_elements")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let rolled_back = ts
                    .get("rolled_back")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let _ = writeln!(
                    &mut out,
                    "  timeout status: phase={}, still_running_in_revit={}, committed={}, in_flight={}, rolled_back={}",
                    phase, still_running, committed, in_flight, rolled_back
                );
            }
            if let Some(failures) = ctx.get("failures").and_then(Value::as_array) {
                if !failures.is_empty() {
                    let _ = writeln!(&mut out, "  revit failures ({}):", failures.len());
                    for f in failures.iter().take(20) {
                        let msg = f
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("(no message)");
                        let sev = f.get("severity").and_then(Value::as_str).unwrap_or("");
                        let fid = f.get("failure_id").and_then(Value::as_str).unwrap_or("");
                        let res_cap = f
                            .get("resolution_caption")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let ids: Vec<String> = f
                            .get("element_ids")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_i64().map(|n| n.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let sks: Vec<&str> = f
                            .get("sync_keys")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(Value::as_str).collect())
                            .unwrap_or_default();
                        let mut meta = Vec::new();
                        if !sev.is_empty() {
                            meta.push(format!("severity={}", sev));
                        }
                        if !fid.is_empty() {
                            meta.push(format!("failure_id={}", fid));
                        }
                        if !ids.is_empty() {
                            meta.push(format!("elements=[{}]", ids.join(",")));
                        }
                        if !sks.is_empty() {
                            meta.push(format!("sync_keys=[{}]", sks.join(",")));
                        }
                        if !res_cap.is_empty() {
                            meta.push(format!("resolution={}", res_cap));
                        }
                        if meta.is_empty() {
                            let _ = writeln!(&mut out, "    - {}", msg);
                        } else {
                            let _ = writeln!(&mut out, "    - {} ({})", msg, meta.join(", "));
                        }
                    }
                }
            }
            if let Some(le) = ctx.get("last_element").and_then(Value::as_object) {
                let sk = le.get("sync_key").and_then(Value::as_str).unwrap_or("");
                let kind = le.get("kind").and_then(Value::as_str).unwrap_or("");
                let idx = le.get("index").and_then(Value::as_u64);
                let total = le.get("total").and_then(Value::as_u64);
                if !sk.is_empty() || !kind.is_empty() {
                    let pos = match (idx, total) {
                        (Some(i), Some(t)) if t > 0 => format!(" ({}/{})", i.saturating_add(1), t),
                        (Some(i), _) => format!(" (index={})", i),
                        _ => String::new(),
                    };
                    let _ = writeln!(&mut out, "  last processed element: {} {}{}", kind, sk, pos);
                }
            }
            if let Some(culprits) = ctx.get("culprit_sync_keys").and_then(Value::as_array) {
                let keys: Vec<&str> = culprits.iter().filter_map(Value::as_str).collect();
                if !keys.is_empty() {
                    let probes = ctx
                        .get("bisect_probes")
                        .and_then(Value::as_u64)
                        .map(|p| format!(" ({} probes)", p))
                        .unwrap_or_default();
                    let _ = writeln!(
                        &mut out,
                        "  bisect culprits{}: {}",
                        probes,
                        keys.join(", ")
                    );
                }
            }
            if let Some(bisect_culprits) = ctx.get("bisect_culprits").and_then(Value::as_array) {
                for c in bisect_culprits.iter().take(20) {
                    let sk = c.get("sync_key").and_then(Value::as_str).unwrap_or("");
                    let msg = c.get("error_message").and_then(Value::as_str).unwrap_or("");
                    if !sk.is_empty() && !msg.is_empty() {
                        let _ = writeln!(&mut out, "    - {}: {}", sk, msg);
                    }
                }
            }
            if let Some(avail) = ctx.get("available").and_then(Value::as_array) {
                let items: Vec<String> = avail
                    .iter()
                    .take(10)
                    .map(|v| {
                        v.as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| v.to_string())
                    })
                    .collect();
                if !items.is_empty() {
                    let _ = writeln!(&mut out, "  available: {}", items.join(", "));
                }
            } else if let Some(targets) = ctx.get("targets").and_then(Value::as_array) {
                let _ = writeln!(&mut out, "  live targets:");
                for t in targets {
                    let _ = writeln!(
                        &mut out,
                        "    - Revit {} (pid:{}) doc={}",
                        t["revit_version"].as_str().unwrap_or("?"),
                        t["pid"].as_u64().unwrap_or(0),
                        t["active_document"].as_str().unwrap_or("(none)")
                    );
                }
            }
        }
        if !self.warnings.is_empty() {
            let _ = writeln!(&mut out, "  warnings ({}):", self.warnings.len());
            for w in self.warnings.iter().take(15) {
                let code = w["code"].as_str().unwrap_or("");
                let sk = w["sync_key"].as_str().unwrap_or("");
                let msg = w["message"].as_str().unwrap_or("");
                if !code.is_empty() {
                    let _ = writeln!(&mut out, "    [{}] {} {}", code, sk, msg);
                } else {
                    let _ = writeln!(&mut out, "    {} {}", sk, msg);
                }
            }
        }
        out
    }

    pub fn print_human(&self) {
        eprint!("{}", self.format_human());
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{:02x}", b);
    }
    hex
}

/// Deterministic RFC-4122 UUID derived from SHA-256 of `seed` (stable across re-runs for BCF tracking).
pub fn deterministic_uuid(seed: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&hasher.finalize()[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn bimmux_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("bimmux")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".bimmux")
    } else {
        std::env::temp_dir().join("bimmux")
    }
}

pub fn events_log_path() -> PathBuf {
    bimmux_data_dir().join("events.jsonl")
}

pub fn daemon_log_path() -> PathBuf {
    bimmux_data_dir().join("daemon.log")
}

pub fn record_cli_error(command_name: &str, err: &CliError) {
    if err.logged_by_daemon {
        return;
    }
    let path = events_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let rec = json!({
        "ts": format_unix_iso8601(ts_ms),
        "source": "cli",
        "pid": std::process::id(),
        "method": command_name,
        "ok": false,
        "exit_code": err.exit_code,
        "error_code": err.code,
        "error_message": err.message,
        "retryable": err.retryable,
        "hint": err.hint,
        "context": err.context
    });
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{}", rec);
    }
}

/// Simple UTC ISO-8601 formatter without extra chrono crate dependency.
pub fn format_unix_iso8601(epoch_ms: u128) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let millis = (epoch_ms % 1000) as u32;
    let days = secs.div_euclid(86400);
    let sec_of_day = secs.rem_euclid(86400);
    let hour = sec_of_day / 3600;
    let min = (sec_of_day % 3600) / 60;
    let sec = sec_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, min, sec, millis
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc120_cli_error_formats_rollback_failures_and_preserves_json() {
        let rpc_resp = json!({
            "id": "req-120",
            "ok": false,
            "error": {
                "code": "REVIT_TRANSACTION_ROLLED_BACK",
                "message": "Revit transaction RolledBack: Can't edit monitored level.",
                "retryable": false,
                "context": {
                    "transaction_status": "RolledBack",
                    "failures": [
                        {
                            "failure_id": "a1b2c3d4-0000-0000-0000-000000000001",
                            "message": "Can't edit monitored level.",
                            "element_ids": [314159],
                            "sync_keys": ["level/L2"]
                        }
                    ]
                }
            },
            "warnings": [
                {
                    "code": "MONITORED_LINK_ELEMENT",
                    "sync_key": "level/L2",
                    "message": "Level 'L2' is Copy/Monitored from a linked model."
                }
            ]
        });

        let err = CliError::from_rpc(&rpc_resp);
        let human = err.format_human();
        assert!(human.contains("Can't edit monitored level."), "human={}", human);
        assert!(human.contains("a1b2c3d4-0000-0000-0000-000000000001"), "human={}", human);
        assert!(human.contains("314159"), "human={}", human);
        assert!(human.contains("level/L2"), "human={}", human);
        assert!(human.contains("MONITORED_LINK_ELEMENT"), "human={}", human);

        let env = err.to_json_envelope();
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["code"], "REVIT_TRANSACTION_ROLLED_BACK");
        assert_eq!(env["error"]["context"]["failures"][0]["failure_id"], "a1b2c3d4-0000-0000-0000-000000000001");
        assert_eq!(env["error"]["context"]["failures"][0]["sync_keys"][0], "level/L2");
        assert_eq!(env["warnings"][0]["code"], "MONITORED_LINK_ELEMENT");
    }

    #[test]
    fn arc233_cli_error_formats_last_element_and_bisect_culprits() {
        let rpc_resp = json!({
            "id": "req-233",
            "ok": false,
            "error": {
                "code": "REVIT_TRANSACTION_ROLLED_BACK",
                "message": "Revit transaction RolledBack (no failure message emitted by Revit; last processed element: wall 'wall/W14' [14/22]); bisect culprits: [wall/W14]",
                "retryable": false,
                "context": {
                    "transaction_status": "RolledBack",
                    "failures": [
                        {
                            "severity": "error",
                            "failure_id": "22222222-3333-4444-5555-666666666666",
                            "message": "Highlighted walls overlap.",
                            "element_ids": [42001, 42002],
                            "sync_keys": ["wall/W14"],
                            "resolution_caption": "Delete Element(s)"
                        }
                    ],
                    "last_element": {
                        "sync_key": "wall/W14",
                        "kind": "wall",
                        "index": 13,
                        "total": 22
                    },
                    "culprit_sync_keys": ["wall/W14"],
                    "bisect_probes": 10,
                    "bisect_culprits": [
                        {
                            "sync_key": "wall/W14",
                            "kind": "wall",
                            "index": 13,
                            "error_message": "Revit transaction RolledBack: Highlighted walls overlap. [wall/W14]"
                        }
                    ]
                }
            }
        });

        let err = CliError::from_rpc(&rpc_resp);
        let human = err.format_human();
        assert!(human.contains("severity=error"), "human={}", human);
        assert!(human.contains("resolution=Delete Element(s)"), "human={}", human);
        assert!(human.contains("last processed element: wall wall/W14 (14/22)"), "human={}", human);
        assert!(human.contains("bisect culprits (10 probes): wall/W14"), "human={}", human);
        assert!(human.contains("Highlighted walls overlap."), "human={}", human);

        let env = err.to_json_envelope();
        assert_eq!(env["error"]["context"]["last_element"]["sync_key"], "wall/W14");
        assert_eq!(env["error"]["context"]["culprit_sync_keys"][0], "wall/W14");
    }
}
