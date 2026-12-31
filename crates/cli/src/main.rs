use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use clap::{Parser, Subcommand};
use drives::{Drive, RawDisk};
use flash_core::{Control, Image, Phase};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Write system images to USB drives and SD cards.
#[derive(Parser)]
#[command(name = "ferro-cli", version)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the USB drives and SD cards that can be flashed
    List {
        /// Also show the disks built into this PC
        #[arg(long)]
        all: bool,
    },
    /// Erase a drive and write an image to it. Needs administrator rights
    Flash {
        image: PathBuf,
        /// Drive number from `list`
        #[arg(long)]
        drive: u32,
        /// Do not read the drive back afterwards
        #[arg(long)]
        no_verify: bool,
    },
}

fn main() -> ExitCode {
    let result = match Args::parse().command {
        Command::List { all } => {
            list(all);
            Ok(())
        }
        Command::Flash {
            image,
            drive,
            no_verify,
        } => flash(image, drive, no_verify),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn list(all: bool) {
    let found: Vec<Drive> = drives::list()
        .into_iter()
        .filter(|d| all || (d.external() && !d.system))
        .collect();
    if found.is_empty() {
        println!("No USB drives or SD cards found");
    }
    for drive in found {
        println!("{}", line(&drive));
        for issue in drives::issues(&drive, None, None) {
            let kind = if issue.blocking { "blocked" } else { "warning" };
            println!("      {kind}: {}", issue.message);
        }
        if all {
            let contents = &drive.contents;
            println!(
                "      holds: {} partitions, {:.1} GB used. A copy needs {:.1} GB",
                contents.partitions,
                contents.used as f64 / 1e9,
                contents.least as f64 / 1e9,
            );
            for issue in drives::copy_from_issues(&drive) {
                let kind = if issue.blocking { "not copied" } else { "copy" };
                println!("      {kind}: {}", issue.message);
            }
        }
    }
}

fn line(drive: &Drive) -> String {
    format!(
        "{:>3}  {}  {:.1} GB  {}",
        drive.number,
        drive.name,
        drive.size as f64 / 1e9,
        drive.mounts.join(" ")
    )
}

fn flash(path: PathBuf, number: u32, no_verify: bool) -> Result<()> {
    let image = Image::open(&path)?;
    let drive = drives::find(number).ok_or("There is no drive with that number")?;
    println!("Image: {}\nDrive: {}", image.name(), line(&drive).trim());
    for issue in drives::issues(&drive, Some(&image), drives::disk_of_path(&path)) {
        if issue.blocking {
            return Err(issue.message.into());
        }
        println!("Warning: {}", issue.message);
    }
    if image.windows {
        println!("Warning: this looks like a Windows image, which usually needs a different tool");
    } else if !image.bootable {
        println!("Warning: this image has no boot sector, so a PC may not start from it");
    }
    print!("Everything on this drive will be erased. Type ERASE to continue: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != "ERASE" {
        return Err("Nothing was changed".into());
    }

    let control = Control::default();
    if no_verify {
        control.skip_verify();
    }
    let finished = AtomicBool::new(false);
    let summary = thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                let progress = control.progress();
                let phase = match progress.phase {
                    Phase::Preparing => "Preparing",
                    Phase::Writing => "Writing  ",
                    Phase::Verifying => "Verifying",
                    _ => "Finishing",
                };
                print!("\r{phase} {:>3.0}%", progress.fraction * 100.0);
                let _ = io::stdout().flush();
                thread::sleep(Duration::from_millis(250));
            }
        });
        let result = (|| -> Result<_> {
            let mut disk = RawDisk::erase(&drive)?;
            let summary = flash_core::flash(&image, &mut disk, &control)?;
            disk.finish();
            Ok(summary)
        })();
        finished.store(true, Ordering::Relaxed);
        result
    });
    println!();
    let summary = summary?;
    println!(
        "Done: {} bytes written{}",
        summary.bytes,
        if summary.verified {
            " and verified"
        } else {
            ", not verified"
        }
    );
    Ok(())
}
