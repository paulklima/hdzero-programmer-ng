mod runlog;

use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use ch341::{usb::UsbTransport, Ch341};
use clap::{Args, Parser, Subcommand};
use hdzero_core::{flash, flash_name, select_flash, Detected, FlashSelect, ProbeReport};
use runlog::{errln, out};

type Dev = Ch341<UsbTransport>;

/// Default output directory for dumps and logs (relative to the current directory).
const DEFAULT_OUT: &str = "hdz-dumps";

/// Unofficial HDZero programmer (Rust). Not affiliated with HDZero / Divimath.
#[derive(Parser)]
#[command(name = "hdz", version)]
struct Cli {
    /// Print every USB packet (compare with a usbmon capture)
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Directory for run logs (every run writes one, with timings)
    #[arg(
        long,
        global = true,
        default_value = "hdz-dumps/logs",
        value_name = "DIR"
    )]
    log_dir: PathBuf,

    /// Don't write a run log
    #[arg(long, global = true)]
    no_log: bool,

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
        #[arg(short, long, default_value = DEFAULT_OUT)]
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

impl Cmd {
    fn name(&self) -> &'static str {
        match self {
            Cmd::Probe { .. } => "probe",
            Cmd::Dump { .. } => "dump",
        }
    }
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

/// Durations of the individual operations of a run, printed as a summary at the end.
#[derive(Default)]
struct Timings(Vec<(String, Option<usize>, f64)>);

impl Timings {
    /// Run `f`, log how long it took (and the throughput if `bytes` is given).
    fn time<R>(
        &mut self,
        name: &str,
        bytes: Option<usize>,
        f: impl FnOnce() -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        let t = Instant::now();
        let result = f();
        let secs = t.elapsed().as_secs_f64();
        let status = if result.is_ok() { "" } else { "  (failed)" };
        out!("time: {name}: {}{status}", fmt_duration(secs, bytes));
        self.0.push((name.to_string(), bytes, secs));
        result
    }

    fn summary(&self) {
        if self.0.is_empty() {
            return;
        }
        out!("timing summary:");
        for (name, bytes, secs) in &self.0 {
            out!("  {name:<28} {}", fmt_duration(*secs, *bytes));
        }
        out!(
            "  {:<28} {}",
            "total (since start)",
            fmt_duration(runlog::elapsed(), None)
        );
    }
}

fn fmt_duration(secs: f64, bytes: Option<usize>) -> String {
    match bytes {
        Some(b) => format!(
            "{secs:8.3}s  {:>9}  {:6.0} KiB/s",
            human(b),
            b as f64 / 1024.0 / secs.max(1e-6)
        ),
        None => format!("{secs:8.3}s"),
    }
}

fn main() -> ExitCode {
    runlog::start();
    let cli = Cli::parse();

    if !cli.no_log {
        match runlog::init(&cli.log_dir, cli.cmd.name()) {
            Ok(path) => {
                let (y, mo, d, h, mi, s) = runlog::utc_now();
                runlog::write_line(&format!(
                    "hdz {}  started {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC",
                    env!("CARGO_PKG_VERSION")
                ));
                runlog::write_line(&format!(
                    "command: {}",
                    std::env::args().collect::<Vec<_>>().join(" ")
                ));
                if let Ok(user) = std::env::var("SUDO_USER") {
                    runlog::write_line(&format!("sudo user: {user}"));
                }
                eprintln!("log: {}", path.display());
            }
            Err(e) => eprintln!("warning: no run log ({}): {e}", cli.log_dir.display()),
        }
    }

    let mut timings = Timings::default();
    let result = match cli.cmd {
        Cmd::Probe { probe } => probe_cmd(cli.verbose, &probe, &mut timings),
        Cmd::Dump {
            probe,
            out,
            length,
            chip,
            verify,
            force,
        } => dump_cmd(
            cli.verbose,
            &probe,
            DumpOpts {
                out,
                length,
                chips: chip,
                verify,
                force,
            },
            &mut timings,
        ),
    };
    timings.summary();
    match result {
        Ok(code) => code,
        Err(e) => {
            errln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn open(verbose: bool) -> anyhow::Result<Dev> {
    let transport = UsbTransport::open().context("opening CH341")?;
    let mut dev = Ch341::new(transport);
    dev.set_trace(verbose);
    dev.set_trace_sink(|line| {
        eprintln!("{line}");
        runlog::write_line(line);
    });
    // End any SPI command left open by an interrupted previous run.
    dev.release_cs().context("resetting chip select")?;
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
            errln!(
                "no device detected yet, retrying for up to {}s ...",
                args.wait
            );
            // Only trace the first attempt; the retries would flood the terminal.
            dev.set_trace(false);
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    if attempts > 1 {
        out!("attempts: {attempts}");
    }
    Ok(report)
}

fn print_report(report: &ProbeReport) {
    for (i, id) in report.ids.iter().enumerate() {
        out!(
            "flash {i}: 0x{id:06X}  {}",
            flash_name(*id).unwrap_or("unknown")
        );
    }
    match report.detected {
        Detected::Vtx { flash_id } => {
            out!("result: HDZero VTX (all three chips report 0x{flash_id:06X})")
        }
        Detected::Monitor => out!(
            "result: HDZero Monitor (chip 1 reports 0x{:06X})",
            hdzero_core::MONITOR_FLASH_ID
        ),
        Detected::Unknown => {
            if report.ids.iter().all(|&id| id == 0xFF_FFFF || id == 0) {
                out!(
                    "result: no flash chip answered. Check: Monitor powered on? VTX cable in the \
                     right programmer socket and the right way round? Try --wait 10"
                );
            } else {
                out!("result: flash chips answered, but not as a known HDZero device");
            }
        }
    }
}

fn probe_cmd(verbose: bool, args: &ProbeArgs, timings: &mut Timings) -> anyhow::Result<ExitCode> {
    let mut dev = timings.time("open CH341", None, || open(verbose))?;
    let report = timings.time("probe", None, || detect(&mut dev, args))?;
    print_report(&report);
    Ok(if report.detected == Detected::Unknown {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

struct DumpOpts {
    out: PathBuf,
    length: Option<usize>,
    chips: Vec<usize>,
    verify: bool,
    force: bool,
}

struct DumpJob {
    chip: usize,
    len: usize,
    path: PathBuf,
}

fn dump_cmd(
    verbose: bool,
    args: &ProbeArgs,
    opts: DumpOpts,
    timings: &mut Timings,
) -> anyhow::Result<ExitCode> {
    let mut dev = timings.time("open CH341", None, || open(verbose))?;
    let report = timings.time("probe", None, || detect(&mut dev, args))?;
    print_report(&report);
    dev.set_trace(false);

    let (kind, default_chips) = match report.detected {
        Detected::Vtx { .. } => ("vtx", vec![0]), // single flash behind all mux positions
        Detected::Monitor => ("monitor", vec![0, 1, 2]),
        Detected::Unknown => ("unknown", vec![]),
    };
    let chips = if opts.chips.is_empty() {
        default_chips
    } else {
        opts.chips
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
        let len = opts.length.map_or(capacity, |l| l.min(capacity));
        let path = opts
            .out
            .join(format!("hdzero-{kind}-chip{chip}-{id:06X}.bin"));
        if path.exists() && !opts.force {
            bail!("{} exists (use --force to overwrite)", path.display());
        }
        jobs.push(DumpJob { chip, len, path });
    }
    runlog::ensure_dir(&opts.out).with_context(|| format!("creating {}", opts.out.display()))?;

    for job in &jobs {
        select_flash(&mut dev, FlashSelect::CHIPS[job.chip])?;
        let label = format!("chip {} read", job.chip);
        let data = timings.time(&label, Some(job.len), || {
            read_with_progress(&mut dev, &label, job.len)
        })?;
        if opts.verify {
            let label = format!("chip {} verify read", job.chip);
            let again = timings.time(&label, Some(job.len), || {
                read_with_progress(&mut dev, &label, job.len)
            })?;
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
        timings.time(&format!("chip {} write file", job.chip), None, || {
            fs::write(&job.path, &data).with_context(|| format!("writing {}", job.path.display()))
        })?;
        runlog::give_to_sudo_user(&job.path);
        out!(
            "chip {}: {} bytes -> {}  crc32 {:08X}{}",
            job.chip,
            job.len,
            job.path.display(),
            crc32fast::hash(&data),
            if opts.verify { "  (verified)" } else { "" }
        );
    }
    select_flash(&mut dev, FlashSelect::Release)?;
    Ok(ExitCode::SUCCESS)
}

/// Read with a live progress line on the console (the log only gets the timing line).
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
    eprintln!();
    Ok(data)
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
