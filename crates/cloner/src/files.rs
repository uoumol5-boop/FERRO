//! Copies a volume file by file, for a new drive that is smaller than the old one.
//!
//! Every file keeps its content, extra streams, owner, permissions, links, times, short
//! name and attributes.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::ptr::null_mut;

use clone_core::{Meter, is_damage};
use drives::least_size;
use drives::volume::{Access, ioctl, open};
use flash_core::{AlignedBuf, Control};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, GENERIC_READ, GENERIC_WRITE, HANDLE, NTSTATUS,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, BackupRead, BackupWrite, DELETE, FILE_ATTRIBUTE_COMPRESSED,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE, FILE_BASIC_INFO,
    FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAG_SEQUENTIAL_SCAN, FILE_WRITE_ATTRIBUTES, FIND_FIRST_EX_LARGE_FETCH, FileBasicInfo,
    FileCaseSensitiveInfo, FindClose, FindExInfoStandard, FindExSearchNameMatch, FindFirstFileExW,
    FindNextFileW, GetCompressedFileSizeW, GetFileInformationByHandle,
    GetFileInformationByHandleEx, INVALID_FILE_SIZE, SYNCHRONIZE, SetFileInformationByHandle,
    SetFileShortNameW, WIN32_FIND_DATAW, WRITE_DAC, WRITE_OWNER,
};
use windows::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE,
};
use windows::core::PCWSTR;
use xxhash_rust::xxh3::{xxh3_64, xxh3_64_with_seed};

use crate::sys::{handle, wide};
use crate::{Error, stop};

const BUFFER: usize = 1024 * 1024;
const PAGE: usize = 4096;
const SHARE_ALL: u32 = 7;
/// The part of the permissions that says what is logged.
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;
/// Windows makes these new. The first one holds old snapshots of the old drive.
const LEFT_OUT: [&str; 5] = [
    "System Volume Information",
    "pagefile.sys",
    "swapfile.sys",
    "hiberfil.sys",
    "DumpStack.log.tmp",
];
/// Files whose content is kept in a way only Windows itself can read.
const HIDDEN_CONTENT: [u32; 2] = [0x8000_0017, 0x8000_0013];
/// The attributes a program may set. The others follow from how a file is stored.
const SETTABLE: u32 = 0x001A_31A7;

mod stream {
    pub const DATA: u32 = 1;
    pub const EXTENDED_ATTRIBUTES: u32 = 2;
    pub const ALTERNATE_DATA: u32 = 4;
    pub const SPARSE_BLOCK: u32 = 9;
    pub const TRANSACTION: u32 = 10;
}

struct Entry {
    name: OsString,
    short: [u16; 14],
    attributes: u32,
    /// What kind of link it is, if it is one.
    link: u32,
    size: u64,
}

impl Entry {
    fn has(&self, attribute: u32) -> bool {
        self.attributes & attribute != 0
    }
    fn is_folder(&self) -> bool {
        self.has(FILE_ATTRIBUTE_DIRECTORY.0)
    }
    /// A link to another place, or a file that lives in the cloud.
    fn is_link(&self) -> bool {
        self.has(FILE_ATTRIBUTE_REPARSE_POINT.0)
    }
}

/// What is in a folder. The first level leaves out what Windows makes new.
fn entries(folder: &OsStr, first_level: bool) -> io::Result<Vec<Entry>> {
    let mut found = Vec::new();
    let pattern = wide(&join(folder, OsStr::new("*")));
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: the pattern and the data outlive the calls, and the search is closed below.
    unsafe {
        let search = FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoStandard,
            (&raw mut data).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        );
        let search = match search {
            Ok(search) => search,
            // The top of an empty volume has not even "." in it.
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                return Ok(found);
            }
            Err(error) => return Err(error.into()),
        };
        let end = loop {
            let length = data.cFileName.iter().position(|&c| c == 0).unwrap_or(260);
            let name = OsString::from_wide(&data.cFileName[..length]);
            let skipped = name == "." || name == ".." || first_level && is_left_out(&name);
            if !skipped {
                found.push(Entry {
                    name,
                    short: data.cAlternateFileName,
                    attributes: data.dwFileAttributes,
                    link: data.dwReserved0,
                    size: u64::from(data.nFileSizeHigh) << 32 | u64::from(data.nFileSizeLow),
                });
            }
            if let Err(error) = FindNextFileW(search, &mut data) {
                break error;
            }
        };
        let _ = FindClose(search);
        if end.code() != ERROR_NO_MORE_FILES.to_hresult() {
            return Err(end.into());
        }
    }
    Ok(found)
}

fn is_left_out(name: &OsStr) -> bool {
    LEFT_OUT
        .iter()
        .any(|left_out| name.eq_ignore_ascii_case(left_out))
}

fn join(folder: &OsStr, name: &OsStr) -> OsString {
    let mut path = folder.to_owned();
    path.push("\\");
    path.push(name);
    path
}

/// Opens a file as it is, even if it belongs to someone else.
fn look(path: &OsStr, access: u32, is_link: bool) -> io::Result<File> {
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_SEQUENTIAL_SCAN.0;
    if is_link {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT.0;
    }
    OpenOptions::new()
        .access_mode(access)
        .share_mode(SHARE_ALL)
        .custom_flags(flags)
        .open(path)
}

fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut found = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open and the result outlives the call.
    unsafe { GetFileInformationByHandle(handle(file), &mut found) }?;
    Ok(found)
}

fn identity(found: &BY_HANDLE_FILE_INFORMATION) -> u64 {
    u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow)
}

/// How much there is to copy.
#[derive(Default)]
pub struct Amount {
    /// What will be read.
    pub bytes: u64,
    /// The size a new volume needs for it.
    pub least: u64,
}

/// Looks at every file before anything is erased, and stops if one could not be copied.
pub fn measure(root: &str, control: &Control) -> Result<Amount, Error> {
    let mut amount = Amount::default();
    let mut seen = HashSet::new();
    let mut space = 0;
    let mut folders = vec![(OsString::from(root), true, false)];
    while let Some((folder, first_level, in_windows)) = folders.pop() {
        control.check()?;
        let found = match entries(&folder, first_level) {
            Ok(found) => found,
            Err(error) if can_be_skipped(&error) => continue,
            Err(error) => return Err(flash_core::Error::ReadOld(error).into()),
        };
        for entry in found {
            if entry.has(FILE_ATTRIBUTE_ENCRYPTED.0) {
                return Err(stop(
                    "The old drive has encrypted files. They need a new drive that is as big",
                ));
            }
            if entry.is_link() && HIDDEN_CONTENT.contains(&entry.link) {
                return Err(stop(
                    "The old drive has specially packed files. They need a new drive that is as big",
                ));
            }
            // Room for its line in the list of files.
            space += 1536;
            let path = join(&folder, &entry.name);
            if entry.is_folder() {
                if !entry.is_link() {
                    let windows = first_level && entry.name.eq_ignore_ascii_case("Windows");
                    folders.push((path, false, in_windows || windows));
                }
                continue;
            }
            // Windows keeps many of its files under two names. They take space only once.
            if in_windows {
                let file = look(&path, 0, entry.is_link()).and_then(|file| information(&file));
                if file.is_ok_and(|f| f.nNumberOfLinks > 1 && !seen.insert(identity(&f))) {
                    continue;
                }
            }
            let packed = entry.has(FILE_ATTRIBUTE_COMPRESSED.0 | FILE_ATTRIBUTE_SPARSE_FILE.0);
            let size = if packed {
                size_on_drive(&path).unwrap_or(entry.size)
            } else {
                entry.size
            };
            space += size.next_multiple_of(PAGE as u64);
            // Packed files are read unpacked, but holes are not read at all.
            amount.bytes += if entry.has(FILE_ATTRIBUTE_SPARSE_FILE.0) {
                size
            } else {
                entry.size
            };
        }
    }
    amount.least = least_size(space);
    Ok(amount)
}

fn size_on_drive(path: &OsStr) -> Option<u64> {
    let name = wide(path);
    let mut high = 0;
    // SAFETY: the name and the number outlive the call.
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(name.as_ptr()), Some(&mut high)) };
    (low != INVALID_FILE_SIZE).then(|| u64::from(high) << 32 | u64::from(low))
}

/// One file that cannot be read should not stop the copy. A drive that is gone should.
fn can_be_skipped(error: &io::Error) -> bool {
    // No access, in use, blocked by a virus scanner, or only in the cloud.
    is_damage(error) || matches!(error.raw_os_error(), Some(5 | 32 | 225 | 358..=404 | 1920))
}

/// The new drive is full, broken, protected or gone. Anything else is about one file.
fn is_drive_trouble(error: &io::Error) -> bool {
    is_damage(error)
        || matches!(
            error.raw_os_error(),
            Some(19 | 21 | 29 | 31 | 39 | 55 | 112 | 433 | 1167)
        )
}

/// Copies one volume and remembers what every file must hold.
pub struct Files {
    /// The top folders, without the last backslash.
    from: OsString,
    to: OsString,
    /// Files with more than one name, and where the first one was copied to.
    linked: HashMap<u64, (OsString, u64)>,
    /// The sum of each file, by a number made from its path.
    sums: HashMap<u64, u64>,
    buffer: Vec<u8>,
    /// Files that could not be copied.
    pub skipped: u64,
}

enum Trouble {
    Read(io::Error),
    Write(io::Error),
    Stop(flash_core::Error),
}

impl From<flash_core::Error> for Trouble {
    fn from(error: flash_core::Error) -> Self {
        Self::Stop(error)
    }
}

impl Files {
    pub fn new(from: &str, to: &str) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            linked: HashMap::new(),
            sums: HashMap::new(),
            buffer: vec![0; BUFFER],
            skipped: 0,
        }
    }

    pub fn copy(&mut self, meter: &mut Meter) -> Result<(), Error> {
        let (from, to) = (self.from.clone(), self.to.clone());
        self.folder(&from, &to, true, meter)?;
        // The top folder itself has permissions too. Windows does not let all of it change.
        let (from, to) = (join(&from, OsStr::new("")), join(&to, OsStr::new("")));
        if let (Ok(old), Ok(new)) = (look(&from, reading(), false), look(&to, writing(), false)) {
            let _ = self.content(&old, Some(&new), meter);
        }
        Ok(())
    }

    fn folder(
        &mut self,
        from: &OsStr,
        to: &OsStr,
        first_level: bool,
        meter: &mut Meter,
    ) -> Result<(), Error> {
        let found = match entries(from, first_level) {
            Ok(found) => found,
            Err(error) if can_be_skipped(&error) => {
                self.skipped += 1;
                return Ok(());
            }
            Err(error) => return Err(flash_core::Error::ReadOld(error).into()),
        };
        for entry in found {
            let (old, new) = (join(from, &entry.name), join(to, &entry.name));
            match self.entry(&entry, &old, &new, meter) {
                Ok(()) => {}
                Err(Trouble::Read(error)) if can_be_skipped(&error) => self.skip(&entry, &new),
                Err(Trouble::Write(error)) if !is_drive_trouble(&error) => self.skip(&entry, &new),
                Err(Trouble::Read(error)) => return Err(flash_core::Error::ReadOld(error).into()),
                Err(Trouble::Write(error)) => {
                    return Err(flash_core::Error::WriteDrive(error).into());
                }
                Err(Trouble::Stop(error)) => return Err(error.into()),
            }
            if entry.is_folder() && !entry.is_link() {
                self.folder(&old, &new, false, meter)?;
                // Filling a folder changes its times, so they are set at the end.
                if let (Ok(old), Ok(new)) =
                    (look(&old, reading(), false), look(&new, writing(), false))
                {
                    let _ = set_times(&old, &new);
                }
            }
        }
        Ok(())
    }

    /// Leaves out one file. A folder is still made, because what is in it can be copied.
    fn skip(&mut self, entry: &Entry, new: &OsStr) {
        self.skipped += 1;
        let _ = if entry.is_folder() {
            fs::create_dir(new)
        } else {
            fs::remove_file(new)
        };
    }

    fn entry(
        &mut self,
        entry: &Entry,
        from: &OsStr,
        to: &OsStr,
        meter: &mut Meter,
    ) -> Result<(), Trouble> {
        let old = look(from, reading(), entry.is_link()).map_err(Trouble::Read)?;
        let mut own = None;
        let new = if entry.is_folder() {
            fs::create_dir(to).map_err(Trouble::Write)?;
            let new = look(to, writing(), true).map_err(Trouble::Write)?;
            keep_letter_case(&old, &new);
            new
        } else {
            let found = information(&old).map_err(Trouble::Read)?;
            if found.nNumberOfLinks > 1 {
                if let Some((first, sum)) = self.linked.get(&identity(&found)) {
                    link(to, first).map_err(Trouble::Write)?;
                    self.sums.insert(self.key(to), *sum);
                    return Ok(());
                }
                own = Some(identity(&found));
            }
            let new = OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(writing())
                .share_mode(SHARE_ALL)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(to)
                .map_err(Trouble::Write)?;
            if entry.has(FILE_ATTRIBUTE_SPARSE_FILE.0) {
                ioctl(&new, FSCTL_SET_SPARSE, &[], &mut []).map_err(Trouble::Write)?;
            }
            new
        };
        if entry.has(FILE_ATTRIBUTE_COMPRESSED.0) && !entry.is_folder() {
            let _ = ioctl(&new, FSCTL_SET_COMPRESSION, &1u16.to_le_bytes(), &mut []);
        }

        let sum = self.content(&old, Some(&new), meter)?;
        set_times(&old, &new).map_err(Trouble::Write)?;
        if entry.short[0] != 0 {
            // Another file may already have it. Then this one keeps the name it got.
            // SAFETY: the file is open and the name ends with a zero.
            let _ = unsafe { SetFileShortNameW(handle(&new), PCWSTR(entry.short.as_ptr())) };
        }
        if !entry.is_folder() {
            self.sums.insert(self.key(to), sum);
            if let Some(own) = own {
                self.linked.insert(own, (to.to_owned(), sum));
            }
        }
        Ok(())
    }

    /// The path below the new top folder, as a number.
    fn key(&self, path: &OsStr) -> u64 {
        xxh3_64(&path.as_encoded_bytes()[self.to.len()..])
    }

    /// Reads everything that belongs to a file and returns a sum of its data. With `to` it
    /// is also written, together with the owner and the permissions.
    fn content(
        &mut self,
        from: &File,
        to: Option<&File>,
        meter: &mut Meter,
    ) -> Result<u64, Trouble> {
        let mut reader = Reader {
            file: from,
            state: null_mut(),
            whole: to.is_some(),
        };
        let mut writer = to.map(|file| Writer {
            file,
            state: null_mut(),
        });
        let mut write = |bytes: &[u8]| match &mut writer {
            Some(writer) => writer.put(bytes).map_err(Trouble::Write),
            None => Ok(()),
        };
        let mut sum = 0u64;
        let mut owner = 0;
        loop {
            // A number for the kind, its attributes, its size and the length of its name.
            let mut head = [0; 20];
            if !reader.fill(&mut head)? {
                return Ok(sum);
            }
            let number = |at: usize| {
                u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]])
            };
            let kind = number(0);
            let mut left = u64::from(number(8)) | u64::from(number(12)) << 32;
            let mut name = vec![0; number(16) as usize];
            reader.fill(&mut name)?;

            if kind == stream::EXTENDED_ATTRIBUTES && left <= BUFFER as u64 {
                let mut data = vec![0; left as usize];
                reader.fill(&mut data)?;
                let kept = without_system_attributes(&data);
                if !kept.is_empty() {
                    head[8..16].copy_from_slice(&(kept.len() as u64).to_le_bytes());
                    write(&head)?;
                    write(&kept)?;
                }
                continue;
            }
            let wanted = kind != stream::TRANSACTION;
            if wanted {
                write(&head)?;
                write(&name)?;
            }
            let mut at = 0;
            let is_data = match kind {
                stream::DATA | stream::ALTERNATE_DATA => {
                    owner = xxh3_64(&name);
                    true
                }
                stream::SPARSE_BLOCK => {
                    let mut place = [0; 8];
                    reader.fill(&mut place)?;
                    write(&place)?;
                    at = u64::from_le_bytes(place);
                    left = left.saturating_sub(8);
                    true
                }
                _ => false,
            };
            while left > 0 {
                let length = left.min(BUFFER as u64) as usize;
                let part = &mut self.buffer[..length];
                if !reader.fill(part)? {
                    return Err(Trouble::Read(io::ErrorKind::UnexpectedEof.into()));
                }
                if wanted {
                    write(part)?;
                }
                if is_data {
                    sum = sum.wrapping_add(sum_of(part, at, owner));
                    meter.add(length as u64)?;
                }
                at += length as u64;
                left -= length as u64;
            }
        }
    }

    /// Reads the new volume back. Returns false when the user chose to skip.
    pub fn verify(&mut self, meter: &mut Meter) -> Result<bool, Error> {
        // Without this, Windows would answer from memory and not from the drive.
        if let Some(device) = self.to.to_str() {
            if let Ok(volume) = open(device, Access::Write, 0) {
                let _ = volume.sync_all();
                let _ = ioctl(&volume, FSCTL_LOCK_VOLUME, &[], &mut []);
                let _ = ioctl(&volume, FSCTL_DISMOUNT_VOLUME, &[], &mut []);
            }
        }
        let mut seen = HashSet::new();
        let mut matched = 0;
        let mut folders = vec![(self.to.clone(), true)];
        while let Some((folder, first_level)) = folders.pop() {
            for entry in entries(&folder, first_level).map_err(flash_core::Error::ReadDrive)? {
                if meter.skipping() {
                    return Ok(false);
                }
                let path = join(&folder, &entry.name);
                if entry.is_folder() {
                    if !entry.is_link() {
                        folders.push((path, false));
                    }
                    continue;
                }
                // Windows may already have added a file of its own.
                let Some(&expected) = self.sums.get(&self.key(&path)) else {
                    continue;
                };
                matched += 1;
                let file = look(&path, GENERIC_READ.0, entry.is_link())
                    .map_err(flash_core::Error::ReadDrive)?;
                let found = information(&file).map_err(flash_core::Error::ReadDrive)?;
                if found.nNumberOfLinks > 1 && !seen.insert(identity(&found)) {
                    continue;
                }
                let sum = self
                    .content(&file, None, meter)
                    .map_err(|trouble| match trouble {
                        Trouble::Read(error) | Trouble::Write(error) => {
                            flash_core::Error::ReadDrive(error)
                        }
                        Trouble::Stop(error) => error,
                    })?;
                if sum != expected {
                    return Err(flash_core::Error::VerifyFailed.into());
                }
            }
        }
        if matched == self.sums.len() {
            Ok(true)
        } else {
            Err(flash_core::Error::VerifyFailed.into())
        }
    }
}

fn reading() -> u32 {
    GENERIC_READ.0 | ACCESS_SYSTEM_SECURITY
}

fn writing() -> u32 {
    let own = WRITE_DAC.0 | WRITE_OWNER.0 | DELETE.0 | ACCESS_SYSTEM_SECURITY;
    GENERIC_READ.0 | GENERIC_WRITE.0 | own
}

/// Adds up the pages of a stream. Empty pages count as nothing, because a file with holes
/// may have them in one copy and not in the other.
fn sum_of(data: &[u8], at: u64, owner: u64) -> u64 {
    let mut sum = 0u64;
    let mut place = at;
    for page in data.chunks(PAGE) {
        if page.iter().any(|&byte| byte != 0) {
            sum = sum.wrapping_add(xxh3_64_with_seed(page, place ^ owner));
        }
        place += page.len() as u64;
    }
    sum
}

/// Windows writes attributes that start with this itself, and lets no program do it.
fn without_system_attributes(data: &[u8]) -> Vec<u8> {
    let mut kept: Vec<u8> = Vec::new();
    let mut last = None;
    let mut at = 0;
    while let Some(head) = data.get(at..at + 8) {
        let next = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let end = if next == 0 {
            data.len()
        } else {
            (at + next).min(data.len())
        };
        let name = data
            .get(at + 8..at + 8 + head[5] as usize)
            .unwrap_or_default();
        if !name.to_ascii_uppercase().starts_with(b"$KERNEL.") {
            last = Some(kept.len());
            kept.extend_from_slice(&data[at..end]);
        }
        if next == 0 {
            break;
        }
        at += next;
    }
    if let Some(last) = last {
        kept[last..last + 4].fill(0);
    }
    kept
}

windows::core::link!("ntdll.dll" "system" fn NtSetInformationFile(
    file: HANDLE, status: *mut [usize; 2], data: *const c_void, length: u32, class: i32,
) -> NTSTATUS);

/// Gives a file a second name. The usual function for this, CreateHardLinkW, does not use
/// the rights of an administrator and fails on Windows' own files.
fn link(new: &OsStr, first: &OsStr) -> io::Result<()> {
    const FILE_LINK_INFORMATION: i32 = 11;
    let file = look(first, FILE_WRITE_ATTRIBUTES.0 | SYNCHRONIZE.0, true)?;
    // Inside Windows, \\?\ is called \??\.
    let mut name: Vec<u16> = new.encode_wide().collect();
    name[1] = u16::from(b'?');
    // Whether to replace a file, a folder to start from, the length of the name, the name.
    let mut data = vec![0u8; 20 + name.len() * 2 + 8];
    data[16..20].copy_from_slice(&(name.len() as u32 * 2).to_le_bytes());
    for (place, letter) in data[20..].chunks_exact_mut(2).zip(&name) {
        place.copy_from_slice(&letter.to_le_bytes());
    }
    let mut buffer = AlignedBuf::new(data.len());
    buffer.copy_from_slice(&data);
    let mut status = [0; 2];
    // SAFETY: the file is open, and the buffer holds the structure for this class.
    unsafe {
        let length = buffer.len() as u32;
        NtSetInformationFile(
            handle(&file),
            &mut status,
            buffer.as_ptr().cast(),
            length,
            FILE_LINK_INFORMATION,
        )
    }
    .ok()?;
    Ok(())
}

/// Copies the times and the attributes.
fn set_times(from: &File, to: &File) -> io::Result<()> {
    let mut basic = FILE_BASIC_INFO::default();
    let size = size_of::<FILE_BASIC_INFO>() as u32;
    // SAFETY: both files are open and the structure has the size that is given.
    unsafe {
        GetFileInformationByHandleEx(handle(from), FileBasicInfo, (&raw mut basic).cast(), size)?;
        basic.FileAttributes &= SETTABLE;
        if basic.FileAttributes == 0 {
            basic.FileAttributes = FILE_ATTRIBUTE_NORMAL.0;
        }
        SetFileInformationByHandle(handle(to), FileBasicInfo, (&raw const basic).cast(), size)?;
    }
    Ok(())
}

/// Linux folders can hold "a" and "A" next to each other.
fn keep_letter_case(from: &File, to: &File) {
    let mut case = FILE_CASE_SENSITIVE_INFO::default();
    let size = size_of::<FILE_CASE_SENSITIVE_INFO>() as u32;
    // SAFETY: both folders are open and the structure has the size that is given.
    unsafe {
        let class = FileCaseSensitiveInfo;
        let asked = GetFileInformationByHandleEx(handle(from), class, (&raw mut case).cast(), size);
        if asked.is_ok() && case.Flags != 0 {
            let _ = SetFileInformationByHandle(handle(to), class, (&raw const case).cast(), size);
        }
    }
}

struct Reader<'a> {
    file: &'a File,
    state: *mut c_void,
    /// Also the owner and the permissions.
    whole: bool,
}

impl Reader<'_> {
    /// Fills the buffer. False if the file had already ended.
    fn fill(&mut self, buffer: &mut [u8]) -> Result<bool, Trouble> {
        let mut done = 0;
        while done < buffer.len() {
            let mut read = 0;
            let rest = &mut buffer[done..];
            // SAFETY: the file is open, and the state is only used by these calls.
            unsafe {
                BackupRead(
                    handle(self.file),
                    rest,
                    &mut read,
                    false,
                    self.whole,
                    &mut self.state,
                )
            }
            .map_err(|error| Trouble::Read(error.into()))?;
            if read == 0 {
                return if done == 0 {
                    Ok(false)
                } else {
                    Err(Trouble::Read(io::ErrorKind::UnexpectedEof.into()))
                };
            }
            done += read as usize;
        }
        Ok(true)
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        // SAFETY: frees the state, which is not used again.
        let _ = unsafe {
            BackupRead(
                handle(self.file),
                &mut [],
                &mut 0,
                true,
                self.whole,
                &mut self.state,
            )
        };
    }
}

struct Writer<'a> {
    file: &'a File,
    state: *mut c_void,
}

impl Writer<'_> {
    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut done = 0;
        while done < bytes.len() {
            let mut written = 0;
            // SAFETY: the file is open, and the state is only used by these calls.
            unsafe {
                BackupWrite(
                    handle(self.file),
                    &bytes[done..],
                    &mut written,
                    false,
                    true,
                    &mut self.state,
                )
            }?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            done += written as usize;
        }
        Ok(())
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        // SAFETY: frees the state, which is not used again.
        let _ = unsafe { BackupWrite(handle(self.file), &[], &mut 0, true, true, &mut self.state) };
    }
}
