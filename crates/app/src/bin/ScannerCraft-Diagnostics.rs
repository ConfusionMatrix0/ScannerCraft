//! Passive support report (research/multi-scanner.md §2). No status probe or scan.
use anyhow::{Context, Result};
use clap::Parser;
use std::fmt::Write as _;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "List registered USB scanners without opening devices. No serials, paths or images are included."
)]
struct Options {
    /// Write a new local report instead of printing to the console.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> Result<()> {
    let options = Options::parse();
    let devices = scan_usb::discovery::discover()?;
    let mut report = format!(
        "ScannerCraft {} / {} {}\nRegistered USB devices found: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        devices.len()
    );
    for (index, d) in devices.iter().enumerate() {
        let m = d.model();
        writeln!(report, "\n{}. {} ({})", index + 1, m.label(), m.key)?;
        writeln!(
            report,
            "{} / {} / {:?} / {}",
            m.connection,
            d.transport(),
            m.family,
            m.status()
        )?;
        if let Some(caps) = m.capabilities {
            writeln!(
                report,
                "Profile limits: {} PPI, {:?} bits per sample",
                caps.max_ppi, caps.sample_depths
            )?;
            writeln!(
                report,
                "Sources: {:?}. Infrared: {:?}",
                caps.sources, caps.infrared
            )?;
        }
    }
    writeln!(
        report,
        "\nPassive enumeration only. FireWire discovery is pending. Profile limits are not a hardware probe."
    )?;
    if let Some(path) = options.output {
        use std::io::Write;
        let mut file = std::fs::File::create_new(&path)
            .with_context(|| format!("creating {}", path.display()))?;
        file.write_all(report.as_bytes())?;
        file.flush()?;
    } else {
        print!("{report}");
    }
    Ok(())
}
