use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use ch341::{usb::UsbTransport, Ch341};
use clap::{Args, Parser, Subcommand};
use hdzero_core::{flash, flash_name, select_flash, Detected, FlashSelect, ProbeReport};

type Dev = Ch341<UsbTransport>;

/// Unofficial HDZero programmer (Rust). Not affiliated with HDZero / Divimath.
#[derive(Parser)]
#[command(name = "hdz", version)]
struct Cli {
    /// Print every USB packet (compare with a usbmon capture)
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Read-only: read the JEDEC ID of each flash chip behind the HDZero mux and identify the device
    Probe {
        #[command(flatten)]
        probe: ProbeArgs,
    },
    /// Read-only: save the flash contents to files (backup). -v traces only the probe.
    Dump {
        #[command(flatten)]
        probe: ProbeArgs,

        /// Output directory
        #[arg(short, long, default_value = ".")]
        out: PathBuf,

        /// Only read the first N bytes of each chip (e.g. 64k for the VTX firmware area).
        /// Accepts decimal, 0x-hex, and k/m suffixes.
        #[arg(long, value_parser = parse_size)]
        length: Option<usize>,

        /// Mux position(s) to dump, e.g. --chip 1 or --chip 0,1,2
        /// (default: VTX → 0, Monitor → 0,1,2)
        #[arg(long, value_delimiter = ',')]
        chip: Vec<usize>,

        /// Read everything twice and compare (detects unreliable reads)
        #[arg(long)]
        verify: bool,

        /// Overwrite existing output files
        #[arg(long)]
        force: bool,
    },
}

#[derive(Args)]
struct ProbeArgs {
    /// Keep probing for up to this many seconds until a device is detected
    /// (upstream also polls continuously while waiting for a VTX)
    #[arg(long, default_value_t = 0, value_name = "SECONDS")]
    wait: u64,

    /// Delay after each flash-chip switch before reading its ID
    #[arg(long, default_value_t = 20, value_name = "MS")]
    settle_ms: u64,
}

const POLL_INTERVAL: Duration = Duration::from_millis(250);

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.cmd {
        Cmd::Probe { probe } => probe_cmd(cli.verbose, &probe),
        Cmd::Dump {
            probe,
            out,
            length,
            chip,
            verify,
            force,
        } => dump_cmd(cli.verbose, &probe, out, length, chip, verify, force),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn open(verbose: bool) -> anyhow::Result<Dev> {
    let transport = UsbTransport::open().context("opening CH341")?;
    let mut dev = Ch341::new(transport);
    dev.set_trace(verbose);
    Ok(dev)
}

/// Probe, retrying up to `--wait` seconds until a known device answers.
fn detect(dev: &mut Dev, args: &ProbeArgs) -> anyhow::Result<ProbeReport> {
    let settle = Duration::from_millis(args.settle_ms);
    let deadline = Instant::now() + Duration::from_secs(args.wait);
    let mut attempts = 0u32;
    let report = loop {
        attempts += 1;
        let report = hdzero_core::probe_with_settle(dev, settle).context("probing flash chips")?;
        if report.detected != Detected::Unknown || Instant::now() >= deadline {
            break report;
        }
        if attempts == 1 {
            eprintln!(
                "no device detected yet, retrying for up to {}s ...",
                args.wait
            );
            // Only trace the first attempt; the retries would flood the terminal.
            dev.set_trace(false);
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    if attempts > 1 {
        println!("attempts: {attempts}");
    }
    Ok(report)
}

fn print_report(report: &ProbeReport) {
    for (i, id) in report.ids.iter().enumerate() {
        println!(
            "flash {i}: 0x{id:06X}  {}",
            flash_name(*id).unwrap_or("unknown")
        );
    }
    match report.detected {
        Detected::Vtx { flash_id } => {
            println!("result: HDZero VTX (all three chips report 0x{flash_id:06X})")
        }
        Detected::Monitor => println!(
            "result: HDZero Monitor (chip 1 reports 0x{:06X})",
            hdzero_core::MONITOR_FLASH_ID
        ),
        Detected::Unknown => {
            if report.ids.iter().all(|&id| id == 0xFF_FFFF || id == 0) {
                println!(
                    "result: no flash chip answered. Check: Monitor powered on? VTX cable in the \
                     right programmer socket and the right way round? Try --wait 10"
                );
            } else {
                println!("result: flash chips answered, but not as a known HDZero device");
            }
        }
    }
}

fn probe_cmd(verbose: bool, args: &ProbeArgs) -> anyhow::Result<ExitCode> {
    let mut dev = open(verbose)?;
    let report = detect(&mut dev, args)?;
    print_report(&report);
    Ok(if report.detected == Detected::Unknown {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

struct DumpJob {
    chip: usize,
    len: usize,
    path: PathBuf,
}

fn dump_cmd(
    verbose: bool,
    args: &ProbeArgs,
    out: PathBuf,
    length: Option<usize>,
    chips: Vec<usize>,
    verify: bool,
    force: bool,
) -> anyhow::Result<ExitCode> {
    let mut dev = open(verbose)?;
    let report = detect(&mut dev, args)?;
    print_report(&report);
    dev.set_trace(false);

    let (kind, default_chips) = match report.detected {
        Detected::Vtx { .. } => ("vtx", vec![0]), // single flash behind all mux positions
        Detected::Monitor => ("monitor", vec![0, 1, 2]),
        Detected::Unknown => ("unknown", vec![]),
    };
    let chips = if chips.is_empty() {
        default_chips
    } else {
        chips
    };
    if chips.is_empty() {
        bail!("no known HDZero device detected; pass --chip to dump anyway");
    }

    // Plan everything first, so nothing is read if an output file would be clobbered.
    let mut jobs = Vec::new();
    for &chip in &chips {
        let id = *report.ids.get(chip).context("--chip must be 0, 1 or 2")?;
        let capacity = flash::capacity_from_jedec(id)
            .with_context(|| format!("chip {chip}: no usable flash ID (0x{id:06X})"))?;
        let len = length.map_or(capacity, |l| l.min(capacity));
        let path = out.join(format!("hdzero-{kind}-chip{chip}-{id:06X}.bin"));
        if path.exists() && !force {
            bail!("{} exists (use --force to overwrite)", path.display());
        }
        jobs.push(DumpJob { chip, len, path });
    }
    if !out.exists() {
        fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
        give_to_sudo_user(&out);
    }

    for job in &jobs {
        select_flash(&mut dev, FlashSelect::CHIPS[job.chip])?;
        let data = read_with_progress(&mut dev, &format!("chip {}", job.chip), job.len)?;
        if verify {
            let again =
                read_with_progress(&mut dev, &format!("chip {} verify", job.chip), job.len)?;
            if let Some(pos) = data.iter().zip(&again).position(|(a, b)| a != b) {
                bail!(
                    "chip {}: verify failed, first difference at 0x{pos:06X} \
                     (0x{:02X} vs 0x{:02X})",
                    job.chip,
                    data[pos],
                    again[pos]
                );
            }
        }
        fs::write(&job.path, &data).with_context(|| format!("writing {}", job.path.display()))?;
        give_to_sudo_user(&job.path);
        println!(
            "chip {}: {} bytes -> {}  crc32 {:08X}{}",
            job.chip,
            job.len,
            job.path.display(),
            crc32fast::hash(&data),
            if verify { "  (verified)" } else { "" }
        );
    }
    select_flash(&mut dev, FlashSelect::Release)?;
    Ok(ExitCode::SUCCESS)
}

fn read_with_progress(dev: &mut Dev, label: &str, len: usize) -> anyhow::Result<Vec<u8>> {
    let mut data = vec![0u8; len];
    let start = Instant::now();
    let mut last: Option<Instant> = None;
    flash::read(dev, 0, &mut data, |done| {
        if done == len || last.map_or(true, |t| t.elapsed() >= Duration::from_millis(250)) {
            last = Some(Instant::now());
            let secs = start.elapsed().as_secs_f64().max(1e-3);
            eprint!(
                "\r{label}: {:5.1}%  {} / {}  {:.0} KiB/s   ",
                done as f64 * 100.0 / len as f64,
                human(done),
                human(len),
                done as f64 / 1024.0 / secs
            );
            let _ = std::io::stderr().flush();
        }
    })
    .with_context(|| format!("{label}: reading flash"))?;
    eprintln!("({:.1}s)", start.elapsed().as_secs_f64());
    Ok(data)
}

/// When run via `sudo`, hand the file back to the calling user instead of leaving it owned by root.
fn give_to_sudo_user(path: &std::path::Path) {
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

fn human(n: usize) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MiB", n as f64 / (1 << 20) as f64)
    } else {
        format!("{:.0} KiB", n as f64 / 1024.0)
    }
}

/// Parse sizes like `65536`, `0x10000`, `64k`, `1m`.
fn parse_size(s: &str) -> Result<usize, String> {
    let lower = s.trim().to_ascii_lowercase();
    let (num, mult) = if let Some(n) = lower.strip_suffix('k') {
        (n, 1024)
    } else if let Some(n) = lower.strip_suffix('m') {
        (n, 1 << 20)
    } else {
        (lower.as_str(), 1)
    };
    let value = match num.strip_prefix("0x") {
        Some(hex) => usize::from_str_radix(hex, 16),
        None => num.parse(),
    }
    .map_err(|e| format!("invalid size '{s}': {e}"))?;
    value
        .checked_mul(mult)
        .filter(|&v| v > 0)
        .ok_or_else(|| format!("invalid size '{s}'"))
}

#[cfg(test)]
mod tests {
    use super::parse_size;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("65536"), Ok(65536));
        assert_eq!(parse_size("0x10000"), Ok(65536));
        assert_eq!(parse_size("64k"), Ok(65536));
        assert_eq!(parse_size("1M"), Ok(1 << 20));
        assert!(parse_size("0").is_err());
        assert!(parse_size("abc").is_err());
    }
}
