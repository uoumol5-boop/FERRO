//! Notes what Ferro did, so a problem can be understood later. It stays on this PC, or on the
//! Ferro USB, and is never sent anywhere.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use drives::Drive;

use crate::job::{Picked, Report, Task};

/// The old one is thrown away when it gets bigger than this.
const LARGEST: u64 = 1024 * 1024;

/// Looked up only once, because later a drive may be in the middle of being written.
pub fn file() -> Option<PathBuf> {
    static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    FILE.get_or_init(find).clone()
}

fn find() -> Option<PathBuf> {
    if drives::rescue() {
        let usb = drives::ferro_usb().into_iter().next()?;
        return Some(PathBuf::from(format!(r"{}\Ferro\log.txt", usb.device)));
    }
    let own = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(own.join("Ferro").join("log.txt"))
}

/// Nothing stops when this does not work.
pub fn write(lines: &[String]) {
    let Some(file) = file().filter(|_| !lines.is_empty()) else {
        return;
    };
    if let Some(folder) = file.parent() {
        let _ = fs::create_dir_all(folder);
    }
    if fs::metadata(&file).is_ok_and(|about| about.len() > LARGEST) {
        let _ = fs::remove_file(&file);
    }
    let [year, month, day, hour, minute] = cloner::now();
    let mut text = String::new();
    for line in lines {
        text += &format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}  {line}\r\n");
    }
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(file) {
        let _ = log.write_all(text.as_bytes());
        // The PC is often turned off right after a job.
        let _ = log.sync_all();
    }
}

pub fn started(task: &Task, drives: &[Drive]) {
    let place = if drives::rescue() { "Ferro USB" } else { "Ferro" };
    let mut lines = vec![format!(
        "{place} {}: {}",
        env!("CARGO_PKG_VERSION"),
        name(task)
    )];
    lines.extend(drives.iter().map(about));
    write(&lines);
}

fn name(task: &Task) -> String {
    let drive = |drive: &Picked| format!("drive {} ({})", drive.number, drive.name);
    let way = |uefi: bool| if uefi { ", changed for UEFI" } else { "" };
    match task {
        Task::Image { path, drive: to } => format!("write {path} to {}", drive(to)),
        Task::Clone { from, to, uefi } => {
            format!("copy {} to {}{}", drive(from), drive(to), way(*uefi))
        }
        Task::Backup { from, file } => format!("back up {} to {file}", drive(from)),
        Task::Restore { file, to, uefi } => {
            format!("restore {file} to {}{}", drive(to), way(*uefi))
        }
        Task::FerroUsb { drive: to } => format!("make a Ferro USB of {}", drive(to)),
    }
}

/// Enough to see why a drive was treated the way it was, and nothing about the files on it.
fn about(drive: &Drive) -> String {
    let contents = &drive.contents;
    format!(
        "  drive {}: {}, {:?}, {} bytes, sectors of {}, {} partitions, {} used, needs {}{}{}{}{}{}",
        drive.number,
        drive.name,
        drive.bus,
        drive.size,
        drive.sector_size,
        contents.partitions,
        contents.used,
        contents.least,
        if drive.system { ", in use" } else { "" },
        if contents.windows { ", Windows" } else { "" },
        if contents.joined { ", special" } else { "" },
        if contents.locked.is_some() { ", locked" } else { "" },
        contents
            .unfit
            .map_or(String::new(), |unfit| format!(", not copied: {unfit:?}")),
    )
}

pub fn ended(report: &Report) {
    let line = match report {
        Report::Progress { .. } => return,
        Report::Flashed { verified, ejected } => {
            format!("written, checked: {verified}, ejected: {ejected}")
        }
        Report::Cloned {
            verified,
            damaged,
            skipped,
            starts,
            opened,
        } => format!(
            "copied, checked: {verified}, {damaged} bytes not readable, {skipped} files left \
             out, Windows: {starts:?}, was encrypted: {opened}"
        ),
        Report::Saved {
            size,
            verified,
            damaged,
            ..
        } => format!("saved, {size} bytes, checked: {verified}, {damaged} bytes not readable"),
        Report::Made {
            has_drivers,
            starts_old,
            ..
        } => format!("made, drivers: {has_drivers}, starts old PCs: {starts_old}"),
        Report::Failed {
            message,
            cancelled,
            erased,
        } => format!("stopped: {message}, cancelled: {cancelled}, erased: {erased}"),
    };
    write(&[line]);
}
