use std::process::ExitCode;

use anyhow::Context;
use ch341::{usb::UsbTransport, Ch341};
use clap::{Parser, Subcommand};
use hdzero_core::{flash_name, Detected};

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
    Probe,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.cmd {
        Cmd::Probe => probe(cli.verbose),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn probe(verbose: bool) -> anyhow::Result<ExitCode> {
    let transport = UsbTransport::open().context("opening CH341")?;
    let mut dev = Ch341::new(transport);
    dev.set_trace(verbose);

    let report = hdzero_core::probe(&mut dev).context("probing flash chips")?;
    for (i, id) in report.ids.iter().enumerate() {
        println!("flash {i}: 0x{id:06X}  {}", flash_name(*id).unwrap_or("unknown"));
    }
    match report.detected {
        Detected::Vtx { flash_id } => {
            println!("result: HDZero VTX (all three chips report 0x{flash_id:06X})");
            Ok(ExitCode::SUCCESS)
        }
        Detected::Monitor => {
            println!("result: HDZero Monitor (chip 1 reports 0x{:06X})", hdzero_core::MONITOR_FLASH_ID);
            Ok(ExitCode::SUCCESS)
        }
        Detected::Unknown => {
            if report.ids.iter().all(|&id| id == 0xFF_FFFF || id == 0) {
                println!(
                    "result: no flash chip answered. Is the device powered on (VTX/Monitor need \
                     their own power) and connected?"
                );
            } else {
                println!("result: flash chips answered, but not as a known HDZero device");
            }
            Ok(ExitCode::from(2))
        }
    }
}
