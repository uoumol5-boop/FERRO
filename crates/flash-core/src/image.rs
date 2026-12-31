use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Result};

const EXTENSIONS: [&str; 10] = [
    "bin",
    "dsk",
    "hddimg",
    "img",
    "iso",
    "raw",
    "rpi-sdimg",
    "sdcard",
    "usb",
    "wic",
];
const PEEK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Zip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSize {
    Exact(u64),
    /// The unpacked size is unknown, but it should not be below this.
    AtLeast(u64),
}

impl ImageSize {
    pub fn minimum(self) -> u64 {
        match self {
            Self::Exact(n) | Self::AtLeast(n) => n,
        }
    }
    pub fn exact(self) -> Option<u64> {
        match self {
            Self::Exact(n) => Some(n),
            Self::AtLeast(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ZipEntry {
    offset: u64,
    packed: u64,
    crc: u32,
    deflated: bool,
}

/// An image file that was opened once and looks usable.
#[derive(Clone, Debug)]
pub struct Image {
    pub path: PathBuf,
    pub file_size: u64,
    pub format: Format,
    pub size: ImageSize,
    /// False when there is no boot sector, so the drive will probably not start a PC.
    pub bootable: bool,
    /// Windows installers need a different kind of tool.
    pub windows: bool,
    zip: Option<ZipEntry>,
}

impl Image {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).map_err(Error::ReadImage)?;
        let file_size = file.metadata().map_err(Error::ReadImage)?.len();
        if file_size == 0 {
            return Err(Error::Empty);
        }
        let mut head = Vec::new();
        file.by_ref()
            .take(16)
            .read_to_end(&mut head)
            .map_err(Error::ReadImage)?;

        let format = detect(&head)?;
        let mut zip = None;
        let size = match format {
            Format::Raw => {
                reject_disk_containers(&mut file, file_size)?;
                ImageSize::Exact(file_size)
            }
            Format::Zip => {
                let (entry, size) = find_zip_entry(&file)?;
                zip = Some(entry);
                ImageSize::Exact(size)
            }
            Format::Xz => match xz_size(&mut file, file_size) {
                Some(size) => ImageSize::Exact(size),
                None => ImageSize::AtLeast(file_size),
            },
            Format::Gzip | Format::Bzip2 | Format::Zstd => ImageSize::AtLeast(file_size),
        };

        let mut image = Self {
            path: path.to_owned(),
            file_size,
            format,
            size,
            bootable: false,
            windows: false,
            zip,
        };
        image.inspect()?;
        Ok(image)
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    /// Bytes of the file on disk that hold the image.
    pub(crate) fn packed_size(&self) -> u64 {
        self.zip.map_or(self.file_size, |z| z.packed)
    }

    /// Opens the unpacked data. `position` counts the packed bytes used so far.
    pub(crate) fn reader(&self, position: Arc<AtomicU64>) -> io::Result<Box<dyn Read + Send>> {
        let mut file = File::open(&self.path)?;
        if let Some(entry) = self.zip {
            file.seek(SeekFrom::Start(entry.offset))?;
            let packed = BufReader::with_capacity(
                1 << 20,
                Counting {
                    inner: file,
                    position,
                }
                .take(entry.packed),
            );
            let data: Box<dyn Read + Send> = if entry.deflated {
                Box::new(flate2::bufread::DeflateDecoder::new(packed))
            } else {
                Box::new(packed)
            };
            return Ok(Box::new(CrcCheck {
                inner: data,
                hasher: crc32fast::Hasher::new(),
                expected: entry.crc,
            }));
        }
        let counted = Counting {
            inner: file,
            position,
        };
        let packed = BufReader::with_capacity(1 << 20, counted);
        Ok(match self.format {
            Format::Raw | Format::Zip => Box::new(packed),
            Format::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(packed)),
            Format::Bzip2 => Box::new(bzip2::bufread::MultiBzDecoder::new(packed)),
            Format::Xz => Box::new(liblzma::bufread::XzDecoder::new_multi_decoder(packed)),
            Format::Zstd => Box::new(zstd::stream::read::Decoder::with_buffer(packed)?),
        })
    }

    fn inspect(&mut self) -> Result<()> {
        let mut head = Vec::new();
        self.reader(Arc::default())
            .and_then(|r| r.take(PEEK as u64).read_to_end(&mut head))
            .map_err(|e| self.read_error(e))?;
        if head.is_empty() {
            return Err(Error::Empty);
        }
        let at = |start: usize, magic: &[u8]| head.get(start..start + magic.len()) == Some(magic);
        if at(257, b"ustar") {
            return Err(Error::Unsupported("tar"));
        }
        self.bootable = at(510, &[0x55, 0xAA]);
        let label = if at(0x8001, b"CD001") {
            String::from_utf8_lossy(&head[0x8028..0x8048]).to_uppercase()
        } else {
            String::new()
        };
        let name = self.name().to_lowercase();
        self.windows = ["CCCOMA", "CCSA_", "CPBA_", "CENA_", "WIN10", "WIN11"]
            .iter()
            .any(|l| label.contains(l))
            || ["windows", "win7", "win8", "win10", "win11", "winxp"]
                .iter()
                .any(|n| name.contains(n));
        Ok(())
    }

    /// Unpackers report damaged data as ordinary read errors, so tell them apart here.
    pub(crate) fn read_error(&self, error: io::Error) -> Error {
        use io::ErrorKind::{InvalidData, InvalidInput, UnexpectedEof};
        if self.format != Format::Raw
            && (matches!(error.kind(), InvalidData | InvalidInput | UnexpectedEof)
                || error.raw_os_error().is_none())
        {
            Error::Corrupt(error.to_string())
        } else {
            Error::ReadImage(error)
        }
    }
}

fn detect(head: &[u8]) -> Result<Format> {
    Ok(match head {
        [0x1F, 0x8B, ..] => Format::Gzip,
        [b'B', b'Z', b'h', b'1'..=b'9', ..] => Format::Bzip2,
        [0xFD, b'7', b'z', b'X', b'Z', 0, ..] => Format::Xz,
        [0x28, 0xB5, 0x2F, 0xFD, ..] => Format::Zstd,
        [b'P', b'K', 3, 4, ..] => Format::Zip,
        [b'P', b'K', 5, 6, ..] => return Err(Error::ZipEmpty),
        [b'7', b'z', 0xBC, 0xAF, ..] => return Err(Error::Unsupported("7z")),
        [b'R', b'a', b'r', b'!', ..] => return Err(Error::Unsupported("rar")),
        [b'v', b'h', b'd', b'x', ..] => return Err(Error::Unsupported("VHDX")),
        [b'Q', b'F', b'I', 0xFB, ..] => return Err(Error::Unsupported("QCOW2")),
        [b'K', b'D', b'M', b'V', ..] => return Err(Error::Unsupported("VMDK")),
        _ => Format::Raw,
    })
}

fn reject_disk_containers(file: &mut File, size: u64) -> Result<()> {
    if size < 512 {
        return Ok(());
    }
    let mut tail = [0; 8];
    file.seek(SeekFrom::Start(size - 512))
        .and_then(|_| file.read_exact(&mut tail))
        .map_err(Error::ReadImage)?;
    if &tail == b"conectix" {
        return Err(Error::Unsupported("VHD"));
    }
    if tail.starts_with(b"koly") {
        return Err(Error::Unsupported("DMG"));
    }
    Ok(())
}

fn find_zip_entry(file: &File) -> Result<(ZipEntry, u64)> {
    let bad = |e: zip::result::ZipError| Error::Corrupt(e.to_string());
    let file = file.try_clone().map_err(Error::ReadImage)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file)).map_err(bad)?;
    let mut found = None;
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).map_err(bad)?;
        let name = entry.name().map_err(bad)?.to_lowercase();
        let is_image = name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext));
        if entry.is_dir() || !is_image || name.starts_with("__macosx/") {
            continue;
        }
        if found.is_some() {
            return Err(Error::ZipSeveral);
        }
        if entry.encrypted() {
            return Err(Error::Unsupported("Password-protected zip"));
        }
        let deflated = match entry.compression() {
            zip::CompressionMethod::Stored => false,
            zip::CompressionMethod::Deflated => true,
            _ => return Err(Error::Unsupported("Zip files with this compression")),
        };
        let offset = entry
            .data_start()
            .ok_or_else(|| Error::Corrupt("the zip has no data".into()))?;
        found = Some((
            ZipEntry {
                offset,
                packed: entry.compressed_size(),
                crc: entry.crc32(),
                deflated,
            },
            entry.size(),
        ));
    }
    found.ok_or(Error::ZipEmpty)
}

/// Reads the unpacked size from the index of a single-stream xz file.
fn xz_size(file: &mut File, file_size: u64) -> Option<u64> {
    let mut footer = [0; 12];
    file.seek(SeekFrom::Start(file_size.checked_sub(12)?))
        .ok()?;
    file.read_exact(&mut footer).ok()?;
    if &footer[10..] != b"YZ" {
        return None;
    }
    let index_size = (u64::from(u32::from_le_bytes(footer[4..8].try_into().ok()?)) + 1) * 4;
    if index_size > 64 << 20 {
        return None;
    }
    let index_start = file_size.checked_sub(12 + index_size)?;
    file.seek(SeekFrom::Start(index_start)).ok()?;
    let mut index = vec![0; index_size as usize];
    file.read_exact(&mut index).ok()?;

    let mut rest = index.strip_prefix(&[0])?;
    let mut next = || {
        let mut value = 0u64;
        for shift in 0..9 {
            let (&byte, tail) = rest.split_first()?;
            rest = tail;
            value |= u64::from(byte & 0x7F) << (shift * 7);
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    };
    let (mut packed, mut unpacked) = (0u64, 0u64);
    for _ in 0..next()? {
        packed = packed.checked_add(next()?.checked_next_multiple_of(4)?)?;
        unpacked = unpacked.checked_add(next()?)?;
    }
    // More than one stream: this index only covers the last one.
    (packed.checked_add(12)? == index_start).then_some(unpacked)
}

struct Counting<R> {
    inner: R,
    position: Arc<AtomicU64>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.position.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

struct CrcCheck<R> {
    inner: R,
    hasher: crc32fast::Hasher,
    expected: u32,
}

impl<R: Read> Read for CrcCheck<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        if n == 0 && !buf.is_empty() && self.hasher.clone().finalize() != self.expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the zip checksum does not match",
            ));
        }
        Ok(n)
    }
}
