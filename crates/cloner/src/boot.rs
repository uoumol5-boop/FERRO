//! Makes a copied Windows start from its new drive.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;

use clone_core::{Layout, Partition, Style};
use drives::volume::Volume;
use windows::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_BINARY, REG_DWORD, REG_SAM_FLAGS,
    RegCloseKey, RegEnumValueW, RegLoadKeyW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    RegUnLoadKeyW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::sys::{Letter, put_file, run};
use crate::{Error, stop};

/// The place every PC looks at when it knows nothing about a drive.
#[cfg(target_arch = "aarch64")]
pub const FIRST_PROGRAM: &str = "bootaa64.efi";
#[cfg(not(target_arch = "aarch64"))]
pub const FIRST_PROGRAM: &str = "bootx64.efi";

/// The old and the new name of a partition, the way Windows stores them.
pub type Renamed = (Vec<u8>, Vec<u8>);

pub struct Boot<'a> {
    /// The new volume with Windows on it.
    pub windows: &'a Volume,
    /// The volumes of all other copies of Windows on the same drive.
    pub others: &'a [Volume],
    /// The new volume the PC starts from. It can be the same one.
    pub start: &'a Volume,
    pub uefi: bool,
    pub renamed: &'a [Renamed],
    /// The start program this PC trusts, for a start partition that is still empty.
    pub trusted: Option<&'a [u8]>,
}

/// Letters for volumes. A volume can only have one, so it is never asked for twice.
#[derive(Default)]
struct Letters(Vec<(String, Letter)>);

impl Letters {
    fn root(&mut self, volume: &Volume) -> Result<String, Error> {
        if let Some((_, letter)) = self.0.iter().find(|(device, _)| *device == volume.device) {
            return Ok(letter.root.clone());
        }
        let letter = Letter::of(volume)?;
        let root = letter.root.clone();
        self.0.push((volume.device.clone(), letter));
        Ok(root)
    }
}

/// A Windows that was only half shut down keeps its memory in a file, and would go on from
/// there. That memory knows nothing of what was changed on the drive since then, and Windows
/// would damage it. Without the file it starts normally. It makes a new one by itself.
pub fn forget_sleep(root: &str) {
    let _ = fs::remove_file(format!("{root}hiberfil.sys"));
}

/// Gets a copied Windows ready for its new drive. The PC would otherwise look for the old one.
fn settle(root: &str, renamed: &[Renamed]) -> Result<(), Error> {
    forget_sleep(root);
    fix_registry(&Path::new(root).join(r"Windows\System32"), renamed)
}

pub fn make_startable(boot: &Boot) -> Result<(), Error> {
    let mut letters = Letters::default();
    let windows = letters.root(boot.windows)?;
    settle(&windows, boot.renamed)?;
    // The one that starts by itself comes last, because the last one wins.
    let mut all = Vec::new();
    for other in boot.others {
        let root = letters.root(other)?;
        if settle(&root, boot.renamed).is_ok() {
            all.push(root);
        }
    }
    all.push(windows.clone());

    // Windows XP has none of these files. It starts from the ones that were copied.
    if !boot.uefi && !Path::new(&windows).join(r"Windows\Boot").is_dir() {
        return Ok(());
    }
    let start = letters.root(boot.start)?;
    let root = Path::new(&start);
    let folder = root.join(if boot.uefi {
        r"EFI\Microsoft\Boot"
    } else {
        "Boot"
    });
    let program = folder.join("bootmgfw.efi");
    // The one that already works on this PC is better than the one Windows would add.
    let trusted = fs::read(&program)
        .ok()
        .or_else(|| boot.trusted.map(<[u8]>::to_vec));

    for old in ["BCD", "BCD.LOG", "BCD.LOG1", "BCD.LOG2"] {
        let _ = fs::remove_file(folder.join(old));
    }
    let kind = if boot.uefi { "UEFI" } else { "BIOS" };
    let mut wrote = false;
    for root in &all {
        let from = OsString::from(format!("{root}Windows"));
        let words: [&OsStr; 5] = [
            &from,
            "/s".as_ref(),
            start[..2].as_ref(),
            "/f".as_ref(),
            kind.as_ref(),
        ];
        let done =
            run("bcdboot.exe", &words).map_err(|e| stop(format!("Could not run bcdboot: {e}")))?;
        wrote = done.status.success();
    }
    if !wrote || !folder.join("BCD").is_file() {
        return Err(stop("Windows could not write its start files"));
    }
    if boot.uefi {
        let failed = |e| stop(format!("Could not write the start program: {e}"));
        if let Some(trusted) = &trusted {
            put_file(&program, trusted).map_err(failed)?;
        }
        let first = root.join(r"EFI\Boot").join(FIRST_PROGRAM);
        // Linux puts its own program there, and that one must stay.
        if fs::read(&first).map_or(true, |bytes| is_microsofts(&bytes)) {
            let _ = fs::create_dir_all(root.join(r"EFI\Boot"));
            fs::copy(&program, &first).map_err(failed)?;
        }
    }
    Ok(())
}

/// Looks for the company name in the description Windows shows for a file.
fn is_microsofts(program: &[u8]) -> bool {
    let name: Vec<u8> = "Microsoft Corporation"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    program.windows(name.len()).any(|part| part == name)
}

/// The name of a partition in Windows' list of drive letters.
pub fn letter_name(layout: &Layout, partition: &Partition) -> Vec<u8> {
    // The volumes of a dynamic drive have an identity in both kinds of table.
    if layout.style == Style::Gpt || partition.id != [0; 16] {
        [b"DMIO:ID:".as_slice(), &partition.id].concat()
    } else {
        [&layout.id[..4], &partition.start.to_le_bytes()].concat()
    }
}

const LOADED: PCWSTR = w!("FerroCopy");

/// Opens the copied Windows' own settings, so its C: is still C: on the new drive.
fn fix_registry(system: &Path, renamed: &[Renamed]) -> Result<(), Error> {
    let hive = HSTRING::from(system.join(r"config\SYSTEM").as_path());
    // SAFETY: the names outlive the calls, and everything opened inside is closed before
    // the settings are closed again.
    unsafe {
        // Left over if Ferro was stopped at the wrong moment.
        let _ = RegUnLoadKeyW(HKEY_LOCAL_MACHINE, LOADED);
        check(RegLoadKeyW(HKEY_LOCAL_MACHINE, LOADED, &hive))?;
        let fixed = rename_letters(renamed).and_then(|()| start_with_any_drive(system));
        let closed = check(RegUnLoadKeyW(HKEY_LOCAL_MACHINE, LOADED));
        fixed.and(closed)
    }
}

fn check(result: WIN32_ERROR) -> Result<(), Error> {
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(stop(format!(
            "Could not change the settings of the copied Windows (error {})",
            result.0
        )))
    }
}

struct Key(HKEY);

impl Key {
    fn open(path: &str, access: REG_SAM_FLAGS) -> Option<Self> {
        let mut key = HKEY::default();
        let path = HSTRING::from(format!(r"FerroCopy\{path}"));
        // SAFETY: the path outlives the call, and the key is closed when it is dropped.
        let result = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, &path, None, access, &mut key) };
        result.is_ok().then_some(Self(key))
    }

    fn number(&self, name: PCWSTR) -> Option<u32> {
        let (mut value, mut size) = (0u32, 4);
        // SAFETY: the value has room for four bytes.
        let result = unsafe {
            RegQueryValueExW(
                self.0,
                name,
                None,
                None,
                Some((&raw mut value).cast()),
                Some(&mut size),
            )
        };
        (result.is_ok() && size == 4).then_some(value)
    }

    fn set_number(&self, name: PCWSTR, value: u32) -> Result<(), Error> {
        // SAFETY: the name outlives the call.
        check(unsafe { RegSetValueExW(self.0, name, None, REG_DWORD, Some(&value.to_le_bytes())) })
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is not used after this.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn rename_letters(renamed: &[Renamed]) -> Result<(), Error> {
    let Some(key) = Key::open("MountedDevices", KEY_READ | KEY_WRITE) else {
        // A Windows that has never started has no list yet.
        return Ok(());
    };
    let mut name = [0u16; 1024];
    let mut data = [0u8; 1024];
    for index in 0.. {
        let (mut name_length, mut length) = (name.len() as u32, data.len() as u32);
        // SAFETY: both buffers have the lengths that are given.
        let result = unsafe {
            RegEnumValueW(
                key.0,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_length,
                None,
                None,
                Some(data.as_mut_ptr()),
                Some(&mut length),
            )
        };
        if result.is_err() {
            break;
        }
        let old = &data[..length as usize];
        if let Some((_, new)) = renamed.iter().find(|(from, _)| from == old) {
            // SAFETY: the name ends with a zero, which RegEnumValueW has written.
            check(unsafe {
                RegSetValueExW(key.0, PCWSTR(name.as_ptr()), None, REG_BINARY, Some(new))
            })?;
        }
    }
    Ok(())
}

/// Windows' own drivers for NVMe and SATA drives.
const NEEDED: [&str; 2] = ["stornvme", "storahci"];
/// The ones that older PCs use, and an older Windows has instead.
const USEFUL: [&str; 7] = [
    "msahci",
    "pciide",
    "intelide",
    "atapi",
    "iaStorV",
    "iaStorAV",
    "amdsata",
];

/// Windows switches off drivers it did not need. A copy that moves from a SATA to an NVMe
/// drive, or to another PC, needs the other one, or it stops with a blue screen.
fn start_with_any_drive(system: &Path) -> Result<(), Error> {
    let next = Key::open("Select", KEY_READ).and_then(|key| key.number(w!("Default")));
    let set = format!("ControlSet{:03}", next.unwrap_or(1));
    for driver in USEFUL {
        let _ = switch_on(system, &set, driver);
    }
    NEEDED
        .iter()
        .try_for_each(|driver| switch_on(system, &set, driver))
}

fn switch_on(system: &Path, set: &str, driver: &str) -> Result<(), Error> {
    // Windows does not start at all if the file of such a driver is missing.
    let file = system.join("drivers").join(format!("{driver}.sys"));
    let path = format!(r"{set}\Services\{driver}");
    let key = Key::open(&path, KEY_READ | KEY_WRITE).filter(|_| file.is_file());
    let Some(key) = key else {
        return Ok(());
    };
    key.set_number(w!("Start"), 0)?;
    match Key::open(&format!(r"{path}\StartOverride"), KEY_READ | KEY_WRITE) {
        Some(key) => key.set_number(w!("0"), 0),
        None => Ok(()),
    }
}
