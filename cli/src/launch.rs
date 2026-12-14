use crate::pipe::{call_pipe, probe_targets, LiveTarget};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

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

    let exe_str = exe.to_string_lossy().replace('\'', "''");
    let arg_part = match file {
        Some(f) => format!("-Argument '\"{}\"'", f.replace('\'', "''")),
        None => String::new(),
    };

    let ps_script = format!(
        r#"
$ErrorActionPreference = 'Stop'
$taskName = 'Temp_BimpipeLaunch_' + [guid]::NewGuid().ToString('N').Substring(0, 8)
$user = "$env:USERDOMAIN\$env:USERNAME"
$action = New-ScheduledTaskAction -Execute '{exe}' {arg}
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0)
try {{
    Register-ScheduledTask -TaskName $taskName -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    Start-ScheduledTask -TaskName $taskName
    Start-Sleep -Milliseconds 1200
}} finally {{
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue | Out-Null
}}
"#,
        exe = exe_str,
        arg = arg_part
    );

    let output = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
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
