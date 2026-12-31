//! The old drive: its partitions, a view of each that does not change, and what is in use.

use std::fs::File;
use std::io;
use std::os::windows::fs::{FileExt, MetadataExt};

use clone_core::{Layout, Partition, Piece, Source, Way};
use drives::volume::{self, Access, Room, Volume, ioctl, open, u32_at};
use drives::{Drive, least_size};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_NO_BUFFERING,
    FILE_FLAG_SEQUENTIAL_SCAN, GetDiskFreeSpaceW,
};
use windows::Win32::System::Ioctl::{
    FSCTL_ALLOW_EXTENDED_DASD_IO, FSCTL_GET_NTFS_VOLUME_DATA, FSCTL_GET_RETRIEVAL_POINTERS,
    FSCTL_GET_VOLUME_BITMAP,
};
use windows::core::HSTRING;

use crate::boot::letter_name;
use crate::snapshot::Frozen;
use crate::{Error, stop};

const FSCTL_GET_RETRIEVAL_POINTER_BASE: u32 = 0x0009_0234;
const ERROR_MORE_DATA: i32 = 234;
/// Reading across a small gap is faster than going around it.
const GAP: u64 = 256 * 1024;
/// Files that Windows fills again when it starts. They can be as big as the memory of the PC.
/// The last one also holds a Windows that sleeps, and a copy must never wake up from it.
const REFILLED: [&str; 3] = ["pagefile.sys", "swapfile.sys", "hiberfil.sys"];
/// Their start is written with zeros, so nothing takes them for something useful.
const BLANK: u64 = 64 * 1024;

/// How a partition is read.
pub enum View {
    /// Straight from the drive, everything in it.
    Whole,
    /// Nothing else can use the volume until the file is closed.
    Locked(File),
    /// The volume or its frozen picture, by name.
    Device(String),
}

pub struct Part {
    pub partition: Partition,
    /// What the old Windows calls it in its list of drive letters.
    pub name: Vec<u8>,
    /// Only when Windows knows its file system.
    pub volume: Option<(Volume, Room)>,
    pub ntfs: bool,
    pub least: Option<u64>,
    pub view: View,
}

impl Part {
    /// How it gets to the new drive. `rebuild` is for one with sectors of another size.
    pub fn way(&self, rebuild: bool) -> Way {
        if !rebuild || self.partition.kind.is_empty() {
            Way::Any
        } else if self.partition.kind.is_efi() {
            Way::Start
        } else {
            Way::Files
        }
    }
}

pub fn parts(drive: &Drive, layout: &Layout) -> Result<Vec<Part>, Error> {
    let mut volumes = volume::list();
    layout
        .partitions
        .iter()
        .map(|partition| {
            let place = volumes
                .iter()
                .position(|v| v.lies_at(drive.number, partition.start));
            let mut known = None;
            let in_pieces = place.is_some_and(|place| volumes[place].places.len() > 1);
            // The files that start Windows are always in use, so that partition is read whole.
            if let (Some(place), false) = (place, partition.kind.is_efi()) {
                let volume = volumes.swap_remove(place);
                match volume::room(&volume.device) {
                    Ok(room) => known = Some((volume, room)),
                    Err(error) if volume::is_locked(&error) => {
                        return Err(stop("The old drive is locked with BitLocker"));
                    }
                    Err(_) => {}
                }
            }
            if in_pieces && known.is_none() {
                // Only Windows knows how the pieces belong together.
                return Err(stop("Windows cannot read one of the volumes on the old drive"));
            }
            let ntfs = known.as_ref().filter(|(_, room)| room.system == "NTFS");
            Ok(Part {
                partition: partition.clone(),
                name: letter_name(layout, partition),
                ntfs: ntfs.is_some(),
                least: ntfs.map(|(_, room)| least_size(room.used())),
                volume: known,
                view: View::Whole,
            })
        })
        .collect()
}

/// Chooses a view for every partition. `by_files` tells which ones are copied file by file,
/// which is not possible on a locked volume. Keep the result for as long as the views are used.
pub fn freeze(parts: &mut [Part], by_files: &[bool]) -> Result<Option<Frozen>, Error> {
    let mut busy = Vec::new();
    for (index, part) in parts.iter_mut().enumerate() {
        let Some((volume, room)) = &part.volume else {
            continue;
        };
        if drives::rescue() {
            // Nothing else is running.
            part.view = View::Device(volume.device.clone());
            continue;
        }
        if !by_files[index] {
            match volume::lock(&volume.device, Access::Read, 4) {
                Ok(file) => {
                    part.view = View::Locked(file);
                    continue;
                }
                Err(drives::Error::InUse) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if !matches!(room.system.as_str(), "NTFS" | "ReFS") {
            return Err(stop(
                "A file on the old drive is open. Close it and try again",
            ));
        }
        busy.push((index, volume.device.clone()));
    }
    if busy.is_empty() {
        return Ok(None);
    }
    let names: Vec<&str> = busy.iter().map(|(_, name)| name.as_str()).collect();
    let frozen = Frozen::take(&names).map_err(|error| {
        let code = error.code().0;
        stop(format!(
            "Windows could not freeze the old drive ({code:X}). Restart the PC and try again"
        ))
    })?;
    for ((index, _), device) in busy.iter().zip(&frozen.devices) {
        parts[*index].view = View::Device(device.clone());
    }
    Ok(Some(frozen))
}

pub struct Raw(File);

impl Raw {
    pub fn drive(number: u32) -> Result<Self, Error> {
        Ok(Self(
            open_raw(&Drive::path(number)).map_err(flash_core::Error::ReadOld)?,
        ))
    }
}

fn open_raw(path: &str) -> io::Result<File> {
    open(
        path,
        Access::Read,
        FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_SEQUENTIAL_SCAN.0,
    )
}

impl Source for Raw {
    fn read_at(&mut self, mut offset: u64, mut data: &mut [u8]) -> io::Result<()> {
        while !data.is_empty() {
            match self.0.seek_read(data, offset)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => {
                    data = &mut data[n..];
                    offset += n as u64;
                }
            }
        }
        Ok(())
    }
}

/// True if one of these is encrypted with BitLocker and open. Its copy is not encrypted.
pub fn is_opened(raw: &mut Raw, parts: &[Part], sector: u64) -> bool {
    let mut first = flash_core::AlignedBuf::new(sector as usize);
    let known = parts.iter().filter(|part| part.volume.is_some());
    known.map(|part| part.partition.start).any(|start| {
        raw.read_at(start, &mut first).is_ok() && &first[3..11] == b"-FVE-FS-"
    })
}

struct Zeros;

impl Source for Zeros {
    fn read_at(&mut self, _: u64, data: &mut [u8]) -> io::Result<()> {
        data.fill(0);
        Ok(())
    }
}

/// Adds everything that has to be copied from a partition to its new place. The first
/// source must be the whole drive.
pub fn add_pieces(
    part: &Part,
    to: u64,
    sector: u64,
    sources: &mut Vec<Box<dyn Source>>,
    pieces: &mut Vec<Piece>,
) -> io::Result<()> {
    let size = part.partition.size;
    let file = match &part.view {
        View::Whole => {
            pieces.push(Piece {
                source: 0,
                from: part.partition.start,
                to,
                len: size,
            });
            return Ok(());
        }
        // Only the file that holds the lock can read.
        View::Locked(file) => file.try_clone()?,
        View::Device(device) => open_raw(device)?,
    };
    let _ = ioctl(&file, FSCTL_ALLOW_EXTENDED_DASD_IO, &[], &mut []);
    let Some((volume, room)) = &part.volume else {
        return Ok(());
    };
    let source = sources.len();
    let mut used = in_use(&file, volume, &room.system, size, sector)?;
    if let (true, View::Device(device)) = (part.ntfs, &part.view) {
        for name in REFILLED {
            // One that is not there, or that does not tell its place, is copied like all others.
            let places = places_of_file(&format!(r"{device}\{name}"), &file).unwrap_or_default();
            let Some(&(start, end)) = places.first().filter(|_| fits(&places, size)) else {
                continue;
            };
            used = without(&used, &places);
            pieces.push(Piece {
                source: source + 1,
                from: 0,
                to: to + start,
                len: (end - start).min(BLANK),
            });
        }
    }
    for (start, end) in used {
        pieces.push(Piece {
            source,
            from: start,
            to: to + start,
            len: end - start,
        });
    }
    sources.push(Box::new(Raw(file)));
    sources.push(Box::new(Zeros));
    Ok(())
}

fn fits(places: &[(u64, u64)], size: u64) -> bool {
    places.iter().all(|&(start, end)| start < end && end <= size)
}

/// Where the content of one of Windows' own files lies on its volume, as start and end.
/// Nothing if it is an ordinary file that only has the same name.
fn places_of_file(path: &str, volume: &File) -> io::Result<Vec<(u64, u64)>> {
    let mut data = [0; 128];
    ioctl(volume, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut data)?;
    let cluster = u64::from(u32_at(&data, 44));
    let file = open(path, Access::Ask, FILE_FLAG_BACKUP_SEMANTICS.0)?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_SYSTEM.0 == 0 {
        return Ok(Vec::new());
    }
    let mut found: Vec<(u64, u64)> = Vec::new();
    let mut out = vec![0; 64 * 1024];
    let mut next = 0u64;
    loop {
        let asked = ioctl(&file, FSCTL_GET_RETRIEVAL_POINTERS, &next.to_le_bytes(), &mut out);
        let more = match asked {
            Ok(_) => false,
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA) => true,
            Err(error) => return Err(error),
        };
        let u64_at = |at| u64::from(u32_at(&out, at)) | u64::from(u32_at(&out, at + 4)) << 32;
        let count = (u32_at(&out, 0) as usize).min((out.len() - 16) / 16);
        let mut from = u64_at(8);
        for index in 0..count {
            let (to, place) = (u64_at(16 + index * 16), u64_at(24 + index * 16));
            // A hole has no place.
            if place != u64::MAX && to > from {
                found.push((place * cluster, (place + to - from) * cluster));
            }
            from = to;
        }
        if !more {
            return Ok(found);
        }
        if from <= next {
            return Err(io::Error::other("the list of places is not complete"));
        }
        next = from;
    }
}

/// Cuts places out of the parts that are in use. The parts are in order.
fn without(used: &[(u64, u64)], places: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut places = places.to_vec();
    places.sort_unstable();
    let mut left = Vec::new();
    for &(mut start, end) in used {
        for &(from, to) in places.iter().filter(|place| place.0 < end) {
            if to <= start {
                continue;
            }
            if from > start {
                left.push((start, from));
            }
            start = start.max(to).min(end);
        }
        if start < end {
            left.push((start, end));
        }
    }
    left
}

/// The parts of a volume that hold something, as start and end.
fn in_use(
    file: &File,
    volume: &Volume,
    system: &str,
    size: u64,
    sector: u64,
) -> io::Result<Vec<(u64, u64)>> {
    // Clusters are counted from here. Everything in front of them is in use.
    let (base, cluster) = match system {
        "NTFS" => {
            let mut data = [0; 128];
            ioctl(file, FSCTL_GET_NTFS_VOLUME_DATA, &[], &mut data)?;
            (0, u64::from(u32_at(&data, 44)))
        }
        "FAT" | "FAT32" | "exFAT" => {
            let mut data = [0; 8];
            ioctl(file, FSCTL_GET_RETRIEVAL_POINTER_BASE, &[], &mut data)?;
            let base = u64::from(u32_at(&data, 0)) | u64::from(u32_at(&data, 4)) << 32;
            // Not possible to ask on a locked volume, so its own first sector tells it.
            (base * sector, fat_cluster(file, volume, sector)?)
        }
        _ => return Ok(vec![(0, size)]),
    };
    if cluster == 0 || base >= size {
        return Ok(vec![(0, size)]);
    }

    let mut found: Vec<(u64, u64)> = vec![(0, base.max(sector))];
    let mut add = |from: u64, to: u64| {
        let (from, to) = (
            (base + from * cluster).min(size),
            (base + to * cluster).min(size),
        );
        match found.last_mut() {
            Some(last) if from <= last.1 + GAP => last.1 = last.1.max(to),
            _ if from < to => found.push((from, to)),
            _ => {}
        }
    };
    let mut out = vec![0; 1024 * 1024];
    let mut next = 0u64;
    let mut open: Option<u64> = None;
    loop {
        let length = match ioctl(file, FSCTL_GET_VOLUME_BITMAP, &next.to_le_bytes(), &mut out) {
            Ok(length) => length,
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA) => out.len(),
            Err(error) => return Err(error),
        };
        let u64_at = |at| u64::from(u32_at(&out, at)) | u64::from(u32_at(&out, at + 4)) << 32;
        let (start, left) = (u64_at(0), u64_at(8));
        let count = (length.saturating_sub(16) as u64 * 8).min(left);
        if start != next || count == 0 {
            return Err(io::Error::other("the list of used space is not complete"));
        }
        for bit in 0..count {
            let byte = out[16 + (bit / 8) as usize];
            let used = byte >> (bit % 8) & 1 == 1;
            match (used, open) {
                (true, None) => open = Some(start + bit),
                (false, Some(from)) => {
                    add(from, start + bit);
                    open = None;
                }
                _ => {}
            }
        }
        next = start + count;
        if count == left {
            break;
        }
    }
    if let Some(from) = open {
        add(from, next);
    }
    Ok(found)
}

fn fat_cluster(file: &File, volume: &Volume, sector: u64) -> io::Result<u64> {
    let (mut sectors, mut bytes) = (0, 0);
    // SAFETY: the name and both numbers outlive the call.
    let asked = unsafe {
        let root = HSTRING::from(format!(r"{}\", volume.device));
        GetDiskFreeSpaceW(&root, Some(&mut sectors), Some(&mut bytes), None, None)
    };
    if asked.is_ok() {
        return Ok(u64::from(sectors) * u64::from(bytes));
    }
    let mut first = flash_core::AlignedBuf::new(sector as usize);
    Raw(file.try_clone()?).read_at(0, &mut first)?;
    Ok(if &first[3..11] == b"EXFAT   " {
        1u64 << (first[108] + first[109]).min(63)
    } else {
        u64::from(u16::from_le_bytes([first[11], first[12]])) * u64::from(first[13])
    })
}

/// The links between partitions inside an old kind of container. They stay where they are.
pub fn add_links(
    raw: &mut Raw,
    layout: &Layout,
    sector: u64,
    pieces: &mut Vec<Piece>,
) -> io::Result<()> {
    for container in layout.partitions.iter().filter(|p| p.kind.is_container()) {
        let mut at = container.start;
        for _ in 0..64 {
            pieces.push(Piece {
                source: 0,
                from: at,
                to: at,
                len: sector,
            });
            let mut link = flash_core::AlignedBuf::new(sector as usize);
            raw.read_at(at, &mut link)?;
            let next = u64::from(u32_at(&link, 470));
            if link[466] == 0 || next == 0 {
                break;
            }
            at = container.start + next * sector;
        }
    }
    Ok(())
}
