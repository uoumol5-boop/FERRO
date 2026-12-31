//! A backup file. It holds the used parts of a drive, packed, and after them a list of
//! where each part belongs, a description of the drive, and a short end that points to
//! both. A file without this end was never finished.

use std::io::{self, Write};

use flash_core::Target;
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use crate::copy::CHUNK;
use crate::{Kind, Layout, Old, Source, Style, Way, plan};

const MARK: [u8; 8] = *b"FERROBAK";
/// Drives without a table came with the second version. All others still get the first one,
/// so an older Ferro can read them too.
const VERSION: u64 = 2;
const ENTRY: usize = 32;
const END: usize = 64;
/// A damaged file must not be able to ask for endless memory.
const LARGEST_INFO: u64 = 1024 * 1024;
/// Packs about a third away and is still faster than most drives.
const LEVEL: i32 = 1;
/// Windows' number for a bad spot on a drive. The copy then goes around it.
const DAMAGE: i32 = 23;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("This is not a Ferro backup, or it was never finished")]
    NotABackup,
    #[error("This backup was made by a newer Ferro")]
    Newer,
    #[error("This backup is damaged")]
    Damaged,
    #[error("Could not read the backup: {0}")]
    Read(#[from] io::Error),
}

/// What is known about the drive in a backup.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    pub size: u64,
    pub sector: u32,
    /// Year, month, day, hour and minute.
    pub made: [u16; 5],
    /// Bytes that were copied.
    pub used: u64,
    /// The partition with Windows on it.
    pub windows: Option<usize>,
    /// For every partition, whether Windows can make it bigger.
    pub ntfs: Vec<bool>,
    /// Its Windows starts the old way and could also start the new one. Older backups do not
    /// say it.
    #[serde(default)]
    pub convertible: bool,
    /// The first sector, with the program an old PC starts.
    pub first: Vec<u8>,
    pub layout: Layout,
}

impl Info {
    /// The smallest drive it can be restored to.
    pub fn least(&self) -> u64 {
        let old: Vec<Old> = self
            .layout
            .partitions
            .iter()
            .map(|partition| Old {
                partition,
                least: None,
                way: Way::Any,
            })
            .collect();
        let sector = u64::from(self.sector);
        plan(&old, None, None, self.layout.style, 0, sector)
            .err()
            .unwrap_or(0)
    }

    /// The file comes from outside, so nothing in it is taken for granted.
    pub fn makes_sense(&self) -> bool {
        let sector = u64::from(self.sector);
        let partitions = &self.layout.partitions;
        if !matches!(self.sector, 512 | 4096)
            || self.first.len() != self.sector as usize
            || self.ntfs.len() != partitions.len()
            || partitions.is_empty()
            || partitions.len() > 128
            || self.windows.is_some_and(|index| index >= partitions.len())
        {
            return false;
        }
        let bare = self.layout.style == Style::Bare;
        if bare && partitions.len() > 1 {
            return false;
        }
        let mut last = if bare { 0 } else { sector };
        partitions.iter().all(|p| {
            let fits = p.size > 0
                && p.start % sector == 0
                && p.size % sector == 0
                && p.start
                    .checked_add(p.size)
                    .is_some_and(|end| end <= self.size)
                && matches!(
                    (self.layout.style, p.kind),
                    (Style::Gpt, Kind::Gpt(_)) | (Style::Mbr | Style::Bare, Kind::Mbr(_))
                );
            let apart = p.logical || p.start >= last;
            if fits && !p.logical {
                last = p.end();
            }
            fits && apart
        })
    }
}

/// A packed part of the drive.
struct Part {
    /// Its place on the drive.
    at: u64,
    len: u32,
    /// Its length in the file. Zero if it holds only zeros, and `len` if packing did not help.
    packed: u32,
    /// Its place in the file.
    place: u64,
    sum: u64,
}

/// Writes a backup. The copy sees it as a drive.
pub struct Packer<'a, W: Write> {
    file: &'a mut W,
    size: u64,
    sector: usize,
    place: u64,
    parts: Vec<Part>,
    packer: zstd::bulk::Compressor<'static>,
    packed: Vec<u8>,
}

impl<'a, W: Write> Packer<'a, W> {
    pub fn new(file: &'a mut W, size: u64, sector: usize) -> io::Result<Self> {
        file.write_all(&MARK)?;
        Ok(Self {
            file,
            size,
            sector,
            place: MARK.len() as u64,
            parts: Vec::new(),
            packer: zstd::bulk::Compressor::new(LEVEL)?,
            packed: Vec::with_capacity(zstd::zstd_safe::compress_bound(CHUNK)),
        })
    }

    /// Writes the list, the description and the end. Returns the length of the file.
    pub fn finish(self, info: &Info) -> io::Result<u64> {
        let mut list = Vec::with_capacity(self.parts.len() * ENTRY);
        for part in &self.parts {
            list.extend_from_slice(&part.at.to_le_bytes());
            list.extend_from_slice(&part.len.to_le_bytes());
            list.extend_from_slice(&part.packed.to_le_bytes());
            list.extend_from_slice(&part.place.to_le_bytes());
            list.extend_from_slice(&part.sum.to_le_bytes());
        }
        let text = serde_json::to_vec(info)?;
        let text_place = self.place + list.len() as u64;
        let numbers = [
            self.place,
            self.parts.len() as u64,
            xxh3_64(&list),
            text_place,
            text.len() as u64,
            xxh3_64(&text),
            if info.layout.style == Style::Bare {
                VERSION
            } else {
                1
            },
        ];
        let mut end: Vec<u8> = numbers.iter().flat_map(|n| n.to_le_bytes()).collect();
        end.extend_from_slice(&MARK);
        for bytes in [&list, &text, &end] {
            self.file.write_all(bytes)?;
        }
        Ok(text_place + (text.len() + END) as u64)
    }
}

impl<W: Write> Target for Packer<'_, W> {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector_size(&self) -> usize {
        self.sector
    }
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        for (index, data) in data.chunks(CHUNK).enumerate() {
            let mut stored: &[u8] = &[];
            if data.iter().any(|&byte| byte != 0) {
                self.packer.compress_to_buffer(data, &mut self.packed)?;
                stored = if self.packed.len() < data.len() {
                    &self.packed
                } else {
                    data
                };
            }
            self.file.write_all(stored)?;
            self.parts.push(Part {
                at: offset + (index * CHUNK) as u64,
                len: data.len() as u32,
                packed: stored.len() as u32,
                place: self.place,
                sum: xxh3_64(data),
            });
            self.place += stored.len() as u64;
        }
        Ok(())
    }
    fn read_at(&mut self, _: u64, _: &mut [u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct End {
    list: u64,
    count: u64,
    list_sum: u64,
}

/// A finished backup. Reading from it is like reading from the drive it was made of.
pub struct Backup {
    pub info: Info,
    file: Box<dyn Source>,
    /// In the order of their places on the drive.
    parts: Vec<Part>,
    unpacker: zstd::bulk::Decompressor<'static>,
    packed: Vec<u8>,
    /// The part that was read last, and whether it was good.
    open: Option<(usize, bool)>,
    data: Vec<u8>,
}

/// Reads only the description, which is quick.
pub fn describe(file: &mut dyn Source, length: u64) -> Result<Info, BackupError> {
    Ok(read_end(file, length)?.0)
}

fn read_end(file: &mut dyn Source, length: u64) -> Result<(Info, End), BackupError> {
    let Some(place) = length
        .checked_sub(END as u64)
        .filter(|&p| p >= MARK.len() as u64)
    else {
        return Err(BackupError::NotABackup);
    };
    let mut end = [0; END];
    file.read_at(place, &mut end)?;
    if end[56..] != MARK {
        return Err(BackupError::NotABackup);
    }
    let number = |index: usize| {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(&end[index * 8..index * 8 + 8]);
        u64::from_le_bytes(bytes)
    };
    let [list, count, list_sum, text, text_length, text_sum, version] =
        [0, 1, 2, 3, 4, 5, 6].map(number);
    if version > VERSION {
        return Err(BackupError::Newer);
    }
    let in_order = count
        .checked_mul(ENTRY as u64)
        .and_then(|n| n.checked_add(list))
        == Some(text)
        && text.checked_add(text_length) == Some(place);
    if !in_order || text_length > LARGEST_INFO {
        return Err(BackupError::Damaged);
    }
    let mut bytes = vec![0; text_length as usize];
    file.read_at(text, &mut bytes)?;
    if xxh3_64(&bytes) != text_sum {
        return Err(BackupError::Damaged);
    }
    let info: Info = serde_json::from_slice(&bytes).map_err(|_| BackupError::Damaged)?;
    if !info.makes_sense() {
        return Err(BackupError::Damaged);
    }
    Ok((
        info,
        End {
            list,
            count,
            list_sum,
        },
    ))
}

impl Backup {
    pub fn open(mut file: Box<dyn Source>, length: u64) -> Result<Self, BackupError> {
        let (info, end) = read_end(file.as_mut(), length)?;
        let mut list = vec![0; end.count as usize * ENTRY];
        file.read_at(end.list, &mut list)?;
        if xxh3_64(&list) != end.list_sum {
            return Err(BackupError::Damaged);
        }
        let mut parts: Vec<Part> = list
            .chunks_exact(ENTRY)
            .map(|entry| {
                let u64_at = |at: usize| {
                    let mut bytes = [0; 8];
                    bytes.copy_from_slice(&entry[at..at + 8]);
                    u64::from_le_bytes(bytes)
                };
                let both = u64_at(8);
                Part {
                    at: u64_at(0),
                    len: both as u32,
                    packed: (both >> 32) as u32,
                    place: u64_at(16),
                    sum: u64_at(24),
                }
            })
            .collect();
        parts.sort_by_key(|part| part.at);
        let mut last = 0;
        let good = parts.iter().all(|part| {
            let len = u64::from(part.len);
            let good = part.len > 0
                && part.len as usize <= CHUNK
                && part.len % info.sector == 0
                && part.at % u64::from(info.sector) == 0
                && part.at >= last
                && part.at.checked_add(len).is_some_and(|end| end <= info.size)
                && part.packed <= part.len
                && part
                    .place
                    .checked_add(u64::from(part.packed))
                    .is_some_and(|stored| stored <= end.list);
            last = part.at.saturating_add(len);
            good
        });
        if !good {
            return Err(BackupError::Damaged);
        }
        Ok(Self {
            info,
            file,
            parts,
            unpacker: zstd::bulk::Decompressor::new()?,
            packed: Vec::new(),
            open: None,
            data: Vec::with_capacity(CHUNK),
        })
    }

    /// The place on the drive and the length of everything in the backup.
    pub fn places(&self) -> impl Iterator<Item = (u64, u64)> {
        self.parts.iter().map(|part| (part.at, u64::from(part.len)))
    }

    /// Unpacks a part. False if it is damaged.
    fn unpack(&mut self, index: usize) -> io::Result<bool> {
        let part = &self.parts[index];
        let len = part.len as usize;
        self.packed.resize(part.packed as usize, 0);
        self.file.read_at(part.place, &mut self.packed)?;
        self.data.clear();
        if part.packed == 0 {
            self.data.resize(len, 0);
        } else if part.packed == part.len {
            self.data.extend_from_slice(&self.packed);
        } else if self
            .unpacker
            .decompress_to_buffer(&self.packed, &mut self.data)
            .is_err()
        {
            return Ok(false);
        }
        Ok(self.data.len() == len && xxh3_64(&self.data) == part.sum)
    }
}

impl Source for Backup {
    fn read_at(&mut self, mut offset: u64, mut data: &mut [u8]) -> io::Result<()> {
        while !data.is_empty() {
            let index = self.parts.partition_point(|part| part.at <= offset);
            let part = index
                .checked_sub(1)
                .map(|index| (index, &self.parts[index]));
            let Some((index, from)) = part
                .map(|(index, part)| (index, (offset - part.at) as usize))
                .filter(|&(index, from)| from < self.parts[index].len as usize)
            else {
                return Err(io::Error::other("this place is not in the backup"));
            };
            let good = match self.open {
                Some((open, good)) if open == index => good,
                _ => {
                    self.open = None;
                    let good = self.unpack(index)?;
                    self.open = Some((index, good));
                    good
                }
            };
            if !good {
                return Err(io::Error::from_raw_os_error(DAMAGE));
            }
            let length = data.len().min(self.data.len() - from);
            let (now, rest) = data.split_at_mut(length);
            now.copy_from_slice(&self.data[from..from + length]);
            data = rest;
            offset += length as u64;
        }
        Ok(())
    }
}

/// Lets the check after a backup read it like a drive.
impl Target for Backup {
    fn size(&self) -> u64 {
        self.info.size
    }
    fn sector_size(&self) -> usize {
        self.info.sector as usize
    }
    fn write_at(&mut self, _: u64, _: &[u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn read_at(&mut self, offset: u64, data: &mut [u8]) -> io::Result<()> {
        Source::read_at(self, offset, data)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
