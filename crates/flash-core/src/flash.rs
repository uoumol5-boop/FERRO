use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use xxhash_rust::xxh3::Xxh3;

use crate::{AlignedBuf, Error, Image, ImageSize, Result};

const CHUNK: usize = 4 * 1024 * 1024;
const BUFFERS: usize = 6;

/// Something an image can be written to. Offsets and lengths are always whole sectors.
pub trait Target {
    fn size(&self) -> u64;
    fn sector_size(&self) -> usize;
    fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()>;
    fn read_at(&mut self, offset: u64, data: &mut [u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Preparing,
    Writing,
    Verifying,
    Finishing,
    /// Only while a Ferro USB is made.
    Unpacking,
    AddingDrivers,
    Packing,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub phase: Phase,
    pub bytes: u64,
    /// 0.0 to 1.0 within the current phase.
    pub fraction: f32,
}

/// Shared between the thread that flashes and the one that shows progress.
#[derive(Default)]
pub struct Control {
    cancel: AtomicBool,
    skip_verify: AtomicBool,
    progress: Mutex<Progress>,
    notes: Mutex<Vec<String>>,
}

impl Control {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn skip_verify(&self) {
        self.skip_verify.store(true, Ordering::Relaxed);
    }
    pub fn progress(&self) -> Progress {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Something for the log. It is not shown while the job runs.
    pub fn note(&self, text: impl Into<String>) {
        self.notes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text.into());
    }
    /// The notes since the last time.
    pub fn take_notes(&self) -> Vec<String> {
        std::mem::take(&mut self.notes.lock().unwrap_or_else(PoisonError::into_inner))
    }
    pub fn set_phase(&self, phase: Phase) {
        self.report(phase, 0, 0.0);
    }
    pub fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
    pub fn skipping(&self) -> bool {
        self.skip_verify.load(Ordering::Relaxed)
    }
    pub fn report(&self, phase: Phase, bytes: u64, fraction: f32) {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = Progress {
            phase,
            bytes,
            fraction: fraction.clamp(0.0, 1.0),
        };
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Summary {
    pub bytes: u64,
    pub verified: bool,
}

struct Chunk {
    buf: AlignedBuf,
    len: usize,
}

/// Writes the image and reads it back.
///
/// The first chunk holds the partition table. It is written last, because Windows
/// mounts the new partitions as soon as it sees them and then blocks other writes.
pub fn flash(image: &Image, target: &mut dyn Target, control: &Control) -> Result<Summary> {
    if image.size.minimum() > target.size() && matches!(image.size, ImageSize::Exact(_)) {
        return Err(Error::TooBig);
    }
    let sector = target.sector_size();
    if !sector.is_power_of_two() || sector > 4096 {
        return Err(Error::WriteDrive(io::Error::other("unusual sector size")));
    }
    control.check()?;
    control.report(Phase::Writing, 0, 0.0);

    let (mut first, bytes, hash) = write_rest(image, target, control)?;
    target.flush().map_err(Error::WriteDrive)?;

    let mut verified = false;
    if !control.skipping() {
        verified = verify_rest(target, &first, bytes, hash, control)?;
    }

    control.report(Phase::Finishing, bytes, 1.0);
    let padded = pad(&mut first, sector);
    target
        .write_at(0, &first.buf[..padded])
        .and_then(|()| target.flush())
        .map_err(Error::WriteDrive)?;
    if verified {
        let mut check = AlignedBuf::new(CHUNK);
        target
            .read_at(0, &mut check[..padded])
            .map_err(Error::ReadDrive)?;
        if check[..first.len] != first.buf[..first.len] {
            return Err(Error::VerifyFailed);
        }
    }
    Ok(Summary { bytes, verified })
}

/// Writes everything after the first chunk, which it returns unwritten.
fn write_rest(
    image: &Image,
    target: &mut dyn Target,
    control: &Control,
) -> Result<(Chunk, u64, u128)> {
    let position = Arc::new(AtomicU64::new(0));
    let reader = image
        .reader(position.clone())
        .map_err(|e| image.read_error(e))?;
    let packed_size = image.packed_size().max(1);
    let sector = target.sector_size();

    thread::scope(|scope| {
        let (full_tx, full_rx) = sync_channel::<Chunk>(BUFFERS);
        let (empty_tx, empty_rx) = sync_channel::<AlignedBuf>(BUFFERS);
        for _ in 0..BUFFERS {
            let _ = empty_tx.send(AlignedBuf::new(CHUNK));
        }
        let source = scope.spawn(move || read_image(reader, full_tx, empty_rx));

        // Moved into a closure so the channels close, and the reader stops, on any exit.
        let written = (move || {
            let mut first = None;
            let mut offset = 0u64;
            for mut chunk in full_rx {
                control.check()?;
                if offset + chunk.len as u64 > target.size() {
                    return Err(Error::TooBig);
                }
                let len = chunk.len as u64;
                if first.is_none() {
                    first = Some(chunk);
                } else {
                    let padded = pad(&mut chunk, sector);
                    target
                        .write_at(offset, &chunk.buf[..padded])
                        .map_err(Error::WriteDrive)?;
                    let _ = empty_tx.try_send(chunk.buf);
                }
                offset += len;
                let fraction = match image.size {
                    ImageSize::Exact(size) => offset as f64 / size as f64,
                    ImageSize::AtLeast(_) => {
                        position.load(Ordering::Relaxed) as f64 / packed_size as f64
                    }
                };
                control.report(Phase::Writing, offset, fraction as f32);
            }
            Ok((first, offset))
        })();

        let read = source
            .join()
            .map_err(|_| Error::Corrupt("the image could not be unpacked".into()))?;
        let (first, bytes) = written?;
        let hash = read.map_err(|e| image.read_error(e))?;
        if image.size.exact().is_some_and(|size| size != bytes) {
            return Err(Error::Corrupt("the image ended too early".into()));
        }
        Ok((first.ok_or(Error::Empty)?, bytes, hash))
    })
}

fn read_image(
    mut reader: Box<dyn Read + Send>,
    full: SyncSender<Chunk>,
    empty: Receiver<AlignedBuf>,
) -> io::Result<u128> {
    let mut hasher = Xxh3::new();
    while let Ok(mut buf) = empty.recv() {
        let mut len = 0;
        while len < buf.len() {
            match reader.read(&mut buf[len..]) {
                Ok(0) => break,
                Ok(n) => len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if len == 0 {
            break;
        }
        hasher.update(&buf[..len]);
        let last = len < buf.len();
        if full.send(Chunk { buf, len }).is_err() || last {
            break;
        }
    }
    Ok(hasher.digest128())
}

/// Returns false when the user chose to skip.
fn verify_rest(
    target: &mut dyn Target,
    first: &Chunk,
    bytes: u64,
    expected: u128,
    control: &Control,
) -> Result<bool> {
    let sector = target.sector_size();
    let mut hasher = Xxh3::new();
    hasher.update(&first.buf[..first.len]);
    let mut buf = AlignedBuf::new(CHUNK);
    let mut offset = first.len as u64;
    while offset < bytes {
        control.check()?;
        if control.skipping() {
            return Ok(false);
        }
        control.report(
            Phase::Verifying,
            offset,
            (offset as f64 / bytes as f64) as f32,
        );
        let len = (bytes - offset).min(CHUNK as u64) as usize;
        target
            .read_at(offset, &mut buf[..len.next_multiple_of(sector)])
            .map_err(Error::ReadDrive)?;
        hasher.update(&buf[..len]);
        offset += len as u64;
    }
    if hasher.digest128() == expected {
        Ok(true)
    } else {
        Err(Error::VerifyFailed)
    }
}

/// Fills the end of the last sector with zeros and returns the length to write.
fn pad(chunk: &mut Chunk, sector: usize) -> usize {
    let padded = chunk.len.next_multiple_of(sector);
    chunk.buf[chunk.len..padded].fill(0);
    padded
}
