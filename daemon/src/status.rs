//! Runtime status snapshot for end-user debugging.
//!
//! The daemon writes a small JSON file in its config directory while running;
//! `seuil status` reads it without touching BlueZ or the network. The file
//! contains no account credentials, tokens, or payload bytes.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config;

const STATUS_FILE: &str = "status.json";
const FRESH_SECONDS: u64 = 30;

/// Runtime snapshot written by the daemon and read by `seuil status`/doctor.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeStatus {
    pub pid: u32,
    pub updated_at: u64,
    pub phone: String,
    pub buds: String,
    pub audio: String,
    pub buds_owned: bool,
    pub call_active: bool,
    pub command_channels: usize,
    pub advertiser_registered: bool,
    pub advertiser_carrier: Option<String>,
    pub advertiser_buds_owned: bool,
    pub advertiser_audio: String,
    pub last_ownership_record: Option<String>,
    pub last_route_record: Option<String>,
    pub last_acquisition_skip: Option<String>,
}

impl RuntimeStatus {
    pub fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0)
    }

    /// True when only `updated_at` differs between two snapshots.
    pub fn same_content(&self, other: &Self) -> bool {
        let mut left = self.clone();
        let mut right = other.clone();
        left.updated_at = 0;
        right.updated_at = 0;
        left == right
    }

    /// Age of the snapshot in seconds, saturating at zero for clock skew.
    pub fn age_secs(&self, now: u64) -> u64 {
        now.saturating_sub(self.updated_at)
    }

    /// True when the snapshot is recent and its writer process still exists.
    pub fn is_live(&self, now: u64) -> bool {
        self.age_secs(now) <= FRESH_SECONDS && PathBuf::from(format!("/proc/{}", self.pid)).exists()
    }
}

/// Path of the runtime status file, when the config directory is resolvable.
pub fn status_path() -> Option<PathBuf> {
    config::try_config_dir()
        .ok()
        .map(|directory| directory.join(STATUS_FILE))
}

/// Writes the status snapshot atomically with user-only permissions.
pub fn write_runtime_status(status: &RuntimeStatus) -> Result<()> {
    let directory = config::try_config_dir()?;
    fs::create_dir_all(&directory)
        .with_context(|| format!("create config directory {}", directory.display()))?;
    let _ = fs::set_permissions(&directory, fs::Permissions::from_mode(0o700));
    let path = directory.join(STATUS_FILE);
    let temporary = directory.join(format!("{STATUS_FILE}.{}.tmp", std::process::id()));
    let json = serde_json::to_vec_pretty(status).context("serialize runtime status")?;
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)
        .with_context(|| format!("open runtime status {}", temporary.display()))?;
    file.write_all(&json)
        .with_context(|| format!("write runtime status {}", temporary.display()))?;
    let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    file.flush()
        .with_context(|| format!("flush runtime status {}", temporary.display()))?;
    drop(file);
    fs::rename(&temporary, &path)
        .with_context(|| format!("replace runtime status {}", path.display()))?;
    Ok(())
}

/// Reads the latest runtime snapshot, if present and valid JSON.
pub fn read_runtime_status() -> Option<RuntimeStatus> {
    let path = status_path()?;
    let bytes = fs::read(&path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Human-readable summary for `seuil status`.
pub fn format_human(status: &RuntimeStatus, now: u64) -> String {
    let age = status.age_secs(now);
    let liveness = if status.is_live(now) {
        "running"
    } else if age > FRESH_SECONDS {
        "stale"
    } else {
        "process not running"
    };
    let mut out = String::new();
    out.push_str(&format!(
        "Seuil status: {liveness} (pid {}, updated {age}s ago)\n",
        status.pid
    ));
    out.push_str(&format!("  phone: {}\n", status.phone));
    out.push_str(&format!("  buds: {}\n", status.buds));
    out.push_str(&format!(
        "  local audio: {} (buds owned: {})\n",
        status.audio,
        yes_no(status.buds_owned)
    ));
    out.push_str(&format!(
        "  advertiser: {} (registered: {}, carrier: {}, buds record: {}, audio: {})\n",
        if status.advertiser_registered {
            "advertising"
        } else {
            "cleared"
        },
        yes_no(status.advertiser_registered),
        status.advertiser_carrier.as_deref().unwrap_or("none"),
        yes_no(status.advertiser_buds_owned),
        if status.advertiser_audio.is_empty() {
            "unknown"
        } else {
            status.advertiser_audio.as_str()
        }
    ));
    out.push_str(&format!(
        "  phone command channels: {}\n",
        status.command_channels
    ));
    out.push_str(&format!("  call active: {}\n", yes_no(status.call_active)));
    if let Some(record) = &status.last_ownership_record {
        out.push_str(&format!("  ownership: {record}\n"));
    }
    if let Some(record) = &status.last_route_record {
        out.push_str(&format!("  route: {record}\n"));
    }
    if let Some(skip) = &status.last_acquisition_skip {
        out.push_str(&format!("  last local acquisition skip: {skip}\n"));
    }
    out
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Runs the `seuil status` command. Returns 0 for a live daemon, 1 otherwise.
pub fn run(json: bool) -> i32 {
    let now = RuntimeStatus::now_secs();
    let Some(status) = read_runtime_status() else {
        if json {
            println!("{{\"running\":false,\"reason\":\"no runtime status file\"}}");
        } else {
            println!(
                "Seuil is not running (no runtime status file). Check: journalctl --user -u seuil.service -n 50 --no-pager"
            );
        }
        return 1;
    };
    let live = status.is_live(now);
    if json {
        match serde_json::to_string_pretty(&status) {
            Ok(text) => println!("{text}"),
            Err(error) => {
                eprintln!("error: could not serialize runtime status: {error}");
                return 2;
            }
        }
    } else {
        print!("{}", format_human(&status, now));
    }
    if live { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::RuntimeStatus;

    #[test]
    fn snapshot_content_comparison_ignores_timestamp() {
        let a = RuntimeStatus {
            pid: 1,
            updated_at: 10,
            audio: "streaming".into(),
            ..RuntimeStatus::default()
        };
        let mut b = a.clone();
        b.updated_at = 20;
        assert!(a.same_content(&b));
        b.audio = "idle".into();
        assert!(!a.same_content(&b));
    }

    #[test]
    fn stale_snapshot_is_not_live() {
        let status = RuntimeStatus {
            pid: std::process::id(),
            updated_at: 10,
            ..RuntimeStatus::default()
        };
        assert!(!status.is_live(10 + 31));
        assert!(status.is_live(10 + 30));
    }
}
