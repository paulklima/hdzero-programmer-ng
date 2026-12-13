//! Run log: console output is mirrored into a log file, each line prefixed with the time since
//! program start, so whole runs (including timings) can be reviewed without copying the terminal.

use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static START: OnceLock<Instant> = OnceLock::new();
static FILE: Mutex<Option<File>> = Mutex::new(None);

/// Program start (first call wins; call early in `main`).
pub fn start() -> Instant {
    *START.get_or_init(Instant::now)
}

/// Seconds since program start.
pub fn elapsed() -> f64 {
    start().elapsed().as_secs_f64()
}

/// Create `<dir>/<UTC timestamp>-<command>.log` and mirror all further output into it.
pub fn init(dir: &Path, command: &str) -> std::io::Result<PathBuf> {
    ensure_dir(dir)?;
    let (y, mo, d, h, mi, s) = utc_now();
    let path = dir.join(format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}-{mi:02}-{s:02}Z-{command}.log"
    ));
    let file = File::create(&path)?;
    give_to_sudo_user(&path);
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    Ok(path)
}

/// Append one line to the log file (no-op if logging is off).
pub fn write_line(line: &str) {
    let mut guard = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(file) = guard.as_mut() {
        let t = elapsed();
        for l in line.lines() {
            let _ = writeln!(file, "[{t:9.3}s] {l}");
        }
        let _ = file.flush();
    }
}

/// `println!` + log.
macro_rules! out {
    ($($arg:tt)*) => {{
        let line = format!($($arg)*);
        println!("{line}");
        $crate::runlog::write_line(&line);
    }};
}

/// `eprintln!` + log.
macro_rules! errln {
    ($($arg:tt)*) => {{
        let line = format!($($arg)*);
        eprintln!("{line}");
        $crate::runlog::write_line(&line);
    }};
}

pub(crate) use errln;
pub(crate) use out;

/// Create `dir` and any missing parents; hand newly created ones back to the sudo user.
pub fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() || dir.exists() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        ensure_dir(parent)?;
    }
    fs::create_dir(dir)?;
    give_to_sudo_user(dir);
    Ok(())
}

/// When run via `sudo`, hand a created file/dir back to the calling user instead of root.
pub fn give_to_sudo_user(path: &Path) {
    #[cfg(unix)]
    {
        let id = |var| std::env::var(var).ok().and_then(|v| v.parse::<u32>().ok());
        if let (Some(uid), Some(gid)) = (id("SUDO_UID"), id("SUDO_GID")) {
            let _ = std::os::unix::fs::chown(path, Some(uid), Some(gid));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Current UTC time as (year, month, day, hour, minute, second).
pub fn utc_now() -> (i64, u32, u32, u32, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400) as u32;
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Days since 1970-01-01 → (year, month, day) (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::civil_from_days;

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(20_800), (2026, 12, 13));
    }
}
