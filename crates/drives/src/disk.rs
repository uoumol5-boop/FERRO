use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use clone_core::Info;
use flash_core::{AlignedBuf, Target};
use windows::Win32::Storage::FileSystem::{
    BusTypeMmc, BusTypeSd, BusTypeSpaces, BusTypeUsb, FILE_FLAG_NO_BUFFERING,
    FILE_FLAG_WRITE_THROUGH, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
};
use windows::Win32::System::Ioctl::{
    DISK_ATTRIBUTE_OFFLINE, DISK_ATTRIBUTE_READ_ONLY, FSCTL_DISMOUNT_VOLUME,
    IOCTL_DISK_DELETE_DRIVE_LAYOUT, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_IS_WRITABLE,
    IOCTL_DISK_SET_DISK_ATTRIBUTES, IOCTL_DISK_UPDATE_PROPERTIES, IOCTL_STORAGE_CHECK_VERIFY2,
    IOCTL_STORAGE_EJECT_MEDIA, IOCTL_STORAGE_QUERY_PROPERTY,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
};
use windows::core::{HSTRING, w};

use crate::contents::{Contents, contents};
use crate::volume::{self, Access, Room, Volume, ioctl, open, text, u32_at};
use crate::{Error, Issue, copy_to_issues, issues, restore_to_issues};

const MAX_DISKS: u32 = 64;
const MIB: usize = 1024 * 1024;
const ERROR_WRITE_PROTECT: i32 = 19;
const ERROR_NOT_READY: i32 = 21;
const ERROR_NO_MEDIA_IN_DRIVE: i32 = 1112;
/// Broken off for a moment: bad data on the cable, not working, busy, took too long, a
/// device error, or no memory for it. A loose cable or a USB case that restarts looks like
/// this.
const HICCUPS: [i32; 6] = [23, 31, 121, 170, 1117, 1450];
const WAITS: [u64; 3] = [200, 1000, 3000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Usb,
    Sd,
    /// A drive that Windows builds from several others.
    Pool,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub number: u32,
    pub name: String,
    pub serial: String,
    pub bus: Bus,
    pub removable: bool,
    pub size: u64,
    pub sector_size: u32,
    pub read_only: bool,
    /// It was ejected and is still plugged in. Some sticks can even be written to then, but
    /// Windows does not open anything on them.
    pub ejected: bool,
    /// Windows, its boot files or the user's own folder are on this disk.
    pub system: bool,
    pub mounts: Vec<String>,
    pub contents: Contents,
}

impl Drive {
    /// Only USB drives and SD cards may be erased for an image.
    pub fn external(&self) -> bool {
        match self.bus {
            Bus::Usb => true,
            // Built-in eMMC storage uses the same bus but is not removable.
            Bus::Sd => self.removable,
            Bus::Pool | Bus::Other => false,
        }
    }

    /// Finds the drive again, in case another one has taken its number.
    pub fn again(&self) -> Result<Self, Error> {
        let now = find(self.number).ok_or(Error::Gone)?;
        if now.same_device(self) {
            Ok(now)
        } else {
            Err(Error::Changed)
        }
    }

    pub fn same_device(&self, other: &Self) -> bool {
        self.number == other.number
            && self.size == other.size
            && self.serial == other.serial
            && self.name == other.name
            && self.bus == other.bus
    }

    pub fn path(number: u32) -> String {
        format!(r"\\.\PhysicalDrive{number}")
    }
}

/// Every disk in the PC, including the ones that must not be touched.
pub fn list() -> Vec<Drive> {
    let volumes = volume::list();
    let system = system_disks();
    (0..MAX_DISKS)
        .filter_map(|number| read(number, &volumes, &system))
        .collect()
}

pub fn find(number: u32) -> Option<Drive> {
    read(number, &volume::list(), &system_disks())
}

fn read(number: u32, volumes: &[Volume], system: &[u32]) -> Option<Drive> {
    let file = open(&Drive::path(number), Access::Ask, 0).ok()?;
    let mut drive = describe(&file, number)?;
    drive.contents = contents(number, drive.bus, drive.sector_size, volumes);
    drive.system = system.contains(&number);
    drive.mounts = volumes
        .iter()
        .filter(|v| v.is_on(number))
        .flat_map(|v| v.mounts.clone())
        .collect();
    drive.mounts.sort();
    Some(drive)
}

/// What the device says about itself. Returns None for an empty card reader.
fn describe(file: &File, number: u32) -> Option<Drive> {
    let mut geometry = [0; 256];
    ioctl(file, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut geometry).ok()?;
    let sector_size = u32_at(&geometry, 20);
    let size = u64::from(u32_at(&geometry, 24)) | u64::from(u32_at(&geometry, 28)) << 32;
    if size == 0 || sector_size == 0 {
        return None;
    }

    let mut info = [0; 1024];
    ioctl(file, IOCTL_STORAGE_QUERY_PROPERTY, &[0; 12], &mut info).ok()?;
    let field = |at: usize| {
        let start = u32_at(&info, at) as usize;
        if start == 0 || start >= info.len() {
            return String::new();
        }
        let bytes = &info[start..];
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
    };
    let bus = u32_at(&info, 28) as i32;
    let name = format!("{} {}", field(12), field(16)).trim().to_owned();
    let read_only = ioctl(file, IOCTL_DISK_IS_WRITABLE, &[], &mut [])
        .is_err_and(|e| e.raw_os_error() == Some(ERROR_WRITE_PROTECT));

    let mut drive = Drive {
        number,
        name: if name.is_empty() {
            "Unnamed drive".into()
        } else {
            name
        },
        serial: field(24),
        bus: if bus == BusTypeUsb.0 {
            Bus::Usb
        } else if bus == BusTypeSd.0 || bus == BusTypeMmc.0 {
            Bus::Sd
        } else if bus == BusTypeSpaces.0 {
            Bus::Pool
        } else {
            Bus::Other
        },
        removable: info[10] != 0,
        size,
        sector_size,
        read_only,
        ejected: false,
        system: false,
        mounts: Vec::new(),
        contents: Contents::default(),
    };
    drive.ejected = drive.external()
        && ioctl(file, IOCTL_STORAGE_CHECK_VERIFY2, &[], &mut []).is_err_and(|e| {
            matches!(
                e.raw_os_error(),
                Some(ERROR_NOT_READY | ERROR_NO_MEDIA_IN_DRIVE)
            )
        });
    Some(drive)
}

/// True when Ferro has started this PC from its own USB.
pub fn rescue() -> bool {
    let mut key = HKEY::default();
    // SAFETY: the key is closed right after it was opened.
    unsafe {
        let path = w!(r"SYSTEM\CurrentControlSet\Control\MiniNT");
        let open = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, None, KEY_READ, &mut key).is_ok();
        if open {
            let _ = RegCloseKey(key);
        }
        open
    }
}

/// A file with this name marks a Ferro USB.
pub const FERRO_USB_MARK: &str = r"Ferro\ferro-usb.txt";

/// Every Ferro USB that is plugged in.
pub fn ferro_usb() -> Vec<Volume> {
    let mark = |v: &Volume| Path::new(&format!(r"{}\{FERRO_USB_MARK}", v.device)).is_file();
    volume::list().into_iter().filter(mark).collect()
}

fn system_disks() -> Vec<u32> {
    if rescue() {
        // The system runs from memory. Only the USB it came from must be left alone.
        return ferro_usb()
            .into_iter()
            .flat_map(|v| v.places.into_iter().map(|place| place.disk))
            .collect();
    }
    let mut disks: Vec<u32> = ["SystemRoot", "SystemDrive", "USERPROFILE", "ProgramFiles"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|path| {
            let mut path = path;
            path.push(OsStr::new("\\"));
            disks_of_path(Path::new(&path))
        })
        .collect();
    if let Some(boot) = boot_partition() {
        disks.extend(volume::disks_of(&format!(r"\\?\GLOBALROOT{boot}")).unwrap_or_default());
    }
    disks
}

/// The partition the PC started from, such as `\Device\HarddiskVolume1`.
pub fn boot_partition() -> Option<String> {
    let mut value = [0u16; 256];
    let mut size = size_of_val(&value) as u32;
    // SAFETY: the buffer is valid for `size` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\Setup"),
            w!("SystemPartition"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    status.is_ok().then(|| text(&value))
}

/// The start of a path that is a volume, such as `D:\`. The file does not have to exist.
fn mount_of(path: &Path) -> Option<String> {
    let mut mount = [0u16; 1024];
    // SAFETY: the buffer outlives the call.
    unsafe { GetVolumePathNameW(&HSTRING::from(path), &mut mount) }.ok()?;
    Some(text(&mount))
}

/// The disks a file is stored on, or would be. Empty for network folders.
pub fn disks_of_path(path: &Path) -> Vec<u32> {
    let mut name = [0u16; 64];
    let found = mount_of(path).is_some_and(|mount| {
        // SAFETY: the buffer outlives the call.
        unsafe { GetVolumeNameForVolumeMountPointW(&HSTRING::from(mount), &mut name) }.is_ok()
    });
    if !found {
        return Vec::new();
    }
    volume::disks_of(text(&name).trim_end_matches('\\')).unwrap_or_default()
}

/// How full the place is where a file is stored, or would be.
pub fn room_of_path(path: &Path) -> Option<Room> {
    volume::room_at(&mount_of(path)?).ok()
}

/// The disk a file is stored on. None for network folders.
pub fn disk_of_path(path: &Path) -> Option<u32> {
    disks_of_path(path).first().copied()
}

/// A drive that is locked, erased and ready to be written.
pub struct RawDisk {
    file: File,
    drive: Drive,
    locks: Vec<File>,
}

impl RawDisk {
    /// Checks a USB drive again and then erases its partition table.
    pub fn erase(expected: &Drive) -> Result<Self, Error> {
        let drive = expected.again()?;
        let issues = issues(&drive, None, None);
        Self::erase_if(drive, issues)
    }

    /// Checks both drives again and then erases the partition table of the first one.
    pub fn erase_for_copy(expected: &Drive, from: &Drive) -> Result<Self, Error> {
        let drive = expected.again()?;
        // Only the device. Its volumes may be locked for the copy by now.
        from.again()?;
        let issues = copy_to_issues(&drive, Some(from));
        Self::erase_if(drive, issues)
    }

    /// Checks the drive again and then erases its partition table. `disks` hold the backup.
    pub fn erase_for_restore(
        expected: &Drive,
        backup: &Info,
        disks: &[u32],
    ) -> Result<Self, Error> {
        let drive = expected.again()?;
        let issues = restore_to_issues(&drive, Some(backup), disks);
        Self::erase_if(drive, issues)
    }

    fn erase_if(drive: Drive, issues: Vec<Issue>) -> Result<Self, Error> {
        if let Some(issue) = issues.into_iter().find(|i| i.blocking) {
            return Err(Error::NotAllowed(issue.message));
        }
        // A new drive can be switched off in Windows. This changes nothing on it.
        if let Ok(file) = open(&Drive::path(drive.number), Access::Write, 0) {
            let mut wanted = [0; 40];
            wanted[0] = 40;
            wanted[16] = (DISK_ATTRIBUTE_OFFLINE | DISK_ATTRIBUTE_READ_ONLY) as u8;
            let _ = ioctl(&file, IOCTL_DISK_SET_DISK_ATTRIBUTES, &wanted, &mut []);
        }

        let mut disk = Self {
            locks: lock_volumes(drive.number)?,
            file: open(
                &Drive::path(drive.number),
                Access::Write,
                FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_WRITE_THROUGH.0,
            )
            .map_err(Error::opening)?,
            drive,
        };
        // The number could have moved to another device since the check above.
        let opened = describe(&disk.file, disk.drive.number).ok_or(Error::Gone)?;
        if !opened.same_device(&disk.drive) {
            return Err(Error::Changed);
        }

        let _ = ioctl(&disk.file, IOCTL_DISK_DELETE_DRIVE_LAYOUT, &[], &mut []);
        let zeros = AlignedBuf::new(MIB);
        disk.write_at(0, &zeros)?;
        // GPT keeps a second copy of the partition table at the very end.
        if disk.drive.size >= 2 * MIB as u64 {
            disk.write_at(disk.drive.size - MIB as u64, &zeros)?;
        }
        let _ = ioctl(&disk.file, IOCTL_DISK_UPDATE_PROPERTIES, &[], &mut []);
        disk.locks.clear();
        sleep(Duration::from_millis(500));
        // Windows shows an erased USB drive as one empty volume. Holding it stops
        // other programs from getting in the way, but writing works without it.
        disk.locks = lock_volumes(disk.drive.number).unwrap_or_default();
        Ok(disk)
    }

    /// Lets Windows see the new contents.
    pub fn refresh(&mut self) {
        let _ = Target::flush(self);
        self.locks.clear();
        let _ = ioctl(&self.file, IOCTL_DISK_UPDATE_PROPERTIES, &[], &mut []);
    }

    /// Lets Windows see the new contents and then lets go of them. True if it is safe to
    /// unplug. The drive is not ejected, because some sticks then stay switched off until
    /// they are plugged in again, and a PC that restarts would not find them.
    pub fn release(self) -> bool {
        self.let_go().is_ok()
    }

    fn let_go(mut self) -> Result<(u32, Vec<File>), Error> {
        self.refresh();
        let number = self.drive.number;
        drop(self);
        sleep(Duration::from_secs(2));
        Ok((number, lock_volumes(number)?))
    }

    /// Lets Windows see the new contents, then ejects. True if it is safe to unplug.
    pub fn finish(self) -> bool {
        let Ok((number, locks)) = self.let_go() else {
            return false;
        };
        let ejected = locks
            .iter()
            .any(|v| ioctl(v, IOCTL_STORAGE_EJECT_MEDIA, &[], &mut []).is_ok());
        ejected
            || open(&Drive::path(number), Access::Write, 0)
                .and_then(|d| ioctl(&d, IOCTL_STORAGE_EJECT_MEDIA, &[], &mut []))
                .is_ok()
    }
}

impl Target for RawDisk {
    fn size(&self) -> u64 {
        self.drive.size
    }
    fn sector_size(&self) -> usize {
        self.drive.sector_size as usize
    }
    fn write_at(&mut self, mut offset: u64, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            match patiently(|| self.file.seek_write(data, offset))? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => {
                    data = &data[n..];
                    offset += n as u64;
                }
            }
        }
        Ok(())
    }
    fn read_at(&mut self, mut offset: u64, mut data: &mut [u8]) -> io::Result<()> {
        while !data.is_empty() {
            match patiently(|| self.file.seek_read(data, offset))? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => {
                    data = &mut data[n..];
                    offset += n as u64;
                }
            }
        }
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        // Some sticks do not know this command. Every write already went straight through.
        match self.file.sync_all() {
            Err(e) if matches!(e.raw_os_error(), Some(1 | 50)) => Ok(()),
            result => result,
        }
    }
}

/// Tries again when the drive only had a hiccup. One of them must not end hours of work.
fn patiently<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for wait in WAITS {
        match work() {
            Err(error) if error.raw_os_error().is_some_and(|e| HICCUPS.contains(&e)) => {
                sleep(Duration::from_millis(wait));
            }
            done => return done,
        }
    }
    work()
}

/// Locks and unmounts every volume on a disk. The locks last as long as the files.
fn lock_volumes(number: u32) -> Result<Vec<File>, Error> {
    let mut locks = Vec::new();
    for volume in volume::list().iter().filter(|v| v.is_on(number)) {
        let file = volume::lock(&volume.device, Access::Write, 20)?;
        ioctl(&file, FSCTL_DISMOUNT_VOLUME, &[], &mut [])?;
        locks.push(file);
    }
    Ok(locks)
}
