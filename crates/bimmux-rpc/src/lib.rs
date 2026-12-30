//! Local Revit Named Pipe RPC transport, live instance discovery, and read-only model guards.

pub mod guards;
pub mod pipe;

pub use guards::{
    empty_guards_config, guards_file_path, is_doc_guarded, load_guards_config, lock_guard,
    save_guards_config, unlock_guard,
};
pub use pipe::{
    call_pipe, discover_instances, instances_dir, probe_targets, resolve_target, select_target,
    InstanceMeta, LiveTarget,
};

/// Wire protocol version spoken between the `bimmux` CLI and `Bimmux.RevitDaemon`.
pub const PROTOCOL_VERSION: u32 = 1;

/// Compatibility check result between the CLI's [`PROTOCOL_VERSION`] and a Revit daemon's reported
/// `protocol_version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolCheck {
    /// CLI and Revit daemon report matching protocol versions.
    Compatible,
    /// Revit daemon did not report `protocol_version` (older add-in build).
    Missing,
    /// CLI and Revit daemon report different protocol versions.
    Mismatch { cli: u32, daemon: u64 },
}

impl ProtocolCheck {
    /// Returns `true` only when CLI and daemon protocol versions match.
    pub fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible)
    }

    /// Returns a diagnostic severity label (`"ok"`, `"warn"`, or `"error"`).
    pub fn status_str(&self) -> &'static str {
        match self {
            Self::Compatible => "ok",
            Self::Missing => "warn",
            Self::Mismatch { .. } => "error",
        }
    }

    /// Returns the daemon's reported protocol version, if any.
    pub fn daemon_version(&self) -> Option<u64> {
        match self {
            Self::Compatible => Some(u64::from(PROTOCOL_VERSION)),
            Self::Missing => None,
            Self::Mismatch { daemon, .. } => Some(*daemon),
        }
    }

    /// Returns a clear human-readable status or remediation message.
    pub fn message(&self) -> String {
        match self {
            Self::Compatible => format!(
                "Protocol v{} compatible between CLI and Revit daemon.",
                PROTOCOL_VERSION
            ),
            Self::Missing => format!(
                "Revit daemon did not report protocol_version (CLI expects v{}). The Revit add-in appears older than this CLI; update via 'bimmux update' or reinstall with 'revit-daemon/install.ps1' and restart Revit.",
                PROTOCOL_VERSION
            ),
            Self::Mismatch { cli, daemon } if *daemon < u64::from(*cli) => format!(
                "Protocol version mismatch: CLI expects v{}, but Revit daemon reports v{} (older add-in). Update the Revit add-in via 'bimmux update' or 'revit-daemon/install.ps1' and restart Revit.",
                cli, daemon
            ),
            Self::Mismatch { cli, daemon } => format!(
                "Protocol version mismatch: CLI expects v{}, but Revit daemon reports v{} (newer add-in). Update the CLI via 'bimmux update' or rebuild matching CLI/add-in binaries (or reinstall with 'revit-daemon/install.ps1').",
                cli, daemon
            ),
        }
    }

    /// Returns `Some(message)` when protocol compatibility is missing or mismatched, or `None`
    /// when compatible.
    pub fn warning(&self) -> Option<String> {
        if self.is_compatible() {
            None
        } else {
            Some(self.message())
        }
    }
}

/// Validate a daemon's reported `protocol_version` against [`PROTOCOL_VERSION`].
pub fn check_protocol_version(daemon_version: Option<u64>) -> ProtocolCheck {
    match daemon_version {
        Some(v) if v == u64::from(PROTOCOL_VERSION) => ProtocolCheck::Compatible,
        Some(daemon) => ProtocolCheck::Mismatch {
            cli: PROTOCOL_VERSION,
            daemon,
        },
        None => ProtocolCheck::Missing,
    }
}

/// Extract integer `protocol_version` from an RPC response (`result.protocol_version`) or a
/// snapshot object (`protocol_version`).
pub fn extract_protocol_version(val: &serde_json::Value) -> Option<u64> {
    val.get("result")
        .and_then(|r| r.get("protocol_version"))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            val.get("protocol_version")
                .and_then(serde_json::Value::as_u64)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn check_protocol_version_compatible() {
        let check = check_protocol_version(Some(u64::from(PROTOCOL_VERSION)));
        assert_eq!(check, ProtocolCheck::Compatible);
        assert!(check.is_compatible());
        assert_eq!(check.status_str(), "ok");
        assert_eq!(check.daemon_version(), Some(1));
        assert!(check.warning().is_none());
        assert!(check.message().contains("v1"));
    }

    #[test]
    fn check_protocol_version_missing() {
        let check = check_protocol_version(None);
        assert_eq!(check, ProtocolCheck::Missing);
        assert!(!check.is_compatible());
        assert_eq!(check.status_str(), "warn");
        assert_eq!(check.daemon_version(), None);
        let warn = check.warning().expect("missing should produce warning");
        assert!(warn.contains("bimmux update"));
        assert!(warn.contains("install.ps1"));
    }

    #[test]
    fn check_protocol_version_mismatch_older_and_newer() {
        let older = check_protocol_version(Some(0));
        assert_eq!(
            older,
            ProtocolCheck::Mismatch {
                cli: PROTOCOL_VERSION,
                daemon: 0
            }
        );
        assert!(!older.is_compatible());
        assert_eq!(older.status_str(), "error");
        assert_eq!(older.daemon_version(), Some(0));
        let older_msg = older.warning().expect("older mismatch should warn");
        assert!(older_msg.contains("v0"));
        assert!(older_msg.contains("bimmux update"));
        assert!(older_msg.contains("install.ps1"));

        let newer = check_protocol_version(Some(2));
        assert_eq!(
            newer,
            ProtocolCheck::Mismatch {
                cli: PROTOCOL_VERSION,
                daemon: 2
            }
        );
        assert!(!newer.is_compatible());
        assert_eq!(newer.status_str(), "error");
        assert_eq!(newer.daemon_version(), Some(2));
        let newer_msg = newer.warning().expect("newer mismatch should warn");
        assert!(newer_msg.contains("v2"));
        assert!(newer_msg.contains("bimmux update"));
        assert!(newer_msg.contains("install.ps1"));
    }

    #[test]
    fn extract_protocol_version_reads_rpc_result_and_snapshot() {
        let rpc_resp = json!({
            "ok": true,
            "result": { "pid": 100, "protocol_version": 1 }
        });
        assert_eq!(extract_protocol_version(&rpc_resp), Some(1));

        let snap = json!({ "pid": 100, "protocol_version": 2 });
        assert_eq!(extract_protocol_version(&snap), Some(2));

        let legacy = json!({ "ok": true, "result": { "pid": 100 } });
        assert_eq!(extract_protocol_version(&legacy), None);
    }
}
