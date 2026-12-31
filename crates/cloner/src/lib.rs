//! Copies one drive to another, saves a drive in a file and puts it back, and makes a USB
//! that starts the PC into Ferro.

mod backup;
mod boot;
mod files;
mod snapshot;
mod source;
mod sys;
mod usb;

use std::ffi::OsStr;
use std::fs;
use std::io;

use clone_core::{
    EFI, Fill, Kind, Layout, MIB, Meter, New, Old, Partition, Piece, START_SIZE, Source, Style,
    copy, encode, format_fat32, plan, table_end, verify,
};
use drives::volume::{self, Access, Volume, ioctl, open};
use drives::{Drive, Issue, RawDisk};
use flash_core::{Control, Phase, Target};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceW, GetVolumeInformationW, SetVolumeLabelW,
};
use windows::Win32::System::Ioctl::FSCTL_EXTEND_VOLUME;
use windows::core::HSTRING;

use crate::boot::{Boot, Renamed, forget_sleep, letter_name, make_startable};
use crate::files::{Files, measure};
use crate::source::{Part, Raw, View, add_links, add_pieces, freeze, is_opened, parts};
use crate::sys::{Awake, Letter, get, new_guid, put, wait_for_volume};

pub use backup::{BACKUP, Saved, back_up, now, read_backup, restore};
pub use clone_core::Info;
pub use usb::{DRIVERS, Made, make_ferro_usb};

/// Windows gives a partition with this mark no drive letter and does not offer to format it.
const NO_LETTER: u64 = 1 << 63;
/// The PC needs this partition, so Windows does not let people delete it by accident.
const REQUIRED: u64 = 1;

/// Every message is written for the person using the app.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Drive(#[from] drives::Error),
    #[error(transparent)]
    Job(#[from] flash_core::Error),
    #[error("{0}")]
    Stopped(String),
}

impl Error {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Job(flash_core::Error::Cancelled))
    }
}

fn stop(message: impl Into<String>) -> Error {
    Error::Stopped(message.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starts {
    /// There is no Windows on it.
    NoWindows,
    Yes,
    /// Everything was copied, but Windows could not be told about its new drive.
    No,
    /// The files that start it are on another drive, as they were before.
    Elsewhere,
}

#[derive(Clone, Copy, Debug)]
pub struct Summary {
    pub bytes: u64,
    pub verified: bool,
    /// Bytes of the old drive that could not be read.
    pub damaged: u64,
    /// Files that could not be copied.
    pub skipped: u64,
    pub starts: Starts,
    /// The old drive was encrypted with BitLocker, and the new one is not.
    pub opened: bool,
}

/// Copies `from` to `to`. The old drive is only read. `uefi` changes an old kind of drive
/// so that new PCs can start it. `erased` tells whether the new one has already lost what
/// was on it, also when the copy fails.
pub fn clone_drive(
    from: &Drive,
    to: &Drive,
    uefi: bool,
    control: &Control,
    erased: &mut bool,
) -> Result<Summary, Error> {
    let _awake = Awake::new();
    sys::allow_all_files()?;
    let from = &from.again()?;
    let to = &to.again()?;
    allow(drives::copy_from_issues(from))?;
    allow(drives::copy_to_issues(to, Some(from)))?;
    if from.contents.locked.is_some() {
        return Err(stop("The old drive is locked with BitLocker"));
    }

    let sector = u64::from(from.sector_size);
    // Then nothing can be copied as it is, because a file system counts in sectors.
    let rebuild = from.sector_size != to.sector_size;
    let layout = drives::shape(from.number)
        .map_err(|_| drives::Error::Gone)?
        .layout;
    let parts = parts(from, &layout)?;
    let windows = windows_on(&parts);
    let Shaped {
        layout,
        mut parts,
        windows,
        ..
    } = Shaped::new(layout, parts, windows, uefi)?;
    let new = arrange(&parts, windows, layout.style, to, rebuild)?;
    let by_files = in_files(&new, parts.len());
    let _frozen = freeze(&mut parts, &by_files)?;

    // The first plan used a guess. Now every file is looked at.
    let mut amounts = Vec::new();
    for (part, by_files) in parts.iter_mut().zip(&by_files) {
        let mut bytes = 0;
        if let (true, View::Device(device)) = (by_files, &part.view) {
            let amount = measure(device, control)?;
            part.least = Some(amount.least);
            bytes = amount.bytes;
        }
        amounts.push(bytes);
    }
    let new = arrange(&parts, windows, layout.style, to, rebuild)?;
    for place in new.iter().filter(|place| place.fill == Fill::Files) {
        let view = place.from.map(|index| &parts[index].view);
        if !matches!(view, Some(View::Device(_))) {
            return Err(stop("The files on the old drive cannot be read"));
        }
    }

    let mut raw = Raw::drive(from.number)?;
    let read = flash_core::Error::ReadOld;
    let (first, mut pieces) = outside(&mut raw, &layout, sector).map_err(read)?;
    if rebuild {
        pieces.clear();
    }
    let opened = is_opened(&mut raw, &parts, sector);
    let mut sources: Vec<Box<dyn Source>> = vec![Box::new(raw)];
    for place in new.iter().filter(|place| place.fill == Fill::Blocks) {
        let Some(part) = place.from.map(|index| &parts[index]) else {
            continue;
        };
        add_pieces(part, place.start, sector, &mut sources, &mut pieces).map_err(read)?;
    }
    let (new_layout, renamed) = rename(&layout, &parts, &new, windows)?;
    control.check()?;

    // Everything that can go wrong without touching the new drive has been tried.
    let job = Job {
        to,
        control,
        layout: &new_layout,
        new: &new,
        windows,
        renamed: &renamed,
        first: &first,
        // Only right for the Windows that is running now.
        trusted: from.system.then(trusted_start_program).flatten(),
        elsewhere: false,
        opened,
    };
    let disk = RawDisk::erase_for_copy(to, from);
    job.run(disk, erased, &mut parts, sources, &pieces, &amounts)
}

/// The partition Windows is on.
fn windows_on(parts: &[Part]) -> Option<usize> {
    parts.iter().position(|part| {
        part.ntfs
            && part
                .volume
                .as_ref()
                .is_some_and(|(v, _)| drives::has_windows(&v.device))
    })
}

/// What is copied, in the shape it gets on the new drive.
struct Shaped {
    layout: Layout,
    parts: Vec<Part>,
    windows: Option<usize>,
    /// For every partition, its place in the list before that.
    kept: Vec<usize>,
}

impl Shaped {
    /// With `uefi`, an old kind of table becomes a new one. Containers only exist in the old
    /// one, and what is in them becomes normal.
    fn new(
        mut layout: Layout,
        mut parts: Vec<Part>,
        mut windows: Option<usize>,
        uefi: bool,
    ) -> Result<Self, Error> {
        let mut kept: Vec<usize> = (0..parts.len()).collect();
        if uefi && layout.style == Style::Mbr && windows.is_some() {
            kept.retain(|&index| !parts[index].partition.kind.is_container());
            parts.retain(|part| !part.partition.kind.is_container());
            windows = windows.and_then(|old| kept.iter().position(|&index| index == old));
            for (index, part) in parts.iter_mut().enumerate() {
                let partition = &mut part.partition;
                partition.attributes = if partition.kind.is_recovery() {
                    NO_LETTER | REQUIRED
                } else if partition.active && windows != Some(index) {
                    // It only held the files that start Windows the old way.
                    NO_LETTER
                } else {
                    0
                };
                partition.kind = partition.kind.in_gpt().ok_or_else(|| {
                    stop("One of the partitions on the old drive has no place on a new kind of drive")
                })?;
                partition.active = false;
                partition.logical = false;
            }
            layout.style = Style::Gpt;
            layout.partitions = parts.iter().map(|part| part.partition.clone()).collect();
        }
        Ok(Self {
            layout,
            parts,
            windows,
            kept,
        })
    }
}

/// Where the first partition starts, or a little earlier.
fn first_start(layout: &Layout) -> u64 {
    let starts = layout.partitions.iter().map(|p| p.start);
    starts.min().unwrap_or(0).min(MIB)
}

/// The first sector of a drive, and everything else that lies outside of its partitions.
fn outside(raw: &mut Raw, layout: &Layout, sector: u64) -> io::Result<(Vec<u8>, Vec<Piece>)> {
    let mut first = flash_core::AlignedBuf::new(sector as usize);
    raw.read_at(0, &mut first)?;
    let mut pieces = Vec::new();
    let front = first_start(layout);
    if layout.style == Style::Mbr && front > sector {
        // Linux keeps the program that starts it in front of the first partition.
        pieces.push(Piece {
            source: 0,
            from: sector,
            to: sector,
            len: front - sector,
        });
    }
    add_links(raw, layout, sector, &mut pieces)?;
    Ok((first.to_vec(), pieces))
}

/// Everything that is known before the new drive is erased.
struct Job<'a> {
    to: &'a Drive,
    control: &'a Control,
    layout: &'a Layout,
    new: &'a [New],
    windows: Option<usize>,
    renamed: &'a [Renamed],
    /// The first sector of the old drive.
    first: &'a [u8],
    /// A start program this PC trusts, if there is a better one than Windows would add.
    trusted: Option<Vec<u8>>,
    /// Another drive starts Windows, and nothing has to change for that.
    elsewhere: bool,
    /// The old drive was encrypted with BitLocker.
    opened: bool,
}

impl Job<'_> {
    /// Takes the drive that was just erased and fills it.
    fn run(
        &self,
        disk: Result<RawDisk, drives::Error>,
        erased: &mut bool,
        parts: &mut [Part],
        sources: Vec<Box<dyn Source>>,
        pieces: &[Piece],
        amounts: &[u64],
    ) -> Result<Summary, Error> {
        let mut disk = match disk {
            Ok(disk) => disk,
            Err(error) => {
                *erased = matches!(error, drives::Error::Io(_));
                return Err(error.into());
            }
        };
        *erased = true;
        let done = self.fill(&mut disk, parts, sources, pieces, amounts);
        if done.is_err() {
            // Half a copy is of no use, and Windows would show it as a normal drive.
            let _ = put(&mut disk, 0, &vec![0; MIB as usize]);
            let end = table_end(Style::Gpt, u64::from(self.to.sector_size));
            let _ = put(&mut disk, self.to.size - end, &vec![0; end as usize]);
            disk.refresh();
        }
        done
    }

    /// `amounts` are the bytes of every partition that is copied file by file.
    fn fill(
        &self,
        disk: &mut RawDisk,
        parts: &mut [Part],
        mut sources: Vec<Box<dyn Source>>,
        pieces: &[Piece],
        amounts: &[u64],
    ) -> Result<Summary, Error> {
        let Self {
            to,
            control,
            layout,
            new,
            windows,
            first,
            ..
        } = *self;
        let sector = u64::from(to.sector_size);
        let by_files = in_files(new, parts.len());
        let blocks: u64 = pieces.iter().map(|piece| piece.len).sum();
        let files: u64 = amounts
            .iter()
            .zip(&by_files)
            .filter(|(_, by)| **by)
            .map(|(n, _)| n)
            .sum();
        let bytes = blocks + files;
        let mut meter = Meter::new(control, Phase::Writing, bytes);

        // Files need a real volume, so these partitions are shown to Windows first. The others
        // stay hidden until they are complete, or Windows would start to use them.
        let mut trees = Vec::new();
        if by_files.contains(&true) {
            let mut early = layout.clone();
            if early.style == Style::Gpt {
                early
                    .partitions
                    .iter_mut()
                    .for_each(|p| p.attributes |= NO_LETTER);
            }
            let shown = |index: usize| new[index].fill == Fill::Files;
            write_table(disk, &early, to, first, shown)?;
            disk.refresh();
            for place in new.iter().filter(|place| place.fill == Fill::Files) {
                let Some(View::Device(old)) = place.from.map(|index| &parts[index].view) else {
                    return Err(stop("The files on the old drive cannot be read"));
                };
                let volume = wait_for_volume(to.number, place.start)?;
                format_ntfs(&volume, old, to.sector_size)?;
                let mut tree = Files::new(old, &volume.device);
                tree.copy(&mut meter)?;
                trees.push(tree);
            }
        }
        let copied = copy(&mut sources, pieces, disk, &mut meter)?;

        let mut meter = Meter::new(control, Phase::Verifying, bytes);
        let mut verified = verify(disk, &copied.checks, &mut meter)?;
        for tree in &mut trees {
            verified = verified && tree.verify(&mut meter)?;
        }

        control.set_phase(Phase::Finishing);
        for (index, place) in new.iter().enumerate() {
            match place.fill {
                Fill::Blocks => move_start(disk, place, parts, sector)?,
                Fill::Start => {
                    let serial =
                        u32::from_le_bytes(new_guid()?[..4].try_into().unwrap_or_default());
                    let start = place.start / sector;
                    let size = layout.partitions[index].size;
                    for (at, bytes) in
                        format_fat32(size, sector as u32, start, serial, b"SYSTEM     ")
                    {
                        put(disk, place.start + at, &bytes)?;
                    }
                }
                Fill::Nothing | Fill::Files => {}
            }
        }
        write_table(disk, layout, to, first, |_| true)?;
        // The old drive is no longer needed. Windows may use it again.
        drop(sources);
        for part in parts.iter_mut() {
            part.view = View::Whole;
        }
        disk.refresh();

        grow(to, new, parts, sector);
        let mut starts = Starts::NoWindows;
        if let Some(windows) = windows {
            starts = if self.elsewhere {
                let place = new.iter().find(|place| place.from == Some(windows));
                let start = place.map_or(0, |place| place.start);
                if let Ok(volume) = wait_for_volume(to.number, start) {
                    forget_sleep(&format!(r"{}\", volume.device));
                }
                Starts::Elsewhere
            } else {
                match self.start_windows(windows) {
                    Ok(()) => Starts::Yes,
                    Err(error) => {
                        control.note(format!("Windows was not made to start: {error}"));
                        Starts::No
                    }
                }
            };
        }
        for volume in volume::list().iter().filter(|v| v.is_on(to.number)) {
            if let Ok(file) = open(&volume.device, Access::Write, 0) {
                let _ = file.sync_all();
            }
        }
        Ok(Summary {
            bytes,
            verified,
            damaged: copied.damaged,
            skipped: trees.iter().map(|tree| tree.skipped).sum(),
            starts,
            opened: self.opened,
        })
    }

    fn start_windows(&self, windows: usize) -> Result<(), Error> {
        let uefi = self.layout.style == Style::Gpt;
        if !uefi && self.to.sector_size != 512 {
            return Err(stop("PCs without UEFI only start from drives with small sectors"));
        }
        let place = self.new.iter().find(|place| place.from == Some(windows));
        let main = place.map_or(0, |place| place.start);
        let start = self
            .layout
            .partitions
            .iter()
            .find(|p| if uefi { p.kind.is_efi() } else { p.active })
            .map_or(main, |p| p.start);
        let windows = wait_for_volume(self.to.number, main)?;
        let start = wait_for_volume(self.to.number, start)?;
        let others: Vec<Volume> = volume::list()
            .into_iter()
            .filter(|v| v.is_on(self.to.number) && v.device != windows.device)
            .filter(|v| drives::has_windows(&v.device))
            .collect();
        make_startable(&Boot {
            windows: &windows,
            others: &others,
            start: &start,
            uefi,
            renamed: self.renamed,
            trusted: self.trusted.as_deref(),
        })
    }
}

fn allow(issues: Vec<Issue>) -> Result<(), Error> {
    match issues.into_iter().find(|issue| issue.blocking) {
        Some(issue) => Err(drives::Error::NotAllowed(issue.message).into()),
        None => Ok(()),
    }
}

/// Decides where everything goes on the new drive. If nothing on the old one could start
/// its Windows, the new one gets a start partition.
fn arrange(
    parts: &[Part],
    windows: Option<usize>,
    style: Style,
    to: &Drive,
    rebuild: bool,
) -> Result<Vec<New>, Error> {
    let can_start = style != Style::Gpt || parts.iter().any(|part| part.partition.kind.is_efi());
    let start = (windows.is_some() && !can_start).then_some(START_SIZE);
    arrange_with(parts, windows, start, style, to, rebuild)
}

fn arrange_with(
    parts: &[Part],
    windows: Option<usize>,
    start: Option<u64>,
    style: Style,
    to: &Drive,
    rebuild: bool,
) -> Result<Vec<New>, Error> {
    let old: Vec<Old> = parts
        .iter()
        .map(|part| Old {
            partition: &part.partition,
            least: part.least,
            way: part.way(rebuild),
        })
        .collect();
    let largest = || {
        let ntfs = parts.iter().enumerate().filter(|(_, part)| part.ntfs);
        ntfs.max_by_key(|(_, part)| part.partition.size)
            .map(|(index, _)| index)
    };
    let main = windows.or_else(largest);
    let sector = u64::from(to.sector_size);
    plan(&old, main, start, style, to.size, sector).map_err(|needed| {
        let gigabytes = (needed as f64 / 1e9).ceil();
        stop(format!(
            "The new drive is too small. It needs {gigabytes} GB or more"
        ))
    })
}

fn in_files(new: &[New], count: usize) -> Vec<bool> {
    let mut by_files = vec![false; count];
    for place in new.iter().filter(|place| place.fill == Fill::Files) {
        if let Some(index) = place.from {
            by_files[index] = true;
        }
    }
    by_files
}

/// Gives the new drive its own identity. Windows switches off a drive that has the same one
/// as another drive in the PC.
fn rename(
    old: &Layout,
    parts: &[Part],
    new: &[New],
    windows: Option<usize>,
) -> Result<(Layout, Vec<Renamed>), Error> {
    let gpt = old.style == Style::Gpt;
    let mut layout = Layout {
        style: old.style,
        id: new_guid()?,
        partitions: Vec::new(),
    };
    if !gpt {
        layout.id[4..].fill(0);
    }
    let has_active = old.partitions.iter().any(|p| p.active);
    let mut renamed = Vec::new();
    for place in new {
        let Some(index) = place.from else {
            let mut name = [0; 36];
            for (to, letter) in name.iter_mut().zip("EFI system partition".encode_utf16()) {
                *to = letter;
            }
            layout.partitions.push(Partition {
                start: place.start,
                size: place.size,
                kind: Kind::Gpt(EFI),
                id: new_guid()?,
                attributes: NO_LETTER,
                name,
                active: false,
                logical: false,
            });
            continue;
        };
        let mut partition = old.partitions[index].clone();
        partition.start = place.start;
        partition.size = place.size;
        if !gpt {
            partition.id = [0; 16];
        } else if partition.kind.is_windows() {
            partition.id = new_guid()?;
        }
        // The part that starts Windows was on another drive.
        partition.active |= !gpt && !has_active && windows == Some(index);
        renamed.push((parts[index].name.clone(), letter_name(&layout, &partition)));
        layout.partitions.push(partition);
    }
    Ok((layout, renamed))
}

fn write_table(
    disk: &mut RawDisk,
    layout: &Layout,
    to: &Drive,
    first: &[u8],
    shown: impl Fn(usize) -> bool,
) -> Result<(), Error> {
    for (at, bytes) in encode(layout, to.size, u64::from(to.sector_size), first, shown) {
        put(disk, at, &bytes)?;
        if get(disk, at, bytes.len())? != bytes {
            return Err(flash_core::Error::VerifyFailed.into());
        }
    }
    disk.flush().map_err(flash_core::Error::WriteDrive)?;
    Ok(())
}

/// A file system notes where on the drive it starts, and NTFS keeps a copy of its first
/// sector at the end. Both are written again for the new place.
fn move_start(disk: &mut RawDisk, place: &New, parts: &[Part], sector: u64) -> Result<(), Error> {
    let mut first = get(disk, place.start, sector as usize)?;
    let ntfs = &first[3..11] == b"NTFS    ";
    let fat32 = &first[82..87] == b"FAT32";
    if !ntfs && !fat32 && &first[54..58] != b"FAT1" {
        return Ok(());
    }
    first[28..32].copy_from_slice(&((place.start / sector) as u32).to_le_bytes());
    put(disk, place.start, &first)?;
    let copy = if ntfs {
        let count = u64::from_le_bytes(first[40..48].try_into().unwrap_or_default());
        let old = place.from.map_or(0, |index| parts[index].partition.size);
        Some(count * sector).filter(|at| at + sector <= old)
    } else {
        fat32.then_some(6 * sector)
    };
    if let Some(at) = copy {
        put(disk, place.start + at, &first)?;
    }
    Ok(())
}

/// Lets NTFS use the space its partition has won. If this fails, everything is still there
/// and the space can be added later in Windows.
fn grow(to: &Drive, new: &[New], parts: &[Part], sector: u64) {
    for place in new.iter().filter(|place| place.fill == Fill::Blocks) {
        let Some(part) = place.from.map(|index| &parts[index]) else {
            continue;
        };
        if !part.ntfs || place.size <= part.partition.size {
            continue;
        }
        let Ok(volume) = wait_for_volume(to.number, place.start) else {
            continue;
        };
        let Ok(file) = open(&volume.device, Access::Write, 0) else {
            continue;
        };
        let sectors = (place.size / sector) as i64;
        for wanted in [sectors, sectors - 1] {
            if ioctl(&file, FSCTL_EXTEND_VOLUME, &wanted.to_le_bytes(), &mut []).is_ok() {
                break;
            }
        }
    }
}

/// The program that starts Windows on this PC right now. This PC trusts it for sure.
fn trusted_start_program() -> Option<Vec<u8>> {
    let device = drives::boot_partition()?;
    fs::read(format!(
        r"\\?\GLOBALROOT{device}\EFI\Microsoft\Boot\bootmgfw.efi"
    ))
    .ok()
}

/// Makes an empty volume with the same name and block size as the old one.
fn format_ntfs(new: &Volume, old: &str, sector: u32) -> Result<(), Error> {
    let root = HSTRING::from(format!(r"{old}\"));
    let mut name = [0u16; 64];
    let (mut sectors, mut bytes) = (8, 512);
    // SAFETY: every buffer outlives the calls.
    unsafe {
        let _ = GetVolumeInformationW(&root, Some(&mut name), None, None, None, None);
        let _ = GetDiskFreeSpaceW(&root, Some(&mut sectors), Some(&mut bytes), None, None);
    }
    let cluster = match (sectors * bytes).max(sector) {
        size @ 512..=8192 => size.to_string(),
        size => format!("{}K", size / 1024),
    };
    let letter = Letter::of(new)?;
    let size = format!("/A:{cluster}");
    let words = [
        letter.short(),
        "/FS:NTFS",
        "/Q",
        "/Y",
        "/V:Ferro",
        "/S:enable",
        &size,
    ];
    let done = sys::run("format.com", &words.map(OsStr::new))
        .map_err(|e| stop(format!("Could not run format: {e}")))?;
    if !done.status.success() {
        return Err(stop("Windows could not format the new drive"));
    }
    // SAFETY: both names outlive the call.
    let _ = unsafe {
        SetVolumeLabelW(
            &HSTRING::from(&letter.root),
            &HSTRING::from(volume::text(&name)),
        )
    };
    Ok(())
}
