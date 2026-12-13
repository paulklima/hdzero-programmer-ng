mod interrupt;
mod releases;
mod runlog;
mod safefs;

use std::fs;
use std::io::Write as _;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use ch341::{usb::UsbTransport, usb_nusb::NusbTransport, Ch341, Transport};
use clap::{Args, Parser, Subcommand};
use hdzero_core::monitor::{self, Field, Monitor, Settings};
use hdzero_core::monitor_fw::{self, MonitorFirmware};
use hdzero_core::{flash, flash_name, select_flash, Detected, FlashSelect, ProbeReport};
use hdzero_core::{vtx, zipfile};
use runlog::{errln, out};

type Dev = Ch341<Box<dyn Transport>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Backend {
    /// libusb, one blocking read at a time
    Rusb,
    /// pure-Rust nusb with queued reads (default; same speed, no libusb needed)
    Nusb,
}

/// USB backend options from the command line (set once in `main`).
static USB_OPTS: std::sync::OnceLock<(Backend, usize)> = std::sync::OnceLock::new();

/// Default output directory for dumps and logs (relative to the current directory).
const DEFAULT_OUT: &str = "hdz-dumps";

/// Unofficial HDZero programmer (Rust). Not affiliated with HDZero / Divimath.
#[derive(Parser)]
#[command(name = "hdz", version = env!("HDZ_LONG_VERSION"))]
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

    /// USB backend
    #[arg(long, global = true, value_enum, default_value_t = Backend::Nusb)]
    backend: Backend,

    /// nusb backend: number of USB reads kept queued
    #[arg(long, global = true, default_value_t = ch341::usb_nusb::DEFAULT_QUEUE, value_name = "N")]
    usb_queue: usize,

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
    /// Write VTX firmware (dry run unless --write). Backs up the whole chip first.
    FlashVtx {
        /// Release .zip (e.g. hdzero_whoop.zip), a raw HDZERO_TX.bin, or an earlier
        /// `hdz dump` / backup of this VTX (restores it exactly)
        #[arg(required_unless_present = "version", conflicts_with = "version")]
        file: Option<PathBuf>,

        /// Download this official release instead of using a file: a tag like v1.7.0, or latest
        #[arg(long, value_name = "TAG")]
        version: Option<String>,

        /// VTX target, e.g. whoop, hdzero_race_v3, 0x54 (default: the ID already on the VTX)
        #[arg(long)]
        target: Option<String>,

        /// Really write. Without it, only show what would happen.
        #[arg(long)]
        write: bool,

        /// Allow writing a different target ID than the one on the VTX (only if you know the
        /// ID byte on the VTX is wrong)
        #[arg(long)]
        allow_target_change: bool,

        /// Allow a file that doesn't start like HDZero VTX firmware
        #[arg(long)]
        allow_unknown_file: bool,

        /// Write even if the VTX already has exactly this firmware and target ID
        #[arg(long)]
        rewrite: bool,

        /// Directory for the automatic backup
        #[arg(short, long, default_value = DEFAULT_OUT)]
        out: PathBuf,

        #[command(flatten)]
        probe: ProbeArgs,
    },
    /// Write Monitor firmware (HDZero_Monitor.bin; dry run unless --write). Only 64 KiB blocks
    /// that differ are rewritten; the regions read for that are saved as a backup first.
    FlashMonitor {
        /// HDZero_Monitor.bin from a release, or a backup written by this command (restore)
        #[arg(required_unless_present = "version", conflicts_with = "version")]
        file: Option<PathBuf>,

        /// Download this official release instead of using a file: a tag like v1.2.1, or latest
        #[arg(long, value_name = "TAG")]
        version: Option<String>,

        /// Really write. Without it, only compare and show what would happen.
        #[arg(long)]
        write: bool,

        /// Rewrite every block the images cover, even identical ones (like upstream)
        #[arg(long, alias = "all-blocks")]
        rewrite: bool,

        /// Directory for the automatic backup
        #[arg(short, long, default_value = DEFAULT_OUT)]
        out: PathBuf,

        #[command(flatten)]
        probe: ProbeArgs,
    },
    /// List official firmware releases on GitHub (needs internet)
    Releases {
        /// vtx or monitor
        #[arg(value_parser = ["vtx", "monitor"])]
        device: String,

        /// Show all releases instead of the newest 10
        #[arg(long)]
        all: bool,
    },
    /// Monitor settings over I2C: without options read them; with options change only those
    Monitor {
        #[command(flatten)]
        probe: ProbeArgs,

        #[command(flatten)]
        set: MonitorSet,

        /// Keep sending the USB heartbeat for this many seconds at the end (watch the screen)
        #[arg(long, default_value_t = 0, value_name = "SECONDS")]
        hold: u64,
    },
}

#[derive(Args, Default)]
struct MonitorSet {
    /// Brightness 0..254 (default 136)
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=254))]
    brightness: Option<u8>,
    /// Contrast 0..254 (default 86)
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=254))]
    contrast: Option<u8>,
    /// Saturation 0..254 (default 143)
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=254))]
    saturation: Option<u8>,
    /// Backlight 1..100 (default 80)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
    backlight: Option<u8>,
    /// Battery cell count: auto or 2..6 (default auto)
    #[arg(long, value_parser = parse_cells, value_name = "auto|2..6")]
    cells: Option<u8>,
    /// Per-cell warning voltage 2.8..4.2 V (default 2.8)
    #[arg(long, value_parser = parse_cell_voltage, value_name = "VOLTS")]
    warn_voltage: Option<u8>,
    /// OSD on or off (default on)
    #[arg(long, value_parser = parse_on_off, value_name = "on|off")]
    osd: Option<u8>,
    /// Write all upstream defaults first (upstream's "Reset" button); other options override
    #[arg(long)]
    defaults: bool,
}

impl MonitorSet {
    /// Fields to write, in register order.
    fn changes(&self) -> Vec<(Field, u8)> {
        let given = [
            (Field::Brightness, self.brightness),
            (Field::Contrast, self.contrast),
            (Field::Saturation, self.saturation),
            (Field::Backlight, self.backlight),
            (Field::CellCount, self.cells),
            (Field::WarningCellVoltage, self.warn_voltage),
            (Field::Osd, self.osd),
        ];
        given
            .into_iter()
            .filter_map(|(f, v)| match (v, self.defaults) {
                (Some(v), _) => Some((f, v)),
                (None, true) => Some((f, f.default_value())),
                (None, false) => None,
            })
            .collect()
    }
}

fn parse_cells(s: &str) -> Result<u8, String> {
    let t = s.trim().to_ascii_lowercase();
    if t == "auto" {
        return Ok(1);
    }
    match t.trim_end_matches('s').parse::<u8>() {
        Ok(n @ 2..=6) => Ok(n),
        _ => Err("expected auto or 2..6".into()),
    }
}

fn parse_cell_voltage(s: &str) -> Result<u8, String> {
    let t = s.trim().trim_end_matches(['V', 'v']);
    let volts: f64 = t
        .parse()
        .map_err(|_| "expected volts, e.g. 3.3".to_string())?;
    let tenths = (volts * 10.0).round();
    if (28.0..=42.0).contains(&tenths) {
        Ok(tenths as u8)
    } else {
        Err("expected 2.8..4.2 V".into())
    }
}

fn parse_on_off(s: &str) -> Result<u8, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "on" | "1" | "true" | "yes" => Ok(1),
        "off" | "0" | "false" | "no" => Ok(0),
        _ => Err("expected on or off".into()),
    }
}

impl Cmd {
    fn name(&self) -> &'static str {
        match self {
            Cmd::Probe { .. } => "probe",
            Cmd::Dump { .. } => "dump",
            Cmd::Monitor { .. } => "monitor",
            Cmd::FlashVtx { .. } => "flash-vtx",
            Cmd::FlashMonitor { .. } => "flash-monitor",
            Cmd::Releases { .. } => "releases",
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
        // A failed or interrupted step didn't move `bytes`, so no size or speed for it.
        let (bytes, status) = if result.is_ok() {
            (bytes, "")
        } else {
            (None, "  (failed)")
        };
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
    interrupt::install();
    let cli = Cli::parse();

    if !cli.no_log {
        match runlog::init(&cli.log_dir, cli.cmd.name()) {
            Ok(path) => {
                let (y, mo, d, h, mi, s) = runlog::utc_now();
                runlog::write_line(&format!(
                    "hdz {}  started {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC",
                    env!("HDZ_LONG_VERSION")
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

    USB_OPTS.set((cli.backend, cli.usb_queue)).ok();
    runlog::write_line(&format!(
        "usb backend: {:?}{}",
        cli.backend,
        if cli.backend == Backend::Nusb {
            format!(", queue {}", cli.usb_queue)
        } else {
            String::new()
        }
    ));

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
        Cmd::FlashVtx {
            file,
            version,
            target,
            write,
            allow_target_change,
            allow_unknown_file,
            rewrite,
            out,
            probe,
        } => flash_vtx_cmd(
            cli.verbose,
            &probe,
            FlashVtxOpts {
                file,
                version,
                target,
                write,
                allow_target_change,
                allow_unknown_file,
                rewrite,
                out,
            },
            &mut timings,
        ),
        Cmd::FlashMonitor {
            file,
            version,
            write,
            rewrite,
            out,
            probe,
        } => flash_monitor_cmd(
            cli.verbose,
            &probe,
            FlashMonitorOpts {
                file,
                version,
                write,
                rewrite,
                out,
            },
            &mut timings,
        ),
        Cmd::Releases { device, all } => releases_cmd(&device, all),
        Cmd::Monitor { probe, set, hold } => monitor_cmd(
            cli.verbose,
            &probe,
            &set,
            Duration::from_secs(hold),
            &mut timings,
        ),
    };
    timings.summary();
    match result {
        Ok(code) => code,
        Err(e) if interrupt::is_interrupt(&e) => {
            errln!("stopped: {e:#}");
            ExitCode::from(interrupt::EXIT_INTERRUPTED)
        }
        Err(e) => {
            errln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The open adapter. Dropping it releases the flash mux, so every exit path (errors and early
/// returns included) hands the flash chips back to the device.
struct Session(Dev);

impl Deref for Session {
    type Target = Dev;
    fn deref(&self) -> &Dev {
        &self.0
    }
}

impl DerefMut for Session {
    fn deref_mut(&mut self) -> &mut Dev {
        &mut self.0
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = select_flash(&mut self.0, FlashSelect::Release);
    }
}

/// End of the `--wait` period (`None`: no limit, e.g. an absurdly large value).
fn wait_deadline(args: &ProbeArgs) -> Option<Instant> {
    Instant::now().checked_add(Duration::from_secs(args.wait))
}

fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|d| Instant::now() >= d)
}

/// Open the adapter and probe; with `--wait`, keep retrying both until a device answers.
fn connect(
    verbose: bool,
    args: &ProbeArgs,
    timings: &mut Timings,
) -> anyhow::Result<(Session, ProbeReport)> {
    let deadline = wait_deadline(args);
    let mut dev = timings.time("open CH341", None, || {
        let mut first = true;
        loop {
            match open(verbose) {
                Ok(dev) => return Ok(dev),
                Err(e) if args.wait > 0 && !expired(deadline) => {
                    if first {
                        errln!("{e:#}; retrying for up to {}s ...", args.wait);
                        first = false;
                    }
                    std::thread::sleep(POLL_INTERVAL);
                    interrupt::check()?;
                }
                Err(e) => return Err(e),
            }
        }
    })?;
    let report = timings.time("probe", None, || detect(&mut dev, args, deadline))?;
    print_report(&report);
    Ok((dev, report))
}

fn open(verbose: bool) -> anyhow::Result<Session> {
    let (backend, queue) = *USB_OPTS
        .get()
        .unwrap_or(&(Backend::Nusb, ch341::usb_nusb::DEFAULT_QUEUE));
    let transport: Box<dyn Transport> = match backend {
        Backend::Rusb => Box::new(UsbTransport::open().context("opening CH341 (rusb)")?),
        Backend::Nusb => {
            Box::new(NusbTransport::open_with_queue(queue).context("opening CH341 (nusb)")?)
        }
    };
    let mut dev = Session(Ch341::new(transport));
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
fn detect(
    dev: &mut Dev,
    args: &ProbeArgs,
    deadline: Option<Instant>,
) -> anyhow::Result<ProbeReport> {
    let settle = Duration::from_millis(args.settle_ms);
    let mut attempts = 0u32;
    let report = loop {
        attempts += 1;
        let report = hdzero_core::probe_with_settle(dev, settle).context("probing flash chips")?;
        if report.detected != Detected::Unknown || expired(deadline) {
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
        interrupt::check()?;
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
    let (_dev, report) = connect(verbose, args, timings)?;
    // Not 2: clap uses that for usage errors.
    Ok(if report.detected == Detected::Unknown {
        ExitCode::from(EXIT_NO_DEVICE)
    } else {
        ExitCode::SUCCESS
    })
}

/// `hdz probe` exit code when no known device answered.
const EXIT_NO_DEVICE: u8 = 3;

/// How long to poll for written monitor settings to show up in the read registers.
const READBACK_TIMEOUT: Duration = Duration::from_secs(6);

fn print_settings(s: &Settings) {
    for f in Field::ALL {
        let v = s.get(f);
        let note = if f.is_valid(v) {
            String::new()
        } else {
            let (lo, hi) = f.range();
            format!("  (outside {lo}..{hi}; upstream would replace it with the default)")
        };
        out!("  {:<22} {:>6}  (raw {v}){note}", f.name(), f.display(v));
    }
}

fn monitor_cmd(
    verbose: bool,
    args: &ProbeArgs,
    set: &MonitorSet,
    hold: Duration,
    timings: &mut Timings,
) -> anyhow::Result<ExitCode> {
    let (mut dev, report) = connect(verbose, args, timings)?;
    if report.detected != Detected::Monitor {
        bail!("no HDZero Monitor detected (is it powered by its own supply?)");
    }

    let mut mon = Monitor::attach(&mut dev).context("selecting flash 1")?;
    std::thread::sleep(monitor::CONNECT_SETTLE);

    // Upstream order: read the settings first, without a heartbeat.
    let (version, before) = timings.time("read settings", None, || {
        let v = mon.read_version()?;
        let s = mon.read_settings()?;
        Ok((v, s))
    })?;
    out!("FPGA version: 0x{version:02X}");
    out!("settings:");
    print_settings(&before);

    let changes = set.changes();
    if changes.is_empty() && hold.is_zero() {
        // Read-only: no heartbeat, no writes.
        mon.detach().context("releasing flash mux")?;
        return Ok(ExitCode::SUCCESS);
    }

    // Once the heartbeat runs, the monitor uses all seven write registers, so (like upstream's
    // `write_setting` on connect) always write the full set: current values, out-of-range ones
    // replaced by the defaults, plus the requested changes.
    let mut target = before.sanitized();
    for f in Field::ALL {
        if target.get(f) != before.get(f) {
            out!(
                "note: {} {} is out of range, writing the default {}",
                f.name(),
                before.get(f),
                f.display(target.get(f))
            );
        }
    }
    for &(f, v) in &changes {
        target.set(f, v);
    }
    timings.time("write settings", None, || {
        for f in Field::ALL {
            if target.get(f) != before.get(f) {
                out!(
                    "write {:<22} {} -> {}",
                    f.name(),
                    f.display(before.get(f)),
                    f.display(target.get(f))
                );
            }
        }
        mon.write_settings(&target)?;
        mon.heartbeat()?;
        Ok(())
    })?;

    // The monitor applies writes with some delay; poll (keeping the heartbeat going) and log it.
    let t = Instant::now();
    let mut after = before;
    let matched = timings.time("read back", None, || {
        while t.elapsed() < READBACK_TIMEOUT {
            interrupt::check()?;
            mon.hold(monitor::HEARTBEAT_PERIOD)?;
            after = mon.read_settings()?;
            if after == target {
                return Ok(true);
            }
        }
        Ok(false)
    })?;
    let failed = if matched {
        out!("readback OK after {:.1}s", t.elapsed().as_secs_f64());
        false
    } else {
        out!("settings now:");
        print_settings(&after);
        for f in Field::ALL {
            if after.get(f) != target.get(f) {
                errln!(
                    "readback mismatch after {:.1}s: {} reads {}, wrote {}",
                    READBACK_TIMEOUT.as_secs_f64(),
                    f.name(),
                    after.get(f),
                    target.get(f)
                );
            }
        }
        true
    };

    if !hold.is_zero() {
        out!("holding the USB heartbeat for {}s ...", hold.as_secs());
        timings.time("hold", None, || {
            let start = Instant::now();
            loop {
                let left = hold.saturating_sub(start.elapsed());
                if left.is_zero() {
                    break;
                }
                interrupt::check()?;
                mon.hold(monitor::HEARTBEAT_PERIOD.min(left))?;
            }
            Ok(())
        })?;
        let end = mon.read_settings()?;
        if end != after {
            out!("settings after hold:");
            print_settings(&end);
        }
    }
    mon.detach().context("releasing flash mux")?;
    Ok(if failed {
        ExitCode::FAILURE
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
    let (mut dev, report) = connect(verbose, args, timings)?;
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
        if fs::symlink_metadata(&path).is_ok() && !opts.force {
            bail!("{} exists (use --force to overwrite)", path.display());
        }
        jobs.push(DumpJob { chip, len, path });
    }
    safefs::ensure_dir(&opts.out).with_context(|| format!("creating {}", opts.out.display()))?;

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
            safefs::write_new(&job.path, &data, opts.force)
                .with_context(|| format!("writing {}", job.path.display()))
        })?;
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
struct FlashVtxOpts {
    file: Option<PathBuf>,
    version: Option<String>,
    target: Option<String>,
    write: bool,
    allow_target_change: bool,
    allow_unknown_file: bool,
    rewrite: bool,
    out: PathBuf,
}

/// Size of a full VTX flash dump: all three VTX flash IDs are 1 MiB parts.
const VTX_FLASH_LEN: usize = 1 << 20;

/// What the input file turned out to be.
enum VtxInput {
    /// Firmware only (from a zip or a raw .bin); the target ID is added separately.
    Firmware(Vec<u8>),
    /// A flash dump: block 0 + ID sector are restored as they are.
    Dump(Vec<u8>),
}

/// File name prefixes of VTX dumps/backups written by `hdz`. Other dump-sized files (e.g. a
/// renamed 1 MiB Monitor chip-0 dump, whose DM5680 image has the VTX header) need
/// `--allow-unknown-file`.
const VTX_DUMP_PREFIXES: [&str; 2] = ["hdzero-vtx-", "vtx-backup-"];

fn load_vtx_input(path: &std::path::Path, allow_unknown: bool) -> anyhow::Result<VtxInput> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let dump_name_ok = allow_unknown || VTX_DUMP_PREFIXES.iter().any(|p| name.starts_with(p));
    let check_dump_name = || -> anyhow::Result<()> {
        if !dump_name_ok {
            bail!(
                "{} has the size of a flash dump, but isn't named like an hdz VTX dump or backup \
                 ({}*); use --allow-unknown-file if it really is one",
                path.display(),
                VTX_DUMP_PREFIXES.join("*, ")
            );
        }
        Ok(())
    };
    if name.starts_with("hdzero-monitor-") || name.starts_with("monitor-backup-") {
        bail!(
            "{} is a Monitor dump/backup, not VTX firmware",
            path.display()
        );
    }
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if zipfile::is_zip(&data) {
        let fw = zipfile::extract(&data, vtx::ZIP_ENTRY)
            .with_context(|| format!("extracting {} from {}", vtx::ZIP_ENTRY, path.display()))?;
        out!(
            "file: {} (zip) -> {} {} bytes, CRC32 {:08X}",
            path.display(),
            vtx::ZIP_ENTRY,
            fw.len(),
            crc32fast::hash(&fw)
        );
        vtx::check_size(&fw)?;
        Ok(VtxInput::Firmware(fw))
    } else if data.len() < vtx::FW_MAX {
        out!(
            "file: {} (raw firmware) {} bytes, CRC32 {:08X}",
            path.display(),
            data.len(),
            crc32fast::hash(&data)
        );
        vtx::check_size(&data)?;
        Ok(VtxInput::Firmware(data))
    } else if data.len() == vtx::FW_MAX {
        check_dump_name()?;
        // `hdz dump --length 64k`: the firmware block, erased tail included.
        let fw = data[..vtx::firmware_len(&data)].to_vec();
        out!(
            "file: {} (64 KiB firmware dump) -> firmware {} bytes, CRC32 {:08X}",
            path.display(),
            fw.len(),
            crc32fast::hash(&fw)
        );
        vtx::check_size(&fw)?;
        Ok(VtxInput::Firmware(fw))
    } else if data.len() == vtx::REGION_LEN || data.len() == VTX_FLASH_LEN {
        check_dump_name()?;
        let region = data[..vtx::REGION_LEN].to_vec();
        let n = vtx::firmware_len(&region);
        out!(
            "file: {} (flash dump, {}) -> firmware {} bytes, CRC32 {:08X}, target ID 0x{:02X}",
            path.display(),
            human(data.len()),
            n,
            crc32fast::hash(&region[..n]),
            region[vtx::TARGET_ID_ADDR]
        );
        Ok(VtxInput::Dump(region))
    } else {
        bail!(
            "{}: {} bytes is neither firmware (< 64 KiB), a 64 KiB firmware dump, nor a VTX \
             flash dump ({} or {} bytes)",
            path.display(),
            data.len(),
            vtx::REGION_LEN,
            VTX_FLASH_LEN
        );
    }
}

fn check_vtx_header(input: &VtxInput, allow_unknown: bool) -> anyhow::Result<()> {
    let fw: &[u8] = match input {
        VtxInput::Firmware(fw) => fw,
        VtxInput::Dump(region) => &region[..vtx::firmware_len(region)],
    };
    if !vtx::looks_like_vtx_firmware(fw) {
        if !allow_unknown {
            bail!(
                "this doesn't look like HDZero VTX firmware (starts with {:02X?}); \
                 use --allow-unknown-file if you are sure",
                &fw[..fw.len().min(4)]
            );
        }
        errln!("warning: unrecognised firmware header, continuing (--allow-unknown-file)");
    }
    Ok(())
}

/// Download the release zip for `target` and load it.
fn download_vtx(
    version: &str,
    target: &vtx::Target,
    out_dir: &std::path::Path,
) -> anyhow::Result<VtxInput> {
    if vtx::target_by_id(target.id).is_none() {
        bail!(
            "no official firmware for custom target ID 0x{:02X}; pass a file",
            target.id
        );
    }
    let all = releases::list(releases::VTX_REPO)?;
    let rel = releases::pick(&all, version)?;
    out!(
        "release: {} {} ({})",
        releases::VTX_REPO,
        rel.tag_name,
        rel.date()
    );
    let path = releases::fetch_asset(
        releases::VTX_REPO,
        rel,
        &format!("{}.zip", target.name),
        out_dir,
    )?;
    load_vtx_input(&path, false)
}

fn releases_cmd(device: &str, all: bool) -> anyhow::Result<ExitCode> {
    let repo = if device == "vtx" {
        releases::VTX_REPO
    } else {
        releases::MONITOR_REPO
    };
    let list = releases::list(repo)?;
    out!("{repo}: {} releases", list.len());
    let latest = list
        .iter()
        .find(|r| !r.prerelease)
        .map(|r| r.tag_name.clone());
    for r in list.iter().take(if all { usize::MAX } else { 10 }) {
        let mut flags = String::new();
        if Some(&r.tag_name) == latest.as_ref() {
            flags.push_str(" (latest)");
        }
        if r.prerelease {
            flags.push_str(" (pre-release)");
        }
        let assets = if device == "vtx" {
            let mut names: Vec<_> = r
                .assets
                .iter()
                .filter_map(|a| a.name.strip_suffix(".zip"))
                .map(|n| n.trim_start_matches("hdzero_"))
                .collect();
            names.sort();
            names.join(" ")
        } else {
            r.assets
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        out!("  {:<14} {}{flags}  {assets}", r.tag_name, r.date());
    }
    Ok(ExitCode::SUCCESS)
}

fn target_label(id: u8) -> String {
    match vtx::target_by_id(id) {
        Some(t) => format!("0x{id:02X} ({})", t.name),
        None if id == 0xFF => "0xFF (none, e.g. flashed from goggles)".into(),
        None => format!("0x{id:02X} (unknown)"),
    }
}

fn target_list() -> String {
    vtx::TARGETS
        .iter()
        .map(|t| t.name.trim_start_matches("hdzero_"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which target ID to write, plus a note to print. `requested` is `--target`, `dump_id` the ID
/// stored in a dump being restored, `current` the ID byte on the VTX now.
///
/// Only a VTX without an ID (0xFF, e.g. flashed from goggles) may get a new target freely; any
/// other ID, known or not, is only changed with `--allow-target-change`.
fn decide_target(
    requested: Option<u8>,
    dump_id: Option<u8>,
    current: u8,
    allow_change: bool,
) -> Result<(u8, Option<String>), String> {
    let target = match requested.or(dump_id) {
        Some(t) => t,
        None if vtx::target_by_id(current).is_some() => current,
        None => {
            return Err(format!(
                "the VTX has no known target ID ({}), so pass --target. Known: {}",
                target_label(current),
                target_list()
            ))
        }
    };
    if target == current {
        return Ok((target, None));
    }
    if vtx::target_by_id(target).is_none() && !allow_change {
        return Err(format!(
            "{} is not a known target (typo?). Known: {}; use --allow-target-change to write \
             it anyway",
            target_label(target),
            target_list()
        ));
    }
    if current == 0xFF {
        return Ok((
            target,
            Some(format!(
                "note: the VTX has no target ID yet; writing {}. Make sure it matches the hardware",
                target_label(target)
            )),
        ));
    }
    if !allow_change {
        return Err(format!(
            "the VTX says it is {}, but you are writing {}. Firmware for the wrong hardware \
             won't work; use --allow-target-change only if you know the VTX ID byte is wrong",
            target_label(current),
            target_label(target)
        ));
    }
    Ok((
        target,
        Some(format!(
            "warning: changing target {} -> {} (--allow-target-change)",
            target_label(current),
            target_label(target)
        )),
    ))
}

fn flash_vtx_cmd(
    verbose: bool,
    args: &ProbeArgs,
    opts: FlashVtxOpts,
    timings: &mut Timings,
) -> anyhow::Result<ExitCode> {
    // Everything that can be checked without hardware first.
    let requested = match &opts.target {
        Some(t) => Some(vtx::parse_target(t).with_context(|| {
            format!(
                "unknown target '{t}'; known: {}, or a hex ID like 0x54",
                target_list()
            )
        })?),
        None => None,
    };
    // With --version and no --target, the target (and so the asset) is only known after
    // reading the ID byte from the VTX.
    let mut input = match (&opts.file, &opts.version, &requested) {
        (Some(f), _, _) => Some(load_vtx_input(f, opts.allow_unknown_file)?),
        (None, Some(v), Some(t)) => Some(download_vtx(v, t, &opts.out)?),
        (None, Some(_), None) => None,
        (None, None, _) => bail!("give a firmware file or --version"),
    };
    if let Some(i) = &input {
        check_vtx_header(i, opts.allow_unknown_file)?;
    }

    let (mut dev, report) = connect(verbose, args, timings)?;
    let Detected::Vtx { flash_id } = report.detected else {
        bail!("no HDZero VTX detected");
    };
    dev.set_trace(false);
    let capacity = flash::capacity_from_jedec(flash_id).context("unknown flash size")?;

    select_flash(&mut dev, FlashSelect::Chip0)?;
    let current = timings.time("read current", Some(vtx::REGION_LEN), || {
        read_with_progress(&mut dev, "reading current firmware", vtx::REGION_LEN)
    })?;
    flash::check_unprotected(&mut dev, flash_id).context("checking write protection")?;
    let cur_len = vtx::firmware_len(&current);
    let cur_id = current[vtx::TARGET_ID_ADDR];
    out!(
        "VTX now: firmware {} bytes, CRC32 {:08X}, target ID {}",
        cur_len,
        crc32fast::hash(&current[..cur_len]),
        target_label(cur_id)
    );

    let input = match input.take() {
        Some(i) => i,
        None => {
            let t = vtx::target_by_id(cur_id).with_context(|| {
                format!(
                    "the VTX has no known target ID ({}), so pass --target to choose the \
                     firmware. Known: {}",
                    target_label(cur_id),
                    target_list()
                )
            })?;
            let version = opts.version.as_deref().unwrap_or("latest");
            // Hand the flash back to the VTX while the network is in use.
            select_flash(&mut dev, FlashSelect::Release)?;
            let i = download_vtx(version, t, &opts.out)?;
            select_flash(&mut dev, FlashSelect::Chip0)?;
            check_vtx_header(&i, opts.allow_unknown_file)?;
            i
        }
    };

    // Which target ID to write.
    let dump_id = match &input {
        VtxInput::Dump(region) => Some(region[vtx::TARGET_ID_ADDR]),
        VtxInput::Firmware(_) => None,
    };
    let (target_id, note) = decide_target(
        requested.as_ref().map(|t| t.id),
        dump_id,
        cur_id,
        opts.allow_target_change,
    )
    .map_err(anyhow::Error::msg)?;
    if let Some(note) = note {
        errln!("{note}");
    }

    let image = match &input {
        VtxInput::Firmware(fw) => vtx::build_image(fw, target_id)?,
        VtxInput::Dump(region) => {
            let mut img = region.clone();
            img[vtx::TARGET_ID_ADDR] = target_id;
            img
        }
    };
    let new_len = vtx::firmware_len(&image);
    out!(
        "plan: erase 0x000000-0x00FFFF and 0x010000-0x010FFF, write firmware ({} bytes, \
         CRC32 {:08X}) and target ID {}, then read back and compare",
        new_len,
        crc32fast::hash(&image[..new_len]),
        target_label(target_id)
    );
    if image == current && !opts.rewrite {
        out!("the VTX already has exactly this firmware and target ID; nothing to do");
        select_flash(&mut dev, FlashSelect::Release)?;
        return Ok(ExitCode::SUCCESS);
    }
    if !opts.write {
        out!("dry run: nothing was written. Add --write to flash.");
        select_flash(&mut dev, FlashSelect::Release)?;
        return Ok(ExitCode::SUCCESS);
    }

    // Full backup before touching anything; also a cross-check that reads are reliable.
    safefs::ensure_dir(&opts.out).with_context(|| format!("creating {}", opts.out.display()))?;
    let (y, mo, d, h, mi, s) = runlog::utc_now();
    let backup_path = opts.out.join(format!(
        "vtx-backup-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{flash_id:06X}.bin"
    ));
    let backup = timings.time("backup", Some(capacity), || {
        read_with_progress(&mut dev, "backup", capacity)
    })?;
    if backup[..vtx::REGION_LEN] != current[..] {
        bail!("two reads of the same flash differ; not writing (check cable / socket)");
    }
    safefs::write_new(&backup_path, &backup, false)
        .with_context(|| format!("writing {}", backup_path.display()))?;
    out!(
        "backup: {} (CRC32 {:08X})",
        backup_path.display(),
        crc32fast::hash(&backup)
    );

    // From here on, Ctrl-C lets the write finish (see interrupt.rs).
    let _writing = interrupt::begin_write()?;
    out!("writing; do not unplug the VTX ...");
    let mut printer = PhasePrinter::default();
    let result = timings.time("write + verify", Some(vtx::REGION_LEN), || {
        let r = vtx::write_image(&mut dev, flash_id, &image, |p, done, total| {
            printer.update(p, done, total)
        });
        eprintln!(); // end the progress line before the timing line
        Ok(r?)
    });
    if let Err(e) = result {
        errln!(
            "FAILED: {e:#}\nThe VTX is not bricked: it can always be flashed again. Retry, or \
             restore the backup with:\n  hdz flash-vtx {} --write{}",
            backup_path.display(),
            // The ID byte may already be the new one; restoring the old one is then a change.
            if target_id != cur_id {
                " --allow-target-change"
            } else {
                ""
            }
        );
        return Ok(ExitCode::FAILURE);
    }
    out!(
        "done: VTX firmware written and verified. Target ID: {}",
        target_label(target_id)
    );
    out!(
        "restore the old firmware with: hdz flash-vtx {} --write",
        backup_path.display()
    );
    Ok(ExitCode::SUCCESS)
}

struct FlashMonitorOpts {
    file: Option<PathBuf>,
    version: Option<String>,
    write: bool,
    rewrite: bool,
    out: PathBuf,
}

fn flash_monitor_cmd(
    verbose: bool,
    args: &ProbeArgs,
    opts: FlashMonitorOpts,
    timings: &mut Timings,
) -> anyhow::Result<ExitCode> {
    let FlashMonitorOpts {
        file,
        version,
        write,
        rewrite,
        out,
    } = opts;
    let out_dir = out.as_path();
    let downloaded;
    let file = match (file.as_deref(), version.as_deref()) {
        (Some(f), _) => f,
        (None, Some(v)) => {
            let all = releases::list(releases::MONITOR_REPO)?;
            let rel = releases::pick(&all, v)?;
            out!(
                "release: {} {} ({})",
                releases::MONITOR_REPO,
                rel.tag_name,
                rel.date()
            );
            downloaded = releases::fetch_asset(
                releases::MONITOR_REPO,
                rel,
                releases::MONITOR_ASSET,
                out_dir,
            )?;
            downloaded.as_path()
        }
        (None, None) => bail!("give a firmware file or --version"),
    };
    let data = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let fw =
        MonitorFirmware::parse(&data).with_context(|| format!("parsing {}", file.display()))?;
    out!("file: {} ({} bytes)", file.display(), data.len());
    for (i, part) in fw.parts.iter().enumerate() {
        out!(
            "  chip {i} {:<6} {:>8} bytes  CRC32 {:08X}",
            monitor_fw::PART_NAMES[i],
            part.len(),
            crc32fast::hash(part)
        );
    }

    let (mut dev, report) = connect(verbose, args, timings)?;
    if report.detected != Detected::Monitor {
        bail!("no HDZero Monitor detected (is it powered by its own supply?)");
    }
    dev.set_trace(false);

    // Read every region the update covers and find the blocks that differ.
    struct Plan {
        chip: FlashSelect,
        jedec: u32,
        wanted: Vec<u8>,
        current: Vec<u8>,
        blocks: Vec<usize>,
    }
    let mut plans = Vec::new();
    for (i, part) in fw.parts.iter().enumerate() {
        let chip = FlashSelect::CHIPS[i];
        if part.is_empty() {
            out!("chip {i}: empty image, skipped");
            plans.push(Plan {
                chip,
                jedec: report.ids[i],
                wanted: vec![],
                current: vec![],
                blocks: vec![],
            });
            continue;
        }
        let wanted = monitor_fw::wanted_region(part);
        // Only known chips, checked here for every chip of the update, so even the dry run
        // refuses an unknown part and no chip is written if any of them is unknown.
        let capacity = flash::write_capacity(report.ids[i])
            .with_context(|| format!("chip {i}: flash 0x{:06X}", report.ids[i]))?;
        if wanted.len() > capacity {
            bail!(
                "chip {i}: image needs {} but the flash holds {}",
                human(wanted.len()),
                human(capacity)
            );
        }
        select_flash(&mut dev, chip)?;
        let current = timings.time(&format!("chip {i} read"), Some(wanted.len()), || {
            read_with_progress(&mut dev, &format!("chip {i} reading"), wanted.len())
        })?;
        let blocks = if rewrite {
            (0..wanted.len() / flash::BLOCK_SIZE).collect()
        } else {
            flash::changed_blocks(&current, &wanted)
        };
        out!(
            "chip {i} {:<6}: {} of {} blocks to rewrite{}",
            monitor_fw::PART_NAMES[i],
            blocks.len(),
            wanted.len() / flash::BLOCK_SIZE,
            if blocks.is_empty() {
                " (identical)".to_string()
            } else {
                format!(
                    " ({})",
                    blocks
                        .iter()
                        .take(8)
                        .map(|b| format!("0x{:06X}", b * flash::BLOCK_SIZE))
                        .collect::<Vec<_>>()
                        .join(", ")
                        + if blocks.len() > 8 { ", ..." } else { "" }
                )
            }
        );
        plans.push(Plan {
            chip,
            jedec: report.ids[i],
            wanted,
            current,
            blocks,
        });
    }
    select_flash(&mut dev, FlashSelect::Release)?;

    // All refusal checks for all chips, in the dry run too; write_update repeats them before its
    // first erase.
    let writes: Vec<monitor_fw::ChipWrite> = plans
        .iter()
        .map(|p| monitor_fw::ChipWrite {
            chip: p.chip,
            jedec: p.jedec,
            wanted: &p.wanted,
            blocks: &p.blocks,
        })
        .collect();
    monitor_fw::preflight(&mut dev, &writes).context("pre-write checks")?;

    let total_blocks: usize = plans.iter().map(|p| p.blocks.len()).sum();
    if total_blocks == 0 {
        out!("the Monitor already has exactly this firmware; nothing to do");
        return Ok(ExitCode::SUCCESS);
    }
    if !write {
        out!(
            "dry run: nothing was written. Add --write to rewrite {total_blocks} block(s) \
             ({}).",
            human(total_blocks * flash::BLOCK_SIZE)
        );
        return Ok(ExitCode::SUCCESS);
    }

    // Re-read every block that will be rewritten: those are the backup bytes that matter, and
    // two identical reads show the connection is reliable.
    let reread: usize = plans
        .iter()
        .map(|p| p.blocks.len() * flash::BLOCK_SIZE)
        .sum();
    timings.time("re-read changed blocks", Some(reread), || {
        for (i, p) in plans.iter().enumerate() {
            if p.blocks.is_empty() {
                continue;
            }
            match monitor_fw::first_unstable_block(&mut dev, p.chip, &p.current, &p.blocks, || {
                interrupt::check().is_ok()
            })? {
                monitor_fw::Reread::Stable => {}
                monitor_fw::Reread::Stopped => return Err(interrupt::Interrupted.into()),
                monitor_fw::Reread::Unstable(addr) => bail!(
                    "chip {i}: two reads of block 0x{addr:06X} differ; not writing. Retry; if it \
                     persists, check power and cable"
                ),
            }
        }
        Ok(())
    })?;

    // Backup of everything that will be touched, in the release file format (restorable).
    safefs::ensure_dir(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let (y, mo, d, h, mi, s) = runlog::utc_now();
    let backup_path = out_dir.join(format!(
        "monitor-backup-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}.bin"
    ));
    let backup =
        MonitorFirmware::from_regions([&plans[0].current, &plans[1].current, &plans[2].current]);
    let backup_bytes = backup.to_bytes();
    if MonitorFirmware::parse(&backup_bytes).ok().as_ref() != Some(&backup) {
        bail!("internal error: the backup would not be restorable; not writing");
    }
    safefs::write_new(&backup_path, &backup_bytes, false)
        .with_context(|| format!("writing {}", backup_path.display()))?;
    out!("backup: {}", backup_path.display());

    // From here on, Ctrl-C lets the write of all chips finish (see interrupt.rs): stopping
    // between chips would leave mixed firmware versions.
    let _writing = interrupt::begin_write()?;
    let total: usize = plans.iter().map(|p| p.blocks.len()).sum();
    out!(
        "writing {total} block(s), expected about {}; do not unplug or power off the Monitor ...",
        fmt_eta(total * flash::BLOCK_SIZE)
    );
    let start = Instant::now();
    let mut last: Option<(usize, Instant)> = None;
    let mut chip_start: Option<(usize, Instant)> = None;
    let result = timings.time("write + verify", Some(total * flash::BLOCK_SIZE), || {
        let r = monitor_fw::write_update(&mut dev, &writes, |chip, d, t| {
            // Per-chip timing line in the log (keeps the measured write rate re-measurable).
            if chip_start.is_none_or(|(c, _)| c != chip) {
                chip_start = Some((chip, Instant::now()));
            }
            if d == t {
                if let Some((_, at)) = chip_start {
                    runlog::write_line(&format!(
                        "time: chip {chip} write+verify: {}",
                        fmt_duration(at.elapsed().as_secs_f64(), Some(t))
                    ));
                }
            }
            let due = match last {
                Some((c, at)) => c != chip || d == t || at.elapsed() >= Duration::from_millis(250),
                None => true,
            };
            if due {
                if matches!(last, Some((c, _)) if c != chip) {
                    eprintln!();
                }
                last = Some((chip, Instant::now()));
                eprint!(
                    "\rchip {chip} write+verify: {:5.1}%  {:.0}s   ",
                    d as f64 * 100.0 / t.max(1) as f64,
                    start.elapsed().as_secs_f64()
                );
                let _ = std::io::stderr().flush();
            }
        });
        eprintln!();
        Ok(r?)
    });
    if let Err(e) = result {
        errln!(
            "FAILED: {e:#}\nDon't power-cycle the Monitor yet: retry the same command, or restore \
             the backup with:\n  hdz flash-monitor {} --write",
            backup_path.display()
        );
        return Ok(ExitCode::FAILURE);
    }
    out!("done: Monitor firmware written and verified. Power-cycle the Monitor.");
    out!(
        "restore the old firmware with: hdz flash-monitor {} --write",
        backup_path.display()
    );
    Ok(ExitCode::SUCCESS)
}

/// Console-only progress line for the write phases.
#[derive(Default)]
struct PhasePrinter {
    last: Option<(vtx::Phase, Instant)>,
}

impl PhasePrinter {
    fn update(&mut self, phase: vtx::Phase, done: usize, total: usize) {
        let now = Instant::now();
        let due = match self.last {
            Some((p, t)) => {
                p != phase || done == total || t.elapsed() >= Duration::from_millis(200)
            }
            None => true,
        };
        if !due {
            return;
        }
        if matches!(self.last, Some((p, _)) if p != phase) {
            eprintln!();
        }
        self.last = Some((phase, now));
        let name = match phase {
            vtx::Phase::Erase => "erase",
            vtx::Phase::Program => "program",
            vtx::Phase::Verify => "verify",
        };
        eprint!(
            "\r{name}: {:5.1}%   ",
            done as f64 * 100.0 / total.max(1) as f64
        );
        let _ = std::io::stderr().flush();
    }
}

/// Measured Monitor write + verify rate (896 KiB in 22.1 s on 2026-12-13), for the ETA.
const WRITE_VERIFY_BYTES_PER_SEC: usize = 40 * 1024;

fn fmt_eta(bytes: usize) -> String {
    let secs = bytes.div_ceil(WRITE_VERIFY_BYTES_PER_SEC);
    if secs < 120 {
        format!("{secs} s")
    } else {
        format!("{:.1} min", secs as f64 / 60.0)
    }
}

/// Chunk size of `read_with_progress`: how often Ctrl-C is checked (about 0.5 s at 120 KiB/s).
const READ_CHUNK: usize = 64 * 1024;

fn read_with_progress(dev: &mut Dev, label: &str, len: usize) -> anyhow::Result<Vec<u8>> {
    let mut data = vec![0u8; len];
    let start = Instant::now();
    let mut last: Option<Instant> = None;
    let mut offset = 0;
    while offset < len {
        let n = READ_CHUNK.min(len - offset);
        let base = offset;
        flash::read(dev, base as u32, &mut data[base..base + n], |chunk_done| {
            let done = base + chunk_done;
            if done == len || last.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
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
        offset += n;
        if let Err(e) = interrupt::check() {
            eprintln!();
            return Err(e).with_context(|| format!("{label}: stopped at {}", human(offset)));
        }
    }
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
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("65536"), Ok(65536));
        assert_eq!(parse_size("0x10000"), Ok(65536));
        assert_eq!(parse_size("64k"), Ok(65536));
        assert_eq!(parse_size("1M"), Ok(1 << 20));
        assert!(parse_size("0").is_err());
        assert!(parse_size("abc").is_err());
    }

    #[test]
    fn monitor_value_parsers() {
        assert_eq!(parse_cells("auto"), Ok(1));
        assert_eq!(parse_cells("4S"), Ok(4));
        assert!(parse_cells("1").is_err());
        assert_eq!(parse_cell_voltage("3.3"), Ok(33));
        assert_eq!(parse_cell_voltage("4.2V"), Ok(42));
        assert!(parse_cell_voltage("4.3").is_err());
        assert_eq!(parse_on_off("off"), Ok(0));
    }

    #[test]
    fn target_decisions() {
        const WHOOP: u8 = 0x54;
        const RACE: u8 = 0x55;
        const UNKNOWN: u8 = 0x70; // not in the table (e.g. a newer target)
        const NONE: u8 = 0xFF;
        // (requested, dump id, current, allow change) -> Some(target) or None (refused)
        type Row = (Option<u8>, Option<u8>, u8, bool, Option<u8>);
        let table: &[Row] = &[
            // Same target: always fine.
            (None, None, WHOOP, false, Some(WHOOP)),
            (Some(WHOOP), None, WHOOP, false, Some(WHOOP)),
            (None, Some(WHOOP), WHOOP, false, Some(WHOOP)),
            (Some(UNKNOWN), None, UNKNOWN, false, Some(UNKNOWN)),
            // No ID on the VTX: any target, but one must be given.
            (Some(RACE), None, NONE, false, Some(RACE)),
            (Some(UNKNOWN), None, NONE, false, None), // custom/typo ID: needs the flag
            (Some(UNKNOWN), None, NONE, true, Some(UNKNOWN)),
            (None, Some(WHOOP), NONE, false, Some(WHOOP)),
            (None, None, NONE, true, None),
            // Known ID, different target: only with --allow-target-change.
            (Some(RACE), None, WHOOP, false, None),
            (Some(RACE), None, WHOOP, true, Some(RACE)),
            (None, Some(RACE), WHOOP, false, None),
            (None, Some(NONE), WHOOP, false, None), // restoring an un-ID'd backup
            (None, Some(NONE), WHOOP, true, Some(NONE)),
            // Unknown non-0xFF ID: never silently overwritten (the review's Major finding).
            (Some(WHOOP), None, UNKNOWN, false, None),
            (Some(WHOOP), None, UNKNOWN, true, Some(WHOOP)),
            (None, None, UNKNOWN, true, None), // which firmware? needs --target
            // --target wins over the dump's ID.
            (Some(WHOOP), Some(RACE), WHOOP, false, Some(WHOOP)),
        ];
        for &(req, dump, cur, allow, want) in table {
            let got = decide_target(req, dump, cur, allow).ok().map(|(t, _)| t);
            assert_eq!(
                got, want,
                "req {req:?} dump {dump:?} cur {cur:#X} allow {allow}"
            );
        }
    }

    #[test]
    fn vtx_input_kinds() {
        let dir = std::env::temp_dir().join(format!("hdz-vtxin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut fw = vec![0xFFu8; vtx::FW_MAX];
        fw[..4].copy_from_slice(&[0x04, 0x00, 0x9A, 0x04]);
        fw[4..1000].fill(0x11);
        let write = |name: &str, data: &[u8]| {
            let p = dir.join(name);
            fs::write(&p, data).unwrap();
            p
        };
        let kind = |p: &std::path::Path| match load_vtx_input(p, false) {
            Ok(VtxInput::Firmware(_)) => "fw",
            Ok(VtxInput::Dump(_)) => "dump",
            Err(_) => "refused",
        };
        assert_eq!(kind(&write("raw.bin", &fw[..1000])), "fw");
        assert_eq!(kind(&write("hdzero-vtx-chip0-EF4014.bin", &fw)), "fw");
        let mut region = fw.clone();
        region.resize(vtx::REGION_LEN, 0xFF);
        assert_eq!(kind(&write("vtx-backup-region.bin", &region)), "dump");
        let mut full = region.clone();
        full.resize(VTX_FLASH_LEN, 0xFF);
        assert_eq!(
            kind(&write("vtx-backup-20261213-1-EF4014.bin", &full)),
            "dump"
        );
        // Dump-sized files with other names: refused unless --allow-unknown-file.
        let renamed = write("backup.bin", &full);
        assert_eq!(kind(&renamed), "refused");
        assert!(matches!(
            load_vtx_input(&renamed, true),
            Ok(VtxInput::Dump(_))
        ));
        assert_eq!(kind(&write("fw64k.bin", &fw)), "refused");
        // A 16 MiB Monitor chip or other odd sizes are not VTX dumps.
        full.resize(2 * VTX_FLASH_LEN, 0xFF);
        assert_eq!(kind(&write("big.bin", &full)), "refused");
        assert_eq!(
            kind(&write("odd.bin", &region[..vtx::REGION_LEN - 1])),
            "refused"
        );
        // Monitor files are refused by name (their chip-0 image has the VTX header).
        assert_eq!(
            kind(&write("hdzero-monitor-chip0-EF4018.bin", &fw)),
            "refused"
        );
        assert_eq!(
            kind(&write("monitor-backup-20261213-120000.bin", &fw)),
            "refused"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vtx_dump_size_matches_every_vtx_flash() {
        for id in hdzero_core::VTX_FLASH_IDS {
            assert_eq!(
                flash::capacity_from_jedec(id),
                Some(VTX_FLASH_LEN),
                "{id:06X}"
            );
        }
    }

    /// Records every bulk OUT transfer.
    struct Recorder(std::rc::Rc<std::cell::RefCell<Vec<Vec<u8>>>>);

    impl Transport for Recorder {
        fn write(&mut self, data: &[u8]) -> Result<usize, ch341::Error> {
            self.0.borrow_mut().push(data.to_vec());
            Ok(data.len())
        }
        fn read(&mut self, _buf: &mut [u8]) -> Result<usize, ch341::Error> {
            Ok(0)
        }
    }

    #[test]
    fn dropping_the_session_releases_the_mux() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let fail_midway = || -> anyhow::Result<()> {
            let mut dev = Session(Ch341::new(Box::new(Recorder(log.clone()))));
            select_flash(&mut dev, FlashSelect::Chip0)?;
            bail!("simulated error with chip 0 selected");
        };
        assert!(fail_midway().is_err());
        let log = log.borrow();
        let is_mux = |p: &Vec<u8>, v: u8| p.len() > 3 && p[..3] == [0xA1, 0x6A, 0x03] && p[3] == v;
        assert!(is_mux(&log[0], 0x43), "{log:02X?}");
        assert!(is_mux(log.last().unwrap(), 0xC2), "{log:02X?}");
    }

    #[test]
    fn write_eta() {
        assert_eq!(fmt_eta(17 * flash::BLOCK_SIZE), "28 s"); // measured: 27 s
        assert_eq!(fmt_eta(127 * flash::BLOCK_SIZE), "3.4 min"); // --rewrite, all blocks
    }

    #[test]
    fn defaults_with_override() {
        let set = MonitorSet {
            defaults: true,
            backlight: Some(50),
            ..Default::default()
        };
        let c = set.changes();
        assert_eq!(c.len(), 7);
        assert_eq!(c[3], (Field::Backlight, 50));
        assert_eq!(c[0], (Field::Brightness, 136));
        assert!(MonitorSet::default().changes().is_empty());
    }
}
