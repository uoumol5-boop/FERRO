use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::thread::sleep;
use std::time::Duration;

use clone_core::Guid;
use windows::Win32::Foundation::{FVE_E_LOCKED_VOLUME, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW, GetVolumeInformationW,
    GetVolumePathNamesForVolumeNameW,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::FSCTL_LOCK_VOLUME;
use windows::core::HSTRING;

use crate::Error;

const SHARE_READ_WRITE: u32 = 3;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const IOCTL_MOUNTDEV_QUERY_UNIQUE_ID: u32 = 0x004D_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Only asks questions. This needs no administrator rights.
    Ask,
    Read,
    Write,
}

pub fn open(path: &str, access: Access, flags: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(match access {
            Access::Ask => 0,
            Access::Read => GENERIC_READ.0,
            Access::Write => GENERIC_READ.0 | GENERIC_WRITE.0,
        })
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(flags)
        .open(path)
}

pub fn ioctl(file: &File, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
    let mut returned = 0;
    // SAFETY: the handle is open and both buffers are valid for the lengths given.
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            code,
            (!input.is_empty()).then_some(input.as_ptr().cast()),
            input.len() as u32,
            (!output.is_empty()).then_some(output.as_mut_ptr().cast()),
            output.len() as u32,
            Some(&mut returned),
            None,
        )
    }?;
    Ok(returned as usize)
}

pub fn u32_at(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A piece of a volume. Nearly all volumes have only one.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub disk: u32,
    /// In bytes from the start of the disk.
    pub start: u64,
    pub size: u64,
}

#[derive(Clone)]
pub struct Volume {
    /// `\\?\Volume{...}` without the final backslash, which opens the volume itself.
    pub device: String,
    /// Drive letters and folders, such as `E:\`.
    pub mounts: Vec<String>,
    pub places: Vec<Place>,
}

impl Volume {
    pub fn is_on(&self, disk: u32) -> bool {
        self.places.iter().any(|place| place.disk == disk)
    }
    /// True for a volume that starts there and does not reach to another disk.
    pub fn lies_at(&self, disk: u32, start: u64) -> bool {
        self.places.iter().all(|place| place.disk == disk)
            && !self.places.is_empty()
            && self.start() == start
    }
    /// Where its first piece starts.
    pub fn start(&self) -> u64 {
        let starts = self.places.iter().map(|place| place.start);
        starts.min().unwrap_or(0)
    }
    pub fn size(&self) -> u64 {
        self.places.iter().map(|place| place.size).sum()
    }
    /// What Windows remembers it by, for a partition of a GPT drive or a volume of a dynamic
    /// one.
    pub fn identity(&self) -> Option<Guid> {
        let file = open(&self.device, Access::Ask, 0).ok()?;
        let mut out = [0; 256];
        ioctl(&file, IOCTL_MOUNTDEV_QUERY_UNIQUE_ID, &[], &mut out).ok()?;
        let length = usize::from(u16::from_le_bytes([out[0], out[1]]));
        let id = out.get(2..2 + length)?.strip_prefix(b"DMIO:ID:")?;
        id.try_into().ok()
    }
}

/// The file system of a volume and how full it is.
#[derive(Clone)]
pub struct Room {
    /// The name people gave it. Often empty.
    pub label: String,
    pub system: String,
    pub size: u64,
    pub free: u64,
}

impl Room {
    pub fn used(&self) -> u64 {
        self.size.saturating_sub(self.free)
    }
}

pub fn room(device: &str) -> io::Result<Room> {
    room_at(&format!(r"{device}\"))
}

/// As above, for any place that ends with a backslash, also in the network.
pub fn room_at(root: &str) -> io::Result<Room> {
    let root = HSTRING::from(root);
    let mut system = [0u16; 32];
    let mut label = [0u16; 64];
    let (mut size, mut free) = (0, 0);
    // SAFETY: the buffers outlive the calls.
    unsafe {
        GetVolumeInformationW(&root, Some(&mut label), None, None, None, Some(&mut system))?;
        GetDiskFreeSpaceExW(&root, None, Some(&mut size), Some(&mut free))?;
    }
    Ok(Room {
        label: text(&label),
        system: text(&system),
        size,
        free,
    })
}

/// True if a volume could not be opened because BitLocker has locked it.
pub fn is_locked(error: &io::Error) -> bool {
    error.raw_os_error() == Some(FVE_E_LOCKED_VOLUME.0)
}

pub fn list() -> Vec<Volume> {
    let mut volumes = Vec::new();
    let mut name = [0u16; 64];
    // SAFETY: the buffer outlives every call and the handle is closed below.
    unsafe {
        let Ok(search) = FindFirstVolumeW(&mut name) else {
            return volumes;
        };
        loop {
            let path = text(&name);
            let device = path.trim_end_matches('\\').to_owned();
            volumes.push(Volume {
                places: places_of(&device).unwrap_or_default(),
                mounts: mounts_of(&path),
                device,
            });
            name.fill(0);
            if FindNextVolumeW(search, &mut name).is_err() {
                break;
            }
        }
        let _ = FindVolumeClose(search);
    }
    volumes
}

fn places_of(device: &str) -> io::Result<Vec<Place>> {
    let file = open(device, Access::Ask, 0)?;
    let mut out = [0; 8 + 24 * 32];
    ioctl(&file, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut out)?;
    let count = (u32_at(&out, 0) as usize).min(32);
    let u64_at = |at: usize| u64::from(u32_at(&out, at)) | u64::from(u32_at(&out, at + 4)) << 32;
    let place = |i: usize| Place {
        disk: u32_at(&out, 8 + i * 24),
        start: u64_at(16 + i * 24),
        size: u64_at(24 + i * 24),
    };
    Ok((0..count).map(place).collect())
}

/// The physical disks that hold a volume.
pub fn disks_of(device: &str) -> io::Result<Vec<u32>> {
    Ok(places_of(device)?
        .into_iter()
        .map(|place| place.disk)
        .collect())
}

/// Locks a volume, so nothing else can use it for as long as the file is open.
/// It fails if a file on it is open, and then nothing has changed.
pub fn lock(device: &str, access: Access, tries: u32) -> Result<File, Error> {
    let file = open(device, access, 0).map_err(Error::opening)?;
    for turn in 0..tries {
        if turn > 0 {
            sleep(Duration::from_millis(250));
        }
        if ioctl(&file, FSCTL_LOCK_VOLUME, &[], &mut []).is_ok() {
            return Ok(file);
        }
    }
    Err(Error::InUse)
}

fn mounts_of(volume: &str) -> Vec<String> {
    let mut names = vec![0u16; 4096];
    let mut len = 0;
    // SAFETY: the buffer and the length outlive the call.
    let found = unsafe {
        GetVolumePathNamesForVolumeNameW(&HSTRING::from(volume), Some(&mut names), &mut len)
    };
    if found.is_err() {
        return Vec::new();
    }
    names
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

pub fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}
