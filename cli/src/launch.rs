use crate::pipe::{call_pipe, probe_targets, LiveTarget};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const PS_LAUNCH_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$taskName = 'Temp_BimpipeLaunch_' + [guid]::NewGuid().ToString('N').Substring(0, 8)
$user = "$env:USERDOMAIN\$env:USERNAME"
$exe = $env:BIMPIPE_LAUNCH_EXE
$file = $env:BIMPIPE_LAUNCH_FILE
if ([string]::IsNullOrWhiteSpace($exe)) {
    throw 'BIMPIPE_LAUNCH_EXE is empty.'
}
if (-not [string]::IsNullOrEmpty($file)) {
    $escapedFile = $file.Replace('"', '\"')
    $action = New-ScheduledTaskAction -Execute $exe -Argument ('"' + $escapedFile + '"')
} else {
    $action = New-ScheduledTaskAction -Execute $exe
}
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0)
try {
    Register-ScheduledTask -TaskName $taskName -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    Start-ScheduledTask -TaskName $taskName
    Start-Sleep -Milliseconds 1200
} finally {
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue | Out-Null
}
"#;

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16)
            | ((bytes[i + 1] as u32) << 8)
            | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
        i += 3;
    }
    match bytes.len() - i {
        1 => {
            let n = (bytes[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

fn encode_powershell_command(script: &str) -> String {
    let mut utf16le = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    base64_encode(&utf16le)
}

fn build_launch_command(exe: &Path, file: Option<&str>) -> Command {
    let encoded = encode_powershell_command(PS_LAUNCH_SCRIPT);
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encoded,
    ]);
    cmd.env("BIMPIPE_LAUNCH_EXE", exe.as_os_str());
    match file {
        Some(f) => {
            cmd.env("BIMPIPE_LAUNCH_FILE", f);
        }
        None => {
            cmd.env_remove("BIMPIPE_LAUNCH_FILE");
        }
    }
    cmd
}

pub fn revit_exe_path(year: &str) -> PathBuf {
    PathBuf::from(format!(r"C:\Program Files\Autodesk\Revit {}\Revit.exe", year))
}

/// Launches Revit visibly inside the user's interactive Windows session via a temporary
/// Scheduled Task (LogonType = Interactive) and waits until Bimpipe.RevitDaemon reports initialized=true.
pub fn ensure_revit_up(
    year: &str,
    file: Option<&str>,
    timeout_secs: u64,
    allow_multiple: bool,
) -> Result<(String, LiveTarget), String> {
    if !allow_multiple {
        if let Ok(targets) = probe_targets() {
            if let Some(live) = targets
                .into_iter()
                .find(|t| t.alive && t.meta.revit_version.as_deref() == Some(year))
            {
                if live.live_initialized == Some(true) {
                    return Ok(("already_running".to_string(), live));
                }
            }
        }
    }

    let exe = revit_exe_path(year);
    if !exe.exists() {
        return Err(format!(
            "Revit {} executable not found at '{}'.",
            year,
            exe.display()
        ));
    }

    let existing_pids: Vec<u32> = probe_targets()
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.alive)
        .map(|t| t.meta.pid)
        .collect();

    let output = build_launch_command(&exe, file)
        .output()
        .map_err(|e| format!("Failed invoking PowerShell Task Scheduler launcher: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Interactive Revit launch failed: {}", stderr.trim()));
    }

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    while Instant::now() < deadline {
        if let Ok(targets) = probe_targets() {
            for t in targets {
                if !t.alive {
                    continue;
                }
                if t.meta.revit_version.as_deref() != Some(year) {
                    continue;
                }
                if allow_multiple && existing_pids.contains(&t.meta.pid) {
                    continue;
                }
                if t.live_initialized == Some(true) {
                    // Confirm clean ping
                    if let Ok(resp) = call_pipe(&t.meta.pipe_name, "ping", json!({}), 1000) {
                        if resp.get("ok").and_then(Value::as_bool) == Some(true) {
                            return Ok(("started".to_string(), t));
                        }
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(500));
    }

    Err(format!(
        "Timed out after {}s waiting for Revit {} daemon to initialize. Check if Revit is waiting on an add-in trust or license dialog.",
        timeout_secs, year
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn base64_encode_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn encode_powershell_command_uses_utf16le_base64() {
        assert_eq!(encode_powershell_command("hi"), "aABpAA==");
        assert_eq!(encode_powershell_command("А"), "EAQ=");
        let encoded = encode_powershell_command(PS_LAUNCH_SCRIPT);
        assert!(!encoded.is_empty());
        assert_eq!(encoded.len() % 4, 0);
    }

    #[test]
    fn build_launch_command_passes_paths_via_env_without_interpolation() {
        let exe = Path::new(r"C:\Program Files\Autodesk\Revit 2026\Revit.exe");
        let nasty_file = r#"C:\Проекты\O'Brien\$(calc)\`evil`;"model" 01.rvt"#;
        let cmd = build_launch_command(exe, Some(nasty_file));

        assert_eq!(cmd.get_program(), OsStr::new("powershell"));
        let args: Vec<&OsStr> = cmd.get_args().collect();
        let expected_encoded = encode_powershell_command(PS_LAUNCH_SCRIPT);
        assert_eq!(
            args,
            vec![
                OsStr::new("-NoProfile"),
                OsStr::new("-ExecutionPolicy"),
                OsStr::new("Bypass"),
                OsStr::new("-EncodedCommand"),
                OsStr::new(expected_encoded.as_str()),
            ]
        );

        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
        assert_eq!(
            envs.iter().find(|(k, _)| *k == OsStr::new("BIMPIPE_LAUNCH_EXE")),
            Some(&(OsStr::new("BIMPIPE_LAUNCH_EXE"), Some(exe.as_os_str())))
        );
        assert_eq!(
            envs.iter().find(|(k, _)| *k == OsStr::new("BIMPIPE_LAUNCH_FILE")),
            Some(&(OsStr::new("BIMPIPE_LAUNCH_FILE"), Some(OsStr::new(nasty_file))))
        );
    }

    #[test]
    fn build_launch_command_clears_file_env_when_none() {
        let exe = Path::new(r"C:\Program Files\Autodesk\Revit 2024\Revit.exe");
        let cmd = build_launch_command(exe, None);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();

        assert_eq!(
            envs.iter().find(|(k, _)| *k == OsStr::new("BIMPIPE_LAUNCH_EXE")),
            Some(&(OsStr::new("BIMPIPE_LAUNCH_EXE"), Some(exe.as_os_str())))
        );
        assert_eq!(
            envs.iter().find(|(k, _)| *k == OsStr::new("BIMPIPE_LAUNCH_FILE")),
            Some(&(OsStr::new("BIMPIPE_LAUNCH_FILE"), None))
        );
    }
}
