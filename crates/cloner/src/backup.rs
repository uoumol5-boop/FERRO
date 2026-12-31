//! Saves a whole drive in one file, and fills a drive from such a file.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, ErrorKind};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

use clone_core::{
    Backup, BackupError, Info, Layout, MIB, Meter, New, Packer, Piece, Source, Style, copy,
    describe, is_damage, verify,
};
use drives::{Drive, RawDisk};
use flash_core::{AlignedBuf, Control, Phase};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_NO_BUFFERING, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
    FILE_SHARE_READ,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::boot::letter_name;
use crate::source::{Part, Raw, View, add_pieces, freeze, is_opened, parts};
use crate::sys::{self, Awake};
use crate::{
    Error, Job, Shaped, Summary, allow, arrange, arrange_with, first_start, outside, rename, stop,
    windows_on,
};

/// The end of the name of every backup.
pub const BACKUP: &str = "ferro";
/// Until it is complete and checked, a backup has another name. An older one with the same
/// name stays as it is until then.
const UNFINISHED: &str = "ferro-unfinished";

#[derive(Clone, Copy, Debug)]
pub struct Saved {
    /// Bytes the file takes.
    pub size: u64,
    pub verified: bool,
    /// Bytes of the drive that could not be read.
    pub damaged: u64,
    /// The drive is encrypted with BitLocker, and the backup is not.
    pub opened: bool,
}

/// Year, month, day, hour and minute.
pub fn now() -> [u16; 5] {
    // SAFETY: only asks for the time.
    let now = unsafe { GetLocalTime() };
    [now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute]
}

/// Tells what is in a backup, without reading all of it.
pub fn read_backup(file: &Path) -> Result<Info, Error> {
    let (mut reader, length) = Reader::open(file)?;
    describe(&mut reader, length).map_err(unreadable)
}

fn unreadable(error: BackupError) -> Error {
    stop(error.to_string())
}

/// Saves everything on a drive in a file. The drive is only read.
pub fn back_up(from: &Drive, file: &Path, control: &Control) -> Result<Saved, Error> {
    let _awake = Awake::new();
    if !file.is_absolute() || file.extension() != Some(OsStr::new(BACKUP)) {
        return Err(stop("This is not a name for a backup"));
    }
    sys::allow_all_files()?;
    let from = &from.again()?;
    allow(drives::copy_from_issues(from))?;
    if from.contents.locked.is_some() {
        return Err(stop("The drive is locked with BitLocker"));
    }
    let room = drives::room_of_path(file);
    let disks = drives::disks_of_path(file);
    allow(drives::backup_place_issues(from, &disks, room.as_ref()))?;

    let layout = drives::shape(from.number)
        .map_err(|_| drives::Error::Gone)?
        .layout;
    let mut parts = parts(from, &layout)?;
    let windows = windows_on(&parts);
    let none = vec![false; parts.len()];
    let _frozen = freeze(&mut parts, &none)?;
    let sector = u64::from(from.sector_size);
    let mut raw = Raw::drive(from.number)?;
    let read = flash_core::Error::ReadOld;
    let (first, mut pieces) = outside(&mut raw, &layout, sector).map_err(read)?;
    let opened = is_opened(&mut raw, &parts, sector);
    let mut sources: Vec<Box<dyn Source>> = vec![Box::new(raw)];
    for part in parts.iter().filter(|p| !p.partition.kind.is_empty()) {
        let start = part.partition.start;
        add_pieces(part, start, sector, &mut sources, &mut pieces).map_err(read)?;
    }
    let info = Info {
        name: from.name.clone(),
        size: from.size,
        sector: from.sector_size,
        made: now(),
        used: pieces.iter().map(|piece| piece.len).sum(),
        windows,
        ntfs: parts.iter().map(|part| part.ntfs).collect(),
        convertible: from.contents.convertible,
        first,
        layout,
    };
    if !info.makes_sense() {
        return Err(stop(
            "The partitions on this drive are not in order. It cannot be saved",
        ));
    }
    control.check()?;

    let unfinished = file.with_extension(UNFINISHED);
    let saved = save(&unfinished, &mut sources, &pieces, &info, control).and_then(|saved| {
        control.set_phase(Phase::Finishing);
        fs::rename(&unfinished, file).map_err(not_written)?;
        Ok(Saved { opened, ..saved })
    });
    if saved.is_err() {
        let _ = fs::remove_file(&unfinished);
    }
    saved
}

fn save(
    path: &Path,
    sources: &mut [Box<dyn Source>],
    pieces: &[Piece],
    info: &Info,
    control: &Control,
) -> Result<Saved, Error> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(not_written)?;
    }
    // Left over if Ferro was stopped at the wrong moment.
    let _ = fs::remove_file(path);
    // Only a file that did not exist before, so nothing else is ever written over.
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(not_written)?;
    let mut file = BufWriter::with_capacity(MIB as usize, file);
    let sector = info.sector as usize;
    let mut packer = Packer::new(&mut file, info.size, sector).map_err(not_written)?;
    let mut meter = Meter::new(control, Phase::Writing, info.used);
    let copied = copy(sources, pieces, &mut packer, &mut meter).map_err(|error| match error {
        flash_core::Error::WriteDrive(error) => not_written(error),
        error => error.into(),
    })?;
    let size = packer.finish(info).map_err(not_written)?;
    let file = file
        .into_inner()
        .map_err(|error| not_written(error.into_error()))?;
    file.sync_all().map_err(not_written)?;
    drop(file);

    let mut meter = Meter::new(control, Phase::Verifying, info.used);
    let mut backup = open(path)?;
    let verified =
        verify(&mut backup, &copied.checks, &mut meter).map_err(|error| match error {
            // The file was read, but not what was written to it.
            flash_core::Error::ReadDrive(error) if is_damage(&error) => {
                flash_core::Error::VerifyFailed
            }
            error => error,
        })?;
    Ok(Saved {
        size,
        verified,
        damaged: copied.damaged,
        opened: false,
    })
}

fn not_written(error: io::Error) -> Error {
    match error.kind() {
        ErrorKind::StorageFull => stop("There is not enough room for the backup"),
        ErrorKind::FileTooLarge => stop("The place for the backup cannot hold a file this big"),
        _ => stop(format!("Could not write the backup: {error}")),
    }
}

fn open(path: &Path) -> Result<Backup, Error> {
    let (reader, length) = Reader::open(path)?;
    Backup::open(Box::new(reader), length).map_err(unreadable)
}

/// Puts a backup on a drive. The backup is only read. `uefi` changes an old kind of drive
/// so that new PCs can start it. `erased` tells whether the drive has already lost what was
/// on it, also when this fails.
pub fn restore(
    file: &Path,
    to: &Drive,
    uefi: bool,
    control: &Control,
    erased: &mut bool,
) -> Result<Summary, Error> {
    let _awake = Awake::new();
    sys::allow_all_files()?;
    let to = &to.again()?;
    let backup = open(file)?;
    let info = backup.info.clone();
    let disks = drives::disks_of_path(file);
    allow(drives::restore_to_issues(to, Some(&info), &disks))?;

    let old = info.layout.partitions.iter().zip(&info.ntfs);
    let parts: Vec<Part> = old
        .map(|(partition, &ntfs)| Part {
            partition: partition.clone(),
            name: letter_name(&info.layout, partition),
            volume: None,
            ntfs,
            least: None,
            view: View::Whole,
        })
        .collect();
    let uefi = uefi && info.convertible;
    let Shaped {
        layout: shape,
        mut parts,
        windows,
        kept,
    } = Shaped::new(info.layout.clone(), parts, info.windows, uefi)?;
    let style = shape.style;
    let mut elsewhere = false;
    let new = match arrange(&parts, windows, style, to, false) {
        // Another drive of the PC may start this Windows. Then a drive of the same size has
        // no room for a start partition, and it does not need one if it stays the same.
        Err(error) => {
            if uefi || is_connected(&shape, to) {
                return Err(error);
            }
            elsewhere = true;
            arrange_with(&parts, windows, None, style, to, false).map_err(|_| error)?
        }
        new => new?,
    };
    let changed = style != info.layout.style;
    let pieces = pieces(&backup, &info.layout, &new, &kept, changed)?;
    let (layout, renamed) = if elsewhere {
        (same_names(&shape, &new), Vec::new())
    } else {
        rename(&shape, &parts, &new, windows)?
    };
    control.check()?;

    // Everything that can go wrong without touching the drive has been tried.
    let job = Job {
        to,
        control,
        layout: &layout,
        new: &new,
        windows,
        renamed: &renamed,
        first: &info.first,
        trusted: None,
        elsewhere,
        // It has been open since the backup was made.
        opened: false,
    };
    let disk = RawDisk::erase_for_restore(to, &info, &disks);
    let amounts = vec![0; parts.len()];
    let sources: Vec<Box<dyn Source>> = vec![Box::new(backup)];
    job.run(disk, erased, &mut parts, sources, &pieces, &amounts)
        .map_err(|error| match error {
            Error::Job(flash_core::Error::ReadOld(error)) => {
                stop(format!("Could not read the backup: {error}"))
            }
            error => error,
        })
}

/// True if a drive with this identity is in the PC, apart from the one that is erased.
/// Windows would switch one of the two off.
fn is_connected(old: &Layout, to: &Drive) -> bool {
    let others = drives::list().into_iter().filter(|d| d.number != to.number);
    others
        .filter_map(|drive| drives::layout(drive.number))
        .any(|layout| layout.id == old.id)
}

/// The old partitions in their new places, with the identity they had.
fn same_names(old: &Layout, new: &[New]) -> Layout {
    let mut layout = old.clone();
    for place in new {
        if let Some(partition) = place
            .from
            .and_then(|index| layout.partitions.get_mut(index))
        {
            partition.start = place.start;
            partition.size = place.size;
        }
    }
    layout
}

/// Everything in the backup and its place on the new drive. `kept` tells which of the old
/// partitions the new ones are, and `changed` that the new drive has another kind of table.
fn pieces(
    backup: &Backup,
    old: &Layout,
    new: &[New],
    kept: &[usize],
    changed: bool,
) -> Result<Vec<Piece>, Error> {
    let front = first_start(old);
    let mut pieces = Vec::new();
    for (at, len) in backup.places() {
        let end = at + len;
        let inside = |p: &clone_core::Partition| at >= p.start && at < p.end();
        let normal = |p: &clone_core::Partition| !p.kind.is_container() && inside(p);
        let to = if let Some(index) = old.partitions.iter().position(normal) {
            let partition = &old.partitions[index];
            new.iter()
                .find(|place| place.from.is_some_and(|from| kept[from] == index))
                .filter(|_| end <= partition.end())
                .map(|place| place.start + (at - partition.start))
        } else if old.style == Style::Mbr
            && (end <= front || old.partitions.iter().any(|p| inside(p) && end <= p.end()))
        {
            // The program in front of the first partition, and links inside a container.
            // A new kind of table has neither.
            if changed {
                continue;
            }
            Some(at)
        } else {
            None
        };
        pieces.push(Piece {
            source: 0,
            from: at,
            to: to.ok_or_else(|| unreadable(BackupError::Damaged))?,
            len,
        });
    }
    Ok(pieces)
}

/// Reads a file straight from its drive. Windows would otherwise answer from memory, and a
/// check would say nothing about the drive.
struct Reader {
    file: File,
    buf: AlignedBuf,
}

/// Reading without Windows' memory only works in steps of this size.
const STEP: usize = 4096;
const BUFFER: usize = 4 * 1024 * 1024 + 2 * STEP;

impl Reader {
    fn open(path: &Path) -> Result<(Self, u64), Error> {
        let failed = |error| unreadable(BackupError::Read(error));
        let with = |flags: u32| {
            OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ.0)
                .custom_flags(flags)
                .open(path)
        };
        let mut buf = AlignedBuf::new(BUFFER);
        let straight = with(FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_SEQUENTIAL_SCAN.0);
        let file = match straight {
            Ok(file) if file.seek_read(&mut buf[..STEP], 0).is_ok() => file,
            // Some places in the network do not allow it.
            _ => with(FILE_FLAG_SEQUENTIAL_SCAN.0).map_err(failed)?,
        };
        let length = file.metadata().map_err(failed)?.len();
        Ok((Self { file, buf }, length))
    }
}

impl Source for Reader {
    fn read_at(&mut self, mut offset: u64, mut data: &mut [u8]) -> io::Result<()> {
        while !data.is_empty() {
            let skip = (offset % STEP as u64) as usize;
            let wanted = (skip + data.len()).next_multiple_of(STEP).min(BUFFER);
            let start = offset - skip as u64;
            let got = self.file.seek_read(&mut self.buf[..wanted], start)?;
            if got <= skip {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            let length = (got - skip).min(data.len());
            let (now, rest) = data.split_at_mut(length);
            now.copy_from_slice(&self.buf[skip..skip + length]);
            data = rest;
            offset += length as u64;
        }
        Ok(())
    }
}
