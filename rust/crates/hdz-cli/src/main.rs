use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::Context;
use ch341::{usb::UsbTransport, Ch341};
use clap::{Parser, Subcommand};
use hdzero_core::{flash_name, Detected, ProbeReport};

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
        /// Keep probing for up to this many seconds until a device is detected
        /// (upstream also polls continuously while waiting for a VTX)
        #[arg(long, default_value_t = 0, value_name = "SECONDS")]
        wait: u64,

        /// Delay after each flash-chip switch before reading its ID
        #[arg(long, default_value_t = 20, value_name = "MS")]
        settle_ms: u64,
    },
}

const POLL_INTERVAL: Duration = Duration::from_millis(250);

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.cmd {
        Cmd::Probe { wait, settle_ms } => probe(
            cli.verbose,
            Duration::from_secs(wait),
            Duration::from_millis(settle_ms),
        ),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn probe(verbose: bool, wait: Duration, settle: Duration) -> anyhow::Result<ExitCode> {
    let transport = UsbTransport::open().context("opening CH341")?;
    let mut dev = Ch341::new(transport);
    dev.set_trace(verbose);

    let deadline = Instant::now() + wait;
    let mut attempts = 0u32;
    let report: ProbeReport = loop {
        attempts += 1;
        let report =
            hdzero_core::probe_with_settle(&mut dev, settle).context("probing flash chips")?;
        if report.detected != Detected::Unknown || Instant::now() >= deadline {
            break report;
        }
        if attempts == 1 {
            eprintln!(
                "no device detected yet, retrying for up to {}s ...",
                wait.as_secs()
            );
            // Only trace the first attempt; the retries would flood the terminal.
            dev.set_trace(false);
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    if attempts > 1 {
        println!("attempts: {attempts}");
    }

    for (i, id) in report.ids.iter().enumerate() {
        println!(
            "flash {i}: 0x{id:06X}  {}",
            flash_name(*id).unwrap_or("unknown")
        );
    }
    match report.detected {
        Detected::Vtx { flash_id } => {
            println!("result: HDZero VTX (all three chips report 0x{flash_id:06X})");
            Ok(ExitCode::SUCCESS)
        }
        Detected::Monitor => {
            println!(
                "result: HDZero Monitor (chip 1 reports 0x{:06X})",
                hdzero_core::MONITOR_FLASH_ID
            );
            Ok(ExitCode::SUCCESS)
        }
        Detected::Unknown => {
            if report.ids.iter().all(|&id| id == 0xFF_FFFF || id == 0) {
                println!(
                    "result: no flash chip answered. Check: Monitor powered on? VTX cable in the \
                     right programmer socket and the right way round? Try --wait 10"
                );
            } else {
                println!("result: flash chips answered, but not as a known HDZero device");
            }
            Ok(ExitCode::from(2))
        }
    }
}
