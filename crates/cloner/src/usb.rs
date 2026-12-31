//! Makes a USB that starts the PC straight into Ferro.
//!
//! It is built from the recovery system that is already on this PC, so nothing of
//! Microsoft's is downloaded or passed on.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use clone_core::{Kind, Layout, MIB, Partition, Style, encode, format_fat32};
use drives::volume::{self, Access, ioctl, open};
use drives::{Drive, FERRO_USB_MARK, RawDisk};
use flash_core::{Control, Phase, Target};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_NORMAL, GetDiskFreeSpaceExW, SetFileAttributesW,
};
use windows::Win32::System::Ioctl::{FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME};
use windows::core::{HSTRING, w};
use xxhash_rust::xxh3::Xxh3;

use crate::boot::FIRST_PROGRAM;
use crate::sys::{Awake, Letter, get, new_guid, put, put_file, run, system32, wait_for_volume};
use crate::{Error, stop, trusted_start_program};

const SECTOR: u64 = 512;
/// Enough for the files, and every PC can read it.
const LARGEST: u64 = 32 * 1024 * MIB;
/// To unpack the recovery system and pack it again.
const ROOM: u64 = 6 * 1024 * MIB;
/// What Ferro uses. Recovery systems leave some of these out.
const LIBRARIES: [&str; 14] = [
    "opengl32.dll",
    "glu32.dll",
    "dwrite.dll",
    "dwmapi.dll",
    "uxtheme.dll",
    "imm32.dll",
    "comctl32.dll",
    "shell32.dll",
    "shlwapi.dll",
    "ole32.dll",
    "oleaut32.dll",
    "combase.dll",
    "gdi32.dll",
    "user32.dll",
];
/// Drivers for storage: SCSI and RAID controllers, and IDE and AHCI controllers.
const STORAGE: [&str; 2] = [
    "{4d36e97b-e325-11ce-bfc1-08002be10318}",
    "{4d36e96a-e325-11ce-bfc1-08002be10318}",
];
/// Drivers for parts of the main board. The ones that connect a laptop's touchpad and
/// keyboard are among them.
const BOARD: &str = "{4d36e97d-e325-11ce-bfc1-08002be10318}";
const INPUT: [&str; 2] = ["i2c", "gpio"];
/// Drivers for other PCs go here. Ferro loads them when the USB starts.
pub const DRIVERS: &str = r"Ferro\Drivers";
/// What the start menu, the recovery system and all others take their screen from.
const SCREENS: [&str; 3] = ["{globalsettings}", "{bootmgr}", "{default}"];

#[derive(Clone, Copy, Debug)]
pub struct Made {
    /// It is safe to unplug.
    pub unplug: bool,
    /// False if a storage driver of this PC could not be added.
    pub has_drivers: bool,
    /// It also starts PCs that are too old for UEFI.
    pub starts_old: bool,
}

/// Makes the USB. `erased` tells whether it has already lost what was on it, also when
/// this fails.
pub fn make_ferro_usb(drive: &Drive, control: &Control, erased: &mut bool) -> Result<Made, Error> {
    let _awake = Awake::new();
    let drive = &drive.again()?;
    crate::allow(drives::ferro_usb_issues(drive))?;
    crate::sys::allow_all_files()?;
    let system = recovery_system()?;
    let work = Work::new()?;

    control.report(Phase::Unpacking, 0, 0.02);
    let image = work.0.join("boot.wim");
    fs::copy(&system, &image)
        .map_err(|e| stop(format!("Could not copy the recovery system: {e}")))?;
    // SAFETY: the name outlives the call.
    let _ = unsafe { SetFileAttributesW(&HSTRING::from(image.as_path()), FILE_ATTRIBUTE_NORMAL) };
    control.check()?;
    control.report(Phase::Unpacking, 0, 0.08);
    let mounted = Mounted::new(&image, &work.0)?;
    control.check()?;

    control.report(Phase::AddingDrivers, 0, 0.35);
    add_ferro(&mounted.folder)?;
    let starter = starter(&mounted.folder, &work.0);
    let has_drivers = add_drivers(&mounted.folder, &work.0.join("drivers"), is_storage);
    if !has_drivers {
        control.note("A storage driver of this PC could not be added");
    }
    // The keyboard and the mouse also work without these.
    if !add_drivers(&mounted.folder, &work.0.join("input"), is_input) {
        control.note("A touchpad driver of this PC could not be added");
    }
    control.check()?;
    control.report(Phase::Packing, 0, 0.45);
    mounted.save()?;
    control.check()?;

    let mut files = files(&image, control)?;
    let old = old_files(&work.0, control);
    let can_start_old = starter.is_some() && !old.is_empty();
    if can_start_old {
        files.extend(old);
    }
    let total: u64 = files
        .iter()
        .map(|(from, _)| fs::metadata(from).map_or(0, |m| m.len()))
        .sum();
    if total + 64 * MIB > drive.size {
        return Err(stop("The USB is too small"));
    }
    let mut disk = match RawDisk::erase(drive) {
        Ok(disk) => disk,
        Err(error) => {
            *erased = matches!(error, drives::Error::Io(_));
            return Err(error.into());
        }
    };
    *erased = true;
    prepare(&mut disk, drive)?;
    disk.refresh();
    let starts_old = match starter {
        Some(starter) if can_start_old => add_starter(&starter, drive)? && has_starter(&mut disk)?,
        _ => false,
    };
    fill(drive, &files, total, control)?;
    control.set_phase(Phase::Finishing);
    Ok(Made {
        unplug: disk.release(),
        has_drivers,
        starts_old,
    })
}

/// Finds the recovery system. Windows notes where it is, and there are two usual places.
fn recovery_system() -> Result<PathBuf, Error> {
    let own = system32().join("Recovery");
    let notes = fs::read_to_string(own.join("ReAgent.xml")).unwrap_or_default();
    let noted = notes.split("<WinreLocation ").nth(1).unwrap_or_default();
    let field = |name: &str| {
        let text = noted.split(&format!("{name}=\"")).nth(1)?;
        text.split('"').next()
    };
    let start = field("offset")
        .and_then(|offset| offset.parse().ok())
        .unwrap_or(0u64);
    let folder = field("path")
        .filter(|path| path.len() > 1)
        .unwrap_or(r"\Recovery\WindowsRE");

    let mut volumes = volume::list();
    // The noted one first, then the others.
    volumes.sort_by_key(|v| !v.places.iter().any(|place| place.start == start));
    volumes
        .iter()
        .map(|v| PathBuf::from(format!(r"{}{folder}\Winre.wim", v.device)))
        .chain([own.join("Winre.wim")])
        .find(|path| path.is_file())
        .ok_or_else(|| {
            stop("This PC has no recovery system. Run \"reagentc /enable\" as administrator and try again")
        })
}

/// A folder that only administrators can look into. Another program could otherwise put
/// something of its own on the USB.
struct Work(PathBuf);

impl Work {
    fn new() -> Result<Self, Error> {
        let windows = system32().parent().map(Path::to_owned).unwrap_or_default();
        let path = windows
            .join("Temp")
            .join(format!("Ferro-{}", std::process::id()));
        let mut free = 0;
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: every pointer outlives its call, and the descriptor is freed once.
        let made = unsafe {
            GetDiskFreeSpaceExW(
                &HSTRING::from(windows.as_path()),
                Some(&mut free),
                None,
                None,
            )
            .and_then(|()| {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    w!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    None,
                )
            })
            .and_then(|()| {
                let attributes = SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor.0,
                    ..Default::default()
                };
                let made = CreateDirectoryW(&HSTRING::from(path.as_path()), Some(&attributes));
                LocalFree(Some(HLOCAL(descriptor.0)));
                made
            })
        };
        made.map_err(|e| stop(format!("Could not make a work folder: {}", e.message())))?;
        let work = Self(path);
        if free < ROOM {
            return Err(stop(
                "The Windows drive is too full. This needs 6 GB of free space for a moment",
            ));
        }
        for folder in ["mount", "scratch", "drivers", "input"] {
            fs::create_dir(work.0.join(folder))
                .map_err(|e| stop(format!("Could not make a work folder: {e}")))?;
        }
        Ok(work)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dism(work: &Path, words: &[OsString]) -> Result<(), Error> {
    let mut all = words.to_vec();
    all.push(option("/ScratchDir:", &work.join("scratch")));
    all.push(option("/LogPath:", &work.join("dism.log")));
    let all: Vec<&OsStr> = all.iter().map(OsString::as_os_str).collect();
    let done = run("Dism.exe", &all).map_err(|e| stop(format!("Could not run DISM: {e}")))?;
    if done.status.success() {
        Ok(())
    } else {
        let code = done.status.code().unwrap_or(-1);
        Err(stop(format!(
            "Windows could not change the recovery system (error {code:X})"
        )))
    }
}

fn option(name: &str, path: &Path) -> OsString {
    let mut text = OsString::from(name);
    text.push(path);
    text
}

/// The recovery system, unpacked in a folder. Changes are thrown away unless it is saved.
struct Mounted {
    folder: PathBuf,
    work: PathBuf,
    saved: bool,
}

impl Mounted {
    fn new(image: &Path, work: &Path) -> Result<Self, Error> {
        let folder = work.join("mount");
        // Made first, so a half finished one is also cleaned up.
        let mounted = Self {
            folder,
            work: work.to_owned(),
            saved: false,
        };
        dism(
            work,
            &[
                "/Mount-Image".into(),
                option("/ImageFile:", image),
                "/Index:1".into(),
                option("/MountDir:", &mounted.folder),
            ],
        )?;
        Ok(mounted)
    }

    fn close(&mut self, how: &str) -> Result<(), Error> {
        let folder = option("/MountDir:", &self.folder);
        dism(&self.work, &["/Unmount-Image".into(), folder, how.into()])
    }

    fn save(mut self) -> Result<(), Error> {
        self.close("/Commit")?;
        self.saved = true;
        Ok(())
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        if !self.saved {
            let _ = self.close("/Discard");
        }
    }
}

fn add_ferro(system: &Path) -> Result<(), Error> {
    let failed = |e| stop(format!("Could not add Ferro to the recovery system: {e}"));
    let own = std::env::current_exe().and_then(fs::read).map_err(failed)?;
    fs::create_dir(system.join("Ferro")).map_err(failed)?;
    put_file(&system.join(r"Ferro\Ferro.exe"), &own).map_err(failed)?;

    let libraries = system.join(r"Windows\System32");
    for name in LIBRARIES {
        let place = libraries.join(name);
        if !place.exists() {
            // Without one of these Ferro would not open at all.
            let bytes = fs::read(system32().join(name)).map_err(failed)?;
            put_file(&place, &bytes).map_err(failed)?;
        }
    }
    // This file names what starts instead of the recovery menu. The first one looks for
    // drives. When Ferro closes, the PC restarts.
    let mut list = String::from("[LaunchApps]\r\n");
    if libraries.join("wpeinit.exe").exists() {
        list += "%SYSTEMROOT%\\System32\\wpeinit.exe\r\n";
    }
    list += "%SYSTEMDRIVE%\\Ferro\\Ferro.exe\r\n";
    put_file(&libraries.join("winpeshl.ini"), list.as_bytes()).map_err(failed)
}

/// Adds the drivers this PC got from its maker, if they are of the wanted kind. Without them
/// the recovery system may not see the drives. Windows' own drivers are enough for most PCs,
/// so a problem here does not stop the USB. It returns false.
fn add_drivers(system: &Path, folder: &Path, wanted: fn(&str) -> bool) -> bool {
    let windows = system32().parent().map(Path::to_owned).unwrap_or_default();
    let (mut found, mut all) = (false, true);
    for file in fs::read_dir(windows.join("INF"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = file.file_name();
        let text = name.to_string_lossy().to_ascii_lowercase();
        if !text.starts_with("oem") || !text.ends_with(".inf") || !wanted(&read_driver(&file.path()))
        {
            continue;
        }
        let own = folder.join(&name);
        let _ = fs::create_dir(&own);
        let words: [&OsStr; 3] = ["/export-driver".as_ref(), &name, own.as_os_str()];
        let done = run("pnputil.exe", &words).is_ok_and(|done| done.status.success());
        found |= done;
        all &= done;
    }
    let work = folder.parent().unwrap_or(folder);
    let words = [
        option("/Image:", system),
        "/Add-Driver".into(),
        option("/Driver:", folder),
        "/Recurse".into(),
    ];
    all && (!found || dism(work, &words).is_ok())
}

/// The text that describes a driver, in small letters.
fn read_driver(driver: &Path) -> String {
    let bytes = fs::read(driver).unwrap_or_default();
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let letters: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&letters)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    text.to_ascii_lowercase()
}

fn is_of_kind(text: &str, class: &str) -> bool {
    text.lines()
        .filter(|line| line.trim_start().starts_with("classguid"))
        .any(|line| line.contains(class))
}

fn is_storage(text: &str) -> bool {
    STORAGE.iter().any(|class| is_of_kind(text, class))
}

fn is_input(text: &str) -> bool {
    is_of_kind(text, BOARD) && INPUT.iter().any(|word| text.contains(word))
}

/// Makes a start menu use the biggest picture the PC offers, and not an old small one that
/// the screen has to stretch. The menu still works without it, so a problem changes nothing.
fn sharp_menu(from: &Path, to: PathBuf, control: &Control) -> PathBuf {
    let made = fs::copy(from, &to).and_then(|_| {
        // SAFETY: the name outlives the call.
        let _ = unsafe { SetFileAttributesW(&HSTRING::from(to.as_path()), FILE_ATTRIBUTE_NORMAL) };
        for part in SCREENS {
            let words = [
                "/store".as_ref(),
                to.as_os_str(),
                "/set".as_ref(),
                part.as_ref(),
                "highestmode".as_ref(),
                "on".as_ref(),
            ];
            let done = run("bcdedit.exe", &words)?;
            if !done.status.success() {
                control.note(format!("The screen setting was not made for {part}"));
            }
        }
        fs::read(&to)
    });
    match made {
        Ok(menu) if is_complete(&menu) => to,
        _ => {
            control.note("The start menu was not changed");
            from.to_owned()
        }
    }
}

/// A start menu is stored like Windows' settings. Two numbers at its start are the same when
/// nothing was left half written. The PC would not start from the USB otherwise.
fn is_complete(menu: &[u8]) -> bool {
    menu.len() > 4096 && menu.starts_with(b"regf") && menu[4..8] == menu[8..12]
}

/// Everything that goes on the USB: where it is now, and its place there. Windows' own
/// setup disks are laid out the same way.
fn files(image: &Path, control: &Control) -> Result<Vec<(PathBuf, PathBuf)>, Error> {
    let windows = system32().parent().map(Path::to_owned).unwrap_or_default();
    let work = image.parent().unwrap_or(image);
    // The one this PC starts with today is trusted by its Secure Boot.
    let program = work.join("start.efi");
    let bytes = trusted_start_program()
        .or_else(|| fs::read(windows.join(r"Boot\EFI\bootmgfw.efi")).ok())
        .ok_or_else(|| stop("Could not find the program that starts Windows"))?;
    let failed = |e| stop(format!("Could not write a work file: {e}"));
    fs::write(&program, bytes).map_err(failed)?;
    let mark = work.join("mark.txt");
    fs::write(
        &mark,
        concat!("Ferro USB ", env!("CARGO_PKG_VERSION"), "\r\n"),
    )
    .map_err(failed)?;
    let help = work.join("help.txt");
    fs::write(&help, include_str!("drivers.txt")).map_err(failed)?;

    let disk = windows.join(r"Boot\DVD\EFI");
    let menu = sharp_menu(&disk.join("BCD"), work.join("menu.bcd"), control);
    let mut files = vec![
        (program, PathBuf::from(r"EFI\Boot").join(FIRST_PROGRAM)),
        (menu, r"EFI\Microsoft\Boot\BCD".into()),
        (disk.join("boot.sdi"), r"boot\boot.sdi".into()),
        (image.to_owned(), r"sources\boot.wim".into()),
        (mark, FERRO_USB_MARK.into()),
        (help, Path::new(DRIVERS).join("read me.txt")),
    ];
    if let Some((missing, _)) = files.iter().find(|(from, _)| !from.is_file()) {
        let name = missing
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        return Err(stop(format!(
            "This Windows is missing a start file: {name}"
        )));
    }
    for font in fs::read_dir(windows.join(r"Boot\Fonts"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let place = Path::new(r"EFI\Microsoft\Boot\Fonts").join(font.file_name());
        files.push((font.path(), place));
    }
    Ok(files)
}

/// What a PC without UEFI needs on top. Empty if this Windows does not have all of it.
fn old_files(work: &Path, control: &Control) -> Vec<(PathBuf, PathBuf)> {
    let windows = system32().parent().map(Path::to_owned).unwrap_or_default();
    let mut files = vec![
        (windows.join(r"Boot\PCAT\bootmgr"), PathBuf::from("bootmgr")),
        (windows.join(r"Boot\DVD\PCAT\BCD"), r"boot\BCD".into()),
    ];
    if cfg!(target_arch = "aarch64") || files.iter().any(|(from, _)| !from.is_file()) {
        return Vec::new();
    }
    let menu = &mut files[1].0;
    *menu = sharp_menu(menu, work.join("old-menu.bcd"), control);
    for font in fs::read_dir(windows.join(r"Boot\Fonts"))
        .into_iter()
        .flatten()
        .flatten()
    {
        files.push((font.path(), Path::new(r"boot\fonts").join(font.file_name())));
    }
    files
}

/// Windows' own program that lets old PCs start from a drive. This Windows or its recovery
/// system has it. None if the recovery system cannot be started that way.
fn starter(system: &Path, work: &Path) -> Option<PathBuf> {
    if !system.join(r"Windows\System32\boot\winload.exe").is_file() {
        return None;
    }
    let own = system32().join("bootsect.exe");
    if own.is_file() {
        return Some(own);
    }
    let copy = work.join("bootsect.exe");
    fs::copy(system.join(r"Windows\System32\bootsect.exe"), &copy).ok()?;
    Some(copy)
}

/// Puts the first bit of program an old PC runs on the USB. False if Windows could not do
/// it. The USB still starts newer PCs then.
fn add_starter(program: &Path, drive: &Drive) -> Result<bool, Error> {
    let volume = wait_for_volume(drive.number, MIB)?;
    let Ok(letter) = Letter::of(&volume) else {
        return Ok(false);
    };
    let words = ["/nt60", letter.short(), "/mbr", "/force"].map(OsStr::new);
    // A full path is used as it is.
    let done = run(&program.to_string_lossy(), &words);
    Ok(done.is_ok_and(|done| done.status.success()))
}

/// Looks at the USB itself, because a PC that finds nothing there shows only a black screen.
fn has_starter(disk: &mut RawDisk) -> Result<bool, Error> {
    let table = get(disk, 0, SECTOR as usize)?;
    // The program is spread over the first sectors of the partition.
    let start = get(disk, MIB, 32 * SECTOR as usize)?;
    let names_program = start.windows(7).any(|word| word == b"BOOTMGR");
    Ok(table[0] != 0 && table[446] == 0x80 && names_program)
}

/// One FAT32 partition, which is what a PC can start from.
fn prepare(disk: &mut RawDisk, drive: &Drive) -> Result<(), Error> {
    let id = new_guid()?;
    let size = (drive.size - 2 * MIB).min(LARGEST) / MIB * MIB;
    let serial = u32::from_le_bytes(id[4..8].try_into().unwrap_or_default());
    for (at, bytes) in format_fat32(size, SECTOR as u32, MIB / SECTOR, serial, b"FERRO      ") {
        put(disk, MIB + at, &bytes)?;
    }
    let layout = Layout {
        style: Style::Mbr,
        id,
        partitions: vec![Partition {
            start: MIB,
            size,
            kind: Kind::Mbr(0x0C),
            id: [0; 16],
            attributes: 0,
            name: [0; 36],
            active: true,
            logical: false,
        }],
    };
    for (at, bytes) in encode(&layout, drive.size, SECTOR, &[], |_| true) {
        put(disk, at, &bytes)?;
    }
    disk.flush().map_err(flash_core::Error::WriteDrive)?;
    Ok(())
}

/// Copies the files and reads them back.
fn fill(
    drive: &Drive,
    files: &[(PathBuf, PathBuf)],
    total: u64,
    control: &Control,
) -> Result<(), Error> {
    let volume = wait_for_volume(drive.number, MIB)?;
    let root = PathBuf::from(format!(r"{}\", volume.device));
    let mut buffer = vec![0; 1024 * 1024];
    let mut sums = Vec::new();
    let mut done = 0;
    for (from, to) in files {
        let place = root.join(to);
        let folder = place.parent().unwrap_or(&root);
        fs::create_dir_all(folder).map_err(flash_core::Error::WriteDrive)?;
        let mut from =
            File::open(from).map_err(|e| stop(format!("Could not read a work file: {e}")))?;
        let mut to = File::create(&place).map_err(flash_core::Error::WriteDrive)?;
        let mut sum = Xxh3::new();
        loop {
            control.check()?;
            let length = from
                .read(&mut buffer)
                .map_err(|e| stop(format!("Could not read a work file: {e}")))?;
            if length == 0 {
                break;
            }
            sum.update(&buffer[..length]);
            to.write_all(&buffer[..length])
                .map_err(flash_core::Error::WriteDrive)?;
            done += length as u64;
            let part = done as f32 / total.max(1) as f32;
            control.report(Phase::Writing, done, 0.6 + 0.25 * part);
        }
        to.sync_all().map_err(flash_core::Error::WriteDrive)?;
        sums.push(sum.digest());
    }

    // Without this, Windows would answer from memory and not from the USB.
    if let Ok(file) = open(&volume.device, Access::Write, 0) {
        let _ = file.sync_all();
        let _ = ioctl(&file, FSCTL_LOCK_VOLUME, &[], &mut []);
        let _ = ioctl(&file, FSCTL_DISMOUNT_VOLUME, &[], &mut []);
    }
    done = 0;
    for ((_, to), expected) in files.iter().zip(sums) {
        let mut file = File::open(root.join(to)).map_err(flash_core::Error::ReadDrive)?;
        let mut sum = Xxh3::new();
        loop {
            control.check()?;
            let length = file
                .read(&mut buffer)
                .map_err(flash_core::Error::ReadDrive)?;
            if length == 0 {
                break;
            }
            sum.update(&buffer[..length]);
            done += length as u64;
            let part = done as f32 / total.max(1) as f32;
            control.report(Phase::Verifying, done, 0.85 + 0.15 * part);
        }
        if sum.digest() != expected {
            return Err(flash_core::Error::VerifyFailed.into());
        }
    }
    Ok(())
}
