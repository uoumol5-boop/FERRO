use clone_core::Info;
use flash_core::{Image, ImageSize};

use crate::contents::Unfit;
use crate::disk::Bus;
use crate::volume::Room;
use crate::{Drive, rescue};

/// Above this, a "USB stick" is often somebody's backup drive.
const LARGE: u64 = 128_000_000_000;
/// The recovery system, Ferro and drivers.
const FERRO_USB: u64 = 2_000_000_000;
/// The biggest file FAT32 can hold.
const FAT32_FILE: u64 = 4 * 1024 * 1024 * 1024 - 1;
/// No backup gets smaller than a fifth of the files in it, except by luck.
const PACKED: u64 = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub blocking: bool,
    pub message: String,
}

#[derive(Default)]
struct Issues(Vec<Issue>);

impl Issues {
    fn stop(&mut self, message: impl Into<String>) {
        self.0.push(Issue {
            blocking: true,
            message: message.into(),
        });
    }
    fn warn(&mut self, message: impl Into<String>) {
        self.0.push(Issue {
            blocking: false,
            message: message.into(),
        });
    }
}

/// Problems with writing this image to this drive, worst first.
pub fn issues(drive: &Drive, image: Option<&Image>, image_disk: Option<u32>) -> Vec<Issue> {
    let mut found = usb_only(drive);
    if image_disk == Some(drive.number) {
        found.stop("The image is stored on this drive");
    }
    if let Some(image) = image {
        if drive.size < image.size.minimum() {
            found.stop("Too small for this image");
        } else if matches!(image.size, ImageSize::AtLeast(_)) && drive.size / 4 < image.file_size {
            found.warn("May be too small once the image is unpacked");
        }
    }
    warn_large(drive, &mut found);
    found.0
}

/// Problems with turning this drive into a Ferro USB.
pub fn ferro_usb_issues(drive: &Drive) -> Vec<Issue> {
    let mut found = usb_only(drive);
    if drive.size < FERRO_USB {
        found.stop("Too small. It needs 2 GB or more");
    }
    if drive.sector_size != 512 {
        found.stop("A PC cannot start from this kind of drive");
    }
    warn_large(drive, &mut found);
    found.0
}

fn usb_only(drive: &Drive) -> Issues {
    let mut found = Issues::default();
    check_ejected(drive, &mut found);
    if drive.system {
        found.stop("Windows is on this drive");
    } else if !drive.external() {
        found.stop("This drive is built into the PC");
    }
    if drive.read_only {
        found.stop("This drive is locked against writing");
    }
    found
}

fn check_ejected(drive: &Drive, found: &mut Issues) {
    if drive.ejected {
        found.stop("Ejected. Unplug it and plug it back in");
    }
}

fn warn_large(drive: &Drive, found: &mut Issues) {
    if drive.size > LARGE {
        found.warn("Large. Make sure it is not a backup drive");
    }
}

/// Problems with copying from this drive. It is only read, so any drive may be chosen.
pub fn copy_from_issues(drive: &Drive) -> Vec<Issue> {
    let mut found = Issues::default();
    check_ejected(drive, &mut found);
    if drive.system && rescue() {
        found.stop("Ferro runs from this one");
    } else if let Some(unfit) = drive.contents.unfit {
        found.stop(match unfit {
            Unfit::Empty => "Windows sees nothing on it",
            Unfit::Shared => "Part of a volume on several drives",
            Unfit::Pooled => "Part of a pool. Pick the pool instead",
            Unfit::Hidden => "Windows cannot open this dynamic drive",
        });
    } else if drive.contents.locked.is_some() {
        if rescue() {
            found.warn("Locked with BitLocker");
        } else {
            found.stop("Locked. Open it in Windows first");
        }
    } else if drive.contents.gaps {
        found.warn("Some of it is free, or cannot be read");
    } else if drive.contents.windows {
        found.warn(if drive.system {
            "Windows runs from this one"
        } else {
            "Windows is on it"
        });
    }
    found.0
}

/// Problems with erasing this drive to copy another one to it, worst first.
pub fn copy_to_issues(drive: &Drive, from: Option<&Drive>) -> Vec<Issue> {
    let mut found = Issues::default();
    if from.is_some_and(|from| from.number == drive.number) {
        found.stop("You copy from this one. It is never erased");
    }
    keep_running(
        drive,
        "This PC needs it to run. It is never erased",
        &mut found,
    );
    if let Some(from) = from {
        // Its files can still be copied when the drives count in different sectors.
        let sector = if from.contents.movable {
            drive.sector_size
        } else {
            from.sector_size
        };
        let fits = has_room(drive, sector, from.contents.least, &mut found);
        if fits && drive.size < from.size {
            found.warn("Smaller drive. Copying takes longer");
        } else if fits && drive.sector_size != from.sector_size {
            found.warn("Other sector size. Copying takes longer");
        }
    }
    found.0
}

/// Problems with erasing this drive to put a backup on it, worst first. `disks` are the
/// ones the backup is stored on.
pub fn restore_to_issues(drive: &Drive, backup: Option<&Info>, disks: &[u32]) -> Vec<Issue> {
    let mut found = Issues::default();
    if disks.contains(&drive.number) {
        found.stop("The backup is on this one. It is never erased");
    }
    keep_running(
        drive,
        "Windows runs from it. Use a Ferro USB",
        &mut found,
    );
    if let Some(backup) = backup {
        has_room(drive, backup.sector, backup.least(), &mut found);
    }
    found.0
}

/// Only this lets a drive inside the PC be erased, so it never lets the running system
/// through.
fn keep_running(drive: &Drive, why: &str, found: &mut Issues) {
    check_ejected(drive, found);
    if drive.system {
        found.stop(if rescue() {
            "Ferro runs from this one"
        } else {
            why
        });
    }
    if drive.bus == Bus::Pool || drive.contents.unfit == Some(Unfit::Pooled) {
        found.stop("Part of a storage pool. It is never erased");
    } else if drive.contents.joined {
        found.stop("Dynamic drive. It is never erased");
    }
    if drive.read_only {
        found.stop("This drive is locked against writing");
    }
}

fn has_room(drive: &Drive, sector: u32, least: u64, found: &mut Issues) -> bool {
    if sector != drive.sector_size {
        found.stop("Other sector size. It cannot hold the copy");
        false
    } else if drive.size < least {
        let gigabytes = (least as f64 / 1e9).ceil();
        found.stop(format!("Too small. It has to be {gigabytes} GB or more"));
        false
    } else {
        true
    }
}

/// Problems with saving a backup of a drive in a place on these disks.
pub fn backup_place_issues(from: &Drive, disks: &[u32], room: Option<&Room>) -> Vec<Issue> {
    let mut found = Issues::default();
    if disks.contains(&from.number) {
        found.stop("This is the drive you back up");
    }
    let used = from.contents.used;
    if let Some(room) = room {
        if room.system.starts_with("FAT") && used > FAT32_FILE {
            found.stop("FAT32 cannot hold a file this big");
        } else if room.free < used / PACKED {
            found.stop("Too full for this backup");
        } else if room.free < used {
            let gigabytes = (used as f64 / 1e9).ceil();
            found.warn(format!("May be too full. It can need {gigabytes} GB"));
        }
    }
    found.0
}
