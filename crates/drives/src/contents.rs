use std::path::Path;

use clone_core::{Guid, Kind, Layout, MIB, Old, Partition, START_SIZE, Style, Way, plan};
use windows::Win32::System::Ioctl::IOCTL_DISK_GET_DRIVE_LAYOUT_EX;

use crate::disk::Bus;
use crate::volume::{self, Access, Volume, ioctl, open, u32_at};

const GIB: u64 = 1024 * MIB;
const HEADER: usize = 48;
const ENTRY: usize = 144;

/// Why a drive cannot be copied at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfit {
    /// Windows sees nothing on it.
    Empty,
    /// A volume on it also lies on another drive.
    Shared,
    /// It is one of the drives of a storage pool.
    Pooled,
    /// A dynamic drive whose volumes Windows does not show.
    Hidden,
}

/// What a drive holds, as far as it can be seen without administrator rights.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub partitions: usize,
    /// Bytes in use.
    pub used: u64,
    /// About the smallest drive this one can be copied to.
    pub least: u64,
    /// A Windows is installed on it, running or not.
    pub windows: bool,
    /// Its Windows starts the old way, and could also start the new one.
    pub convertible: bool,
    /// Windows manages it in a special way, alone or with other drives.
    pub joined: bool,
    /// Why it cannot be copied.
    pub unfit: Option<Unfit>,
    /// Some space on it belongs to nothing that Windows shows.
    pub gaps: bool,
    /// Everything on it can be copied file by file, which works on every other drive.
    pub movable: bool,
    /// The first volume that is locked with BitLocker.
    pub locked: Option<String>,
}

pub fn contents(number: u32, bus: Bus, sector: u32, volumes: &[Volume]) -> Contents {
    let table = layout(number);
    let special = |kind: Kind| kind.is_dynamic() || kind.is_pooled();
    let count = |layout: &Layout| {
        let all = layout.partitions.iter();
        all.filter(|p| !p.kind.is_empty()).count()
    };
    let mut found = Contents {
        joined: bus == Bus::Pool
            || table
                .as_ref()
                .is_some_and(|table| table.partitions.iter().any(|p| special(p.kind))),
        partitions: table.as_ref().map_or(0, count),
        ..Contents::default()
    };
    let Shape { layout, gaps } = match shape_of(table, number, volumes) {
        Ok(shape) => shape,
        Err(unfit) => {
            found.unfit = Some(unfit);
            let ours = volumes.iter().filter(|v| v.is_on(number));
            let rooms = ours.filter_map(|v| volume::room(&v.device).ok());
            found.used = rooms.map(|room| room.used()).sum();
            return found;
        }
    };
    found.gaps = gaps;
    found.partitions = count(&layout);
    if found.partitions == 0 {
        found.unfit = Some(Unfit::Empty);
        return found;
    }
    found.movable = layout.style != Style::Bare;
    found.convertible = layout.style == Style::Mbr;

    let mut old = Vec::new();
    let mut has_start = layout.style != Style::Gpt;
    let mut has_efi = false;
    let mut modern = false;
    for partition in &layout.partitions {
        has_efi |= partition.kind.is_efi();
        let volume = volumes.iter().find(|v| v.lies_at(number, partition.start));
        let room = volume.map(|v| volume::room(&v.device));
        if let (Some(volume), Some(Err(error))) = (volume, &room) {
            if volume::is_locked(error) {
                found.locked.get_or_insert_with(|| volume.device.clone());
            }
        }
        let room = room.and_then(Result::ok);
        found.used += match &room {
            _ if partition.kind.is_empty() => 0,
            Some(room) => room.used(),
            None => partition.size,
        };
        if let Some(volume) = volume.filter(|v| has_windows(&v.device)) {
            found.windows = true;
            modern |= starts_new_way(&volume.device);
        }
        let least = room
            .filter(|r| r.system == "NTFS")
            .map(|r| least_size(r.used()));
        found.movable &= !partition.logical
            && !partition.kind.is_container()
            && (least.is_some() || partition.kind.is_empty() || partition.kind.is_efi());
        found.convertible &= partition.kind.is_container() || partition.kind.in_gpt().is_some();
        old.push(Old {
            partition,
            least,
            way: Way::Any,
        });
    }
    has_start |= has_efi;
    // Start files can only be made again for a Windows that is on the same drive.
    found.movable &= found.windows || !has_efi;
    found.convertible &= modern;
    let start = (found.windows && !has_start).then_some(START_SIZE);
    let main = main_partition(&old);
    found.least = match plan(&old, main, start, layout.style, 0, u64::from(sector)) {
        Err(needed) => needed,
        Ok(_) => 0,
    };
    found
}

/// The size a new NTFS volume needs for this much data.
pub fn least_size(used: u64) -> u64 {
    used + used / 50 + GIB
}

/// The partition that gets all the space that is left.
pub fn main_partition(old: &[Old]) -> Option<usize> {
    let ntfs = old.iter().enumerate().filter(|(_, o)| o.least.is_some());
    ntfs.max_by_key(|(_, o)| o.partition.size)
        .map(|(index, _)| index)
}

pub fn has_windows(device: &str) -> bool {
    Path::new(&format!(r"{device}\Windows\System32\ntoskrnl.exe")).is_file()
}

/// True for a Windows that can also start the new way, with UEFI: 64 bits, and Windows 8 or
/// newer. Windows 7 has the files for it, but new PCs do not show its picture.
pub fn starts_new_way(device: &str) -> bool {
    let has = |file: &str| Path::new(&format!(r"{device}\Windows\{file}")).is_file();
    let has_64_bits = cfg!(target_arch = "aarch64") || has(r"SysWOW64\ntdll.dll");
    has_64_bits && has(r"Boot\EFI\bootmgfw.efi") && has(r"System32\drivers\storahci.sys")
}

/// The way a drive is copied: every volume that Windows shows on it is a normal partition,
/// also when the drive is dynamic or has no table.
pub struct Shape {
    pub layout: Layout,
    /// Some space on it belongs to nothing that Windows shows.
    pub gaps: bool,
}

pub fn shape(number: u32) -> Result<Shape, Unfit> {
    shape_of(layout(number), number, &volume::list())
}

fn shape_of(table: Option<Layout>, number: u32, volumes: &[Volume]) -> Result<Shape, Unfit> {
    let Some(layout) = table else {
        let layout = bare(number, volumes).ok_or(Unfit::Empty)?;
        return Ok(Shape {
            layout,
            gaps: false,
        });
    };
    if layout.partitions.iter().any(|p| p.kind.is_pooled()) {
        return Err(Unfit::Pooled);
    }
    if layout.partitions.iter().any(|p| p.kind.is_dynamic()) {
        return normal(layout, number, volumes);
    }
    Ok(Shape {
        layout,
        gaps: false,
    })
}

/// A drive without a table that Windows reads anyway.
fn bare(number: u32, volumes: &[Volume]) -> Option<Layout> {
    let volume = volumes.iter().find(|v| v.lies_at(number, 0))?;
    match volume::room(&volume.device) {
        Err(error) if !volume::is_locked(&error) => return None,
        _ => {}
    }
    let size = volume.size();
    (size > 0).then(|| Layout {
        style: Style::Bare,
        id: [0; 16],
        partitions: vec![Partition {
            start: 0,
            size,
            kind: Kind::Mbr(0x07),
            id: [0; 16],
            attributes: 0,
            name: [0; 36],
            active: false,
            logical: false,
        }],
    })
}

/// Turns the volumes of a dynamic drive into normal partitions. The table of such a drive
/// only says that Windows has a list of its own.
fn normal(table: Layout, number: u32, volumes: &[Volume]) -> Result<Shape, Unfit> {
    let gpt = table.style == Style::Gpt;
    let (dynamic, mut partitions): (Vec<_>, Vec<_>) = table
        .partitions
        .into_iter()
        .filter(|p| p.kind != Kind::Gpt(clone_core::RESERVED))
        .partition(|p| p.kind.is_dynamic());
    if partitions.iter().any(|p| p.kind.is_container()) {
        return Err(Unfit::Hidden);
    }
    let mut taken = 0;
    for volume in volumes.iter().filter(|v| v.is_on(number)) {
        if partitions.iter().any(|p| volume.lies_at(number, p.start)) {
            continue;
        }
        if volume.places.iter().any(|place| place.disk != number) {
            return Err(Unfit::Shared);
        }
        let start = volume.start();
        let system = volume::room(&volume.device).map(|room| room.system);
        let is_fat = system.is_ok_and(|system| system.starts_with("FAT"));
        taken += volume.size();
        partitions.push(Partition {
            start,
            size: volume.size(),
            kind: match gpt {
                true => Kind::Gpt(clone_core::BASIC),
                false if is_fat => Kind::Mbr(0x0C),
                false => Kind::Mbr(0x07),
            },
            id: volume.identity().ok_or(Unfit::Hidden)?,
            attributes: 0,
            name: [0; 36],
            active: dynamic.iter().any(|p| p.active && p.start == start),
            logical: false,
        });
    }
    // An old table has four places, and a dynamic drive can have more volumes.
    if taken == 0 || (!gpt && partitions.len() > 4) {
        return Err(Unfit::Hidden);
    }
    partitions.sort_by_key(|p| p.start);
    let space = dynamic.iter().filter(|p| p.kind.is_dynamic_space());
    let space: u64 = space.map(|p| p.size).sum();
    Ok(Shape {
        layout: Layout {
            style: table.style,
            id: table.id,
            partitions,
        },
        gaps: space > taken + GIB,
    })
}

/// The partition table as Windows sees it. None if the drive has none.
pub fn layout(number: u32) -> Option<Layout> {
    let file = open(&format!(r"\\.\PhysicalDrive{number}"), Access::Ask, 0).ok()?;
    let mut out = vec![0; HEADER + ENTRY * 128];
    let length = ioctl(&file, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut out).ok()?;
    let style = match u32_at(&out, 0) {
        0 => Style::Mbr,
        1 => Style::Gpt,
        _ => return None,
    };
    let count = (u32_at(&out, 4) as usize).min(length.saturating_sub(HEADER) / ENTRY);
    let u64_at =
        |entry: &[u8], at| u64::from(u32_at(entry, at)) | u64::from(u32_at(entry, at + 4)) << 32;
    let mut container: Option<(u64, u64)> = None;
    let mut partitions = Vec::new();
    for entry in out[HEADER..].chunks_exact(ENTRY).take(count) {
        let (start, size) = (u64_at(entry, 8), u64_at(entry, 16));
        if size == 0 {
            continue;
        }
        let kind = match style {
            Style::Gpt => Kind::Gpt(entry[32..48].try_into().ok()?),
            Style::Mbr | Style::Bare => Kind::Mbr(entry[32]),
        };
        if kind == Kind::Mbr(0) {
            continue;
        }
        let logical = container.is_some_and(|(from, to)| start > from && start < to);
        if kind.is_container() {
            if container.is_some() {
                // A link to the next partition in the container, not a partition.
                continue;
            }
            container = Some((start, start + size));
        }
        let gpt = style == Style::Gpt;
        let mut name = [0; 36];
        if gpt {
            for (letter, bytes) in name.iter_mut().zip(entry[72..].chunks_exact(2)) {
                *letter = u16::from_le_bytes([bytes[0], bytes[1]]);
            }
        }
        partitions.push(Partition {
            start,
            size,
            kind,
            id: if gpt {
                entry[48..64].try_into().ok()?
            } else {
                [0; 16]
            },
            attributes: if gpt { u64_at(entry, 64) } else { 0 },
            name,
            active: !gpt && entry[33] != 0,
            logical,
        });
    }
    partitions.sort_by_key(|p| p.start);
    // A stick without a partition table looks like one partition over the whole drive.
    if partitions.is_empty() || (style == Style::Mbr && partitions[0].start == 0) {
        return None;
    }
    let mut id: Guid = [0; 16];
    if style == Style::Gpt {
        id.copy_from_slice(&out[8..24]);
    } else {
        id[..4].copy_from_slice(&out[8..12]);
    }
    Some(Layout {
        style,
        id,
        partitions,
    })
}
