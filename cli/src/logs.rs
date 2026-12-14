use crate::errors::{daemon_log_path, events_log_path, CliError, EXIT_INTERNAL, EXIT_OK};
use serde_json::{json, Value};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct LogsOpts<'a> {
    pub tail: usize,
    pub errors_only: bool,
    pub method: Option<&'a str>,
    pub since: Option<&'a str>,
    pub daemon: bool,
    pub clear: bool,
}

pub fn run_logs(opts: &LogsOpts<'_>, json_mode: bool) -> Result<u8, CliError> {
    let path = if opts.daemon { daemon_log_path() } else { events_log_path() };

    if opts.clear {
        if path.exists() {
            fs::write(&path, "").map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", format!("Failed clearing '{}': {}", path.display(), e)))?;
        }
        if json_mode {
            println!("{}", json!({ "ok": true, "cleared": path.to_string_lossy() }));
        } else {
            println!("Cleared {}", path.display());
        }
        return Ok(EXIT_OK);
    }

    if !path.exists() {
        if json_mode {
            println!("{}", json!({ "ok": true, "path": path.to_string_lossy(), "count": 0, "entries": [] }));
        } else {
            println!("No log file yet at {}", path.display());
        }
        return Ok(EXIT_OK);
    }

    let raw = fs::read_to_string(&path)
        .map_err(|e| CliError::new(EXIT_INTERNAL, "IO_ERROR", format!("Failed reading '{}': {}", path.display(), e)))?;

    if opts.daemon {
        let mut lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
        if opts.errors_only {
            lines.retain(|l| l.contains("ERROR") || l.contains("WARN") || l.contains("GUARD"));
        }
        let start = lines.len().saturating_sub(opts.tail);
        let slice = &lines[start..];
        if json_mode {
            println!("{}", json!({ "ok": true, "path": path.to_string_lossy(), "count": slice.len(), "lines": slice }));
        } else {
            println!("=== {} (showing {} of {}) ===", path.display(), slice.len(), lines.len());
            for line in slice {
                println!("{}", line);
            }
        }
        return Ok(EXIT_OK);
    }

    let min_epoch_secs = match opts.since {
        Some(spec) => {
            let dur_secs = parse_duration_secs(spec).ok_or_else(|| {
                CliError::validation(
                    "INVALID_DURATION",
                    format!("Invalid --since duration '{}'", spec),
                    "Use formats like 15m, 2h, 1d, or 30s.",
                    None,
                )
            })?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            Some(now.saturating_sub(dur_secs))
        }
        None => None,
    };

    let mut entries: Vec<Value> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if let Some(m) = opts.method {
                let ev_m = v["method"].as_str().unwrap_or("");
                if !ev_m.eq_ignore_ascii_case(m) {
                    continue;
                }
            }
            if opts.errors_only {
                let is_err = v["ok"].as_bool() == Some(false)
                    || v["warnings_count"].as_u64().unwrap_or(0) > 0
                    || v["failed_keys"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
                if !is_err {
                    continue;
                }
            }
            if let Some(min_ts) = min_epoch_secs {
                if let Some(ts_str) = v["ts"].as_str() {
                    if let Some(ev_secs) = parse_iso8601_secs(ts_str) {
                        if ev_secs < min_ts {
                            continue;
                        }
                    }
                }
            }
            entries.push(v);
        }
    }

    let start = entries.len().saturating_sub(opts.tail);
    let shown = &entries[start..];

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "path": path.to_string_lossy(),
                "total_matched": entries.len(),
                "count": shown.len(),
                "entries": shown
            })
        );
    } else if shown.is_empty() {
        println!("No matching events in {}", path.display());
    } else {
        println!(
            "{:<20} {:<6} {:<14} {:<10} {:<10} DETAILS",
            "TIME (UTC)", "OK", "METHOD", "LAT_MS", "DOC"
        );
        for ev in shown {
            let ts = ev["ts"].as_str().unwrap_or("");
            let short_ts = if ts.len() >= 19 { &ts[..19] } else { ts };
            let ok = ev["ok"].as_bool().unwrap_or(false);
            let method = ev["method"].as_str().unwrap_or("-");
            let lat = ev["latency_ms"].as_f64().map(|x| format!("{:.1}", x)).unwrap_or_else(|| "-".into());
            let doc = ev["doc"].as_str().unwrap_or("-");
            let short_doc: String = doc.chars().take(10).collect();

            let detail = if !ok {
                format!(
                    "[{}] {}",
                    ev["error_code"].as_str().unwrap_or("ERR"),
                    ev["error_message"].as_str().unwrap_or("")
                )
            } else if let Some(fk) = ev["failed_keys"].as_array() {
                format!("PARTIAL failed={:?}", fk)
            } else if let Some(sum) = ev.get("summary") {
                sum.to_string()
            } else {
                String::new()
            };

            println!(
                "{:<20} {:<6} {:<14} {:<10} {:<10} {}",
                short_ts,
                if ok { "OK" } else { "FAIL" },
                method,
                lat,
                short_doc,
                detail
            );
        }
    }

    Ok(EXIT_OK)
}

fn parse_duration_secs(spec: &str) -> Option<u64> {
    let s = spec.trim().to_ascii_lowercase();
    if s.len() < 2 {
        return None;
    }
    let (num_str, unit) = s.split_at(s.len() - 1);
    let n: u64 = num_str.parse().ok()?;
    match unit {
        "s" => Some(n),
        "m" => Some(n * 60),
        "h" => Some(n * 3600),
        "d" => Some(n * 86400),
        _ => None,
    }
}

fn parse_iso8601_secs(ts: &str) -> Option<u64> {
    // Parse "YYYY-MM-DDTHH:MM:SS..."
    if ts.len() < 19 {
        return None;
    }
    let y: i64 = ts.get(0..4)?.parse().ok()?;
    let m: i64 = ts.get(5..7)?.parse().ok()?;
    let d: i64 = ts.get(8..10)?.parse().ok()?;
    let hh: i64 = ts.get(11..13)?.parse().ok()?;
    let mm: i64 = ts.get(14..16)?.parse().ok()?;
    let ss: i64 = ts.get(17..19)?.parse().ok()?;
    let days = days_from_civil(y, m, d);
    let total = days * 86400 + hh * 3600 + mm * 60 + ss;
    if total >= 0 { Some(total as u64) } else { None }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + (doe as i64) - 719468
}
