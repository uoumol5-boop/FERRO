//! Finds backups and places to save them, and gives new ones a name.

use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cloner::{BACKUP, Info};
use drives::volume::{self, Room};

/// Where a new backup goes when Ferro chooses the place.
const FOLDER: &str = "Ferro backups";
/// Folders inside folders that are looked into.
const DEPTH: u32 = 3;
const PATIENCE: Duration = Duration::from_secs(30);
/// A link to another place, or a file that belongs to Windows.
const SKIPPED: u32 = 0x400 | 0x4;

/// A volume that can hold a backup.
#[derive(Clone)]
pub struct Place {
    /// Such as `D:\`.
    pub root: String,
    pub disks: Vec<u32>,
    pub room: Room,
}

/// A file that a backup goes to.
#[derive(Clone)]
pub struct Target {
    pub path: PathBuf,
    /// Empty for a place in the network.
    pub disks: Vec<u32>,
    pub room: Option<Room>,
}

/// A finished backup.
#[derive(Clone)]
pub struct Found {
    pub path: PathBuf,
    pub info: Info,
    pub disks: Vec<u32>,
}

impl Target {
    pub fn new(path: PathBuf) -> Self {
        let path = reachable(path);
        Self {
            disks: drives::disks_of_path(&path),
            room: drives::room_of_path(&path),
            path,
        }
    }
}

impl Found {
    pub fn open(path: &Path) -> Result<Self, cloner::Error> {
        Ok(Self {
            info: cloner::read_backup(path)?,
            disks: drives::disks_of_path(path),
            path: reachable(path.to_owned()),
        })
    }
}

/// The helper has administrator rights, and with those Windows does not know the letters of
/// network drives. Their full name works for both.
pub fn reachable(path: PathBuf) -> PathBuf {
    if !drives::disks_of_path(&path).is_empty() {
        return path;
    }
    let folder = path.parent().map(fs::canonicalize);
    match (folder, path.file_name()) {
        (Some(Ok(folder)), Some(name)) => folder.join(name),
        _ => path,
    }
}

pub fn places() -> Vec<Place> {
    let volumes = volume::list().into_iter().filter(|v| !v.places.is_empty());
    volumes
        .filter_map(|v| {
            let room = volume::room(&v.device).ok()?;
            let letter = v.mounts.iter().find(|mount| mount.len() == 3);
            Some(Place {
                root: letter.cloned().unwrap_or(format!(r"{}\", v.device)),
                disks: v.places.iter().map(|place| place.disk).collect(),
                room,
            })
        })
        .collect()
}

/// Looks through all drives, the newest backup first.
pub fn find() -> Vec<Found> {
    let start = Instant::now();
    let mut found = Vec::new();
    for place in places() {
        look(Path::new(&place.root), DEPTH, start, &mut found);
    }
    found.sort_by_key(|backup| std::cmp::Reverse(backup.info.made));
    found
}

fn look(folder: &Path, depth: u32, start: Instant, found: &mut Vec<Found>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if start.elapsed() > PATIENCE {
            return;
        }
        let Ok(about) = entry.metadata() else {
            continue;
        };
        if about.file_attributes() & SKIPPED != 0 {
            continue;
        }
        let path = entry.path();
        if about.is_dir() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if depth > 0 && name != "windows" && !name.starts_with("program") {
                look(&path, depth - 1, start, found);
            }
        } else if is_backup(&path) {
            found.extend(Found::open(&path));
        }
    }
}

pub fn is_backup(path: &Path) -> bool {
    path.extension()
        .is_some_and(|end| end.eq_ignore_ascii_case(BACKUP))
}

/// Such as `Samsung SSD 870 2027-01-31.ferro`.
pub fn name_for(drive: &str) -> String {
    let drive: String = drive
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_().".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{} {}.{BACKUP}", drive.trim(), day(&cloner::now()))
}

pub fn day(time: &[u16; 5]) -> String {
    format!("{}-{:02}-{:02}", time[0], time[1], time[2])
}

/// A new file in this place.
pub fn path_in(place: &Place, drive: &str) -> PathBuf {
    free(&Path::new(&place.root).join(FOLDER).join(name_for(drive)))
}

/// The person has agreed to replace a file with exactly the name they see. When the end
/// had to be added, the name is another one, so an older backup must not be lost.
pub fn with_end(path: PathBuf) -> PathBuf {
    if path.extension().is_some_and(|end| end == BACKUP) {
        return path;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".");
    name.push(BACKUP);
    free(&path.with_file_name(name))
}

/// The same name, with a number if there is already such a file.
pub fn free(path: &Path) -> PathBuf {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|number| match number {
            1 => path.to_owned(),
            _ => path.with_file_name(format!("{name} {number}.{BACKUP}")),
        })
        .find(|path| !path.exists())
        .unwrap_or_else(|| path.to_owned())
}
