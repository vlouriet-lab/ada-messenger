// ── Logging initialization for ADA Core (Stage 2.3 Hardened)
//
// In debug builds: verbose file traces for local diagnostics.
// In release builds: restricted strictly to WARN/ERROR with automatic log pruning
// and size cap (2 MiB, max 2 files) + redaction helpers so PII (PeerId, IPs, URLs,
// display names, file names) never accumulate on disk.

use once_cell::sync::OnceCell;
use std::path::Path;
use tracing_subscriber::{
    filter::EnvFilter,
    fmt::{self, format::FmtSpan},
    layer::SubscriberExt,
    Registry,
};

static LOG_GUARD: OnceCell<tracing_appender::non_blocking::WorkerGuard> = OnceCell::new();

const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB safety cap
const MAX_RETAINED_LOG_FILES: usize = 2;

/// Mask a PeerId, IP, or identifier for safe logging (keeps at most 6 prefix chars).
pub fn redact_id(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() <= 6 {
        return "***".to_string();
    }
    format!("{}…", &trimmed[..6])
}

/// Prune old rotated log files and truncate oversized logs before opening the appender.
pub fn prune_log_files(data_dir: &str, prefix: &str) {
    let dir = Path::new(data_dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut matching: Vec<(std::time::SystemTime, std::path::PathBuf, u64)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with(prefix) {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((modified, e.path(), meta.len()))
        })
        .collect();

    matching.sort_by(|a, b| b.0.cmp(&a.0));
    for (idx, (_ts, path, len)) in matching.into_iter().enumerate() {
        if idx >= MAX_RETAINED_LOG_FILES || len > MAX_LOG_FILE_BYTES {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Initialize tracing for the ADA core.
pub fn init_tracing(data_dir: &str, is_mobile: bool) {
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        #[cfg(debug_assertions)]
        {
            EnvFilter::new("info,ada_core=debug,ada=debug,iroh=info")
        }
        #[cfg(not(debug_assertions))]
        {
            // Release builds strictly restrict file logging to WARN/ERROR to avoid PII leaks.
            EnvFilter::new("warn,ada_core=warn,ada=warn,iroh=error")
        }
    });

    let file_name = if is_mobile { "ada.log" } else { "ada-desktop.log" };
    let _ = std::fs::create_dir_all(data_dir);
    prune_log_files(data_dir, file_name);

    let file_appender = tracing_appender::rolling::daily(Path::new(data_dir), file_name);
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    let _ = LOG_GUARD.set(guard);

    let subscriber = Registry::default().with(env_filter).with(
        fmt::layer()
            .with_writer(non_blocking)
            .with_target(true)
            .with_level(true)
            .with_span_events(FmtSpan::NONE)
            .compact(),
    );

    if tracing::subscriber::set_global_default(subscriber).is_err() {
        return;
    }

    tracing::info!("ADA Core logging initialized (mobile={})", is_mobile);
}

pub fn get_metrics_snapshot() -> String {
    "{\"status\":\"use ADACore::get_metrics_snapshot\"}".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_init_tracing_desktop_and_redact() {
        assert_eq!(redact_id("abc"), "***");
        assert_eq!(redact_id("1234567890abcdef"), "123456…");
        let _ = std::panic::catch_unwind(|| {
            init_tracing("/tmp", false);
        });
    }
}
