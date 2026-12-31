//! Small helpers around Windows.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::sleep;
use std::time::Duration;

use drives::volume::{self, Volume};
use flash_core::{AlignedBuf, Target};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID, NO_ERROR};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_BACKUP_NAME,
    SE_CREATE_SYMBOLIC_LINK_NAME, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, SE_SECURITY_NAME,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    DeleteVolumeMountPointW, FILE_FLAG_BACKUP_SEMANTICS, GetLogicalDrives, SetVolumeMountPointW,
};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{GUID, HSTRING};

use crate::{Error, stop};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

pub fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Keeps the PC awake until it is dropped, on the thread that made it.
pub struct Awake;

impl Awake {
    pub fn new() -> Self {
        // SAFETY: only changes a flag of this thread.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        Self
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Lets this process read and write files that belong to Windows or to other people.
/// Administrators have these rights, but they are switched off until asked for.
pub fn allow_all_files() -> Result<(), Error> {
    let mut token = HANDLE::default();
    // SAFETY: the token is closed below, and every pointer outlives its call.
    unsafe {
        let access = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
        OpenProcessToken(GetCurrentProcess(), access, &mut token)
            .map_err(|_| drives::Error::NeedsAdmin)?;
        let mut allowed = true;
        // Only links between files need the last one, and most drives have none.
        for (name, needed) in [
            (SE_BACKUP_NAME, true),
            (SE_RESTORE_NAME, true),
            (SE_SECURITY_NAME, true),
            (SE_CREATE_SYMBOLIC_LINK_NAME, false),
        ] {
            let mut id = LUID::default();
            let wanted = LookupPrivilegeValueW(None, name, &mut id).and_then(|()| {
                let state = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: id,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(token, false, Some(&state), 0, None, None)
            });
            // It also reports success when it has changed nothing.
            let done = wanted.is_ok() && GetLastError() == NO_ERROR;
            allowed &= done || !needed;
        }
        let _ = CloseHandle(token);
        if allowed {
            Ok(())
        } else {
            Err(drives::Error::NeedsAdmin.into())
        }
    }
}

/// `C:\Windows\System32`, asked from Windows and not from the environment, which any
/// program can change.
pub fn system32() -> PathBuf {
    let mut path = [0u16; 260];
    // SAFETY: the buffer outlives the call.
    unsafe { GetSystemDirectoryW(Some(&mut path)) };
    volume::text(&path).into()
}

/// Runs one of Windows' own programs without a window.
pub fn run(program: &str, arguments: &[&OsStr]) -> io::Result<Output> {
    Command::new(system32().join(program))
        .args(arguments)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

pub fn new_guid() -> Result<clone_core::Guid, Error> {
    let id =
        GUID::new().map_err(|e| stop(format!("Windows gave no new identity: {}", e.message())))?;
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&id.data1.to_le_bytes());
    bytes[4..6].copy_from_slice(&id.data2.to_le_bytes());
    bytes[6..8].copy_from_slice(&id.data3.to_le_bytes());
    bytes[8..].copy_from_slice(&id.data4);
    Ok(bytes)
}

/// Writes whole sectors from ordinary memory.
pub fn put(target: &mut dyn Target, offset: u64, bytes: &[u8]) -> Result<(), Error> {
    let mut buf = AlignedBuf::new(bytes.len());
    buf.copy_from_slice(bytes);
    target
        .write_at(offset, &buf)
        .map_err(|e| flash_core::Error::WriteDrive(e).into())
}

pub fn get(target: &mut dyn Target, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
    let mut buf = AlignedBuf::new(len);
    target
        .read_at(offset, &mut buf)
        .map_err(flash_core::Error::ReadDrive)?;
    Ok(buf.to_vec())
}

/// Windows needs a moment before it shows the partitions of a changed drive.
pub fn wait_for_volume(disk: u32, start: u64) -> Result<Volume, Error> {
    for _ in 0..120 {
        if let Some(found) = volume::list()
            .into_iter()
            .find(|v| v.lies_at(disk, start))
        {
            return Ok(found);
        }
        sleep(Duration::from_millis(250));
    }
    Err(stop("Windows does not show the new partitions"))
}

/// A drive letter for programs that cannot work without one. A letter that was added
/// here is removed again.
pub struct Letter {
    /// Such as `S:\`.
    pub root: String,
    added: bool,
}

impl Letter {
    pub fn of(volume: &Volume) -> Result<Self, Error> {
        if let Some(root) = volume.mounts.iter().find(|m| m.len() == 3) {
            return Ok(Self {
                root: root.clone(),
                added: false,
            });
        }
        let name = HSTRING::from(format!(r"{}\", volume.device));
        // SAFETY: only asks which letters are taken.
        let taken = unsafe { GetLogicalDrives() };
        for letter in (b'G'..=b'Z').rev().filter(|l| taken & 1 << (l - b'A') == 0) {
            let root = format!(r"{}:\", letter as char);
            // SAFETY: both names outlive the call.
            if unsafe { SetVolumeMountPointW(&HSTRING::from(&root), &name) }.is_ok() {
                return Ok(Self { root, added: true });
            }
        }
        Err(stop("There is no free drive letter"))
    }
    /// Such as `S:`.
    pub fn short(&self) -> &str {
        &self.root[..2]
    }
}

impl Drop for Letter {
    fn drop(&mut self) {
        if self.added {
            // SAFETY: the name outlives the call.
            let _ = unsafe { DeleteVolumeMountPointW(&HSTRING::from(&self.root)) };
        }
    }
}

/// Writes a file even where only Windows itself may write.
pub fn put_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
