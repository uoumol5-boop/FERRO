use std::io;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

use flash_core::{AlignedBuf, Control, Error, Phase, Result, Target};
use xxhash_rust::xxh3::xxh3_64;

pub(crate) const CHUNK: usize = 4 * 1024 * 1024;
const BUFFERS: usize = 6;
/// Around a damaged spot, smaller and smaller pieces are tried.
const STEPS: [usize; 2] = [64 * 1024, 4096];
/// A drive that gives nothing at all for this long is gone, not damaged.
const GONE: u64 = 64 * 1024 * 1024;

/// Something that is copied from. Offsets and lengths are always whole sectors.
pub trait Source: Send {
    fn read_at(&mut self, offset: u64, data: &mut [u8]) -> io::Result<()>;
}

/// A stretch to copy.
#[derive(Clone, Copy, Debug)]
pub struct Piece {
    /// Its place in the list of sources.
    pub source: usize,
    pub from: u64,
    pub to: u64,
    pub len: u64,
}

/// What a part of the new drive must hold.
pub struct Check {
    to: u64,
    len: usize,
    sum: u64,
}

#[derive(Default)]
pub struct Copied {
    /// Bytes that could not be read and are zero on the new drive.
    pub damaged: u64,
    pub checks: Vec<Check>,
}

/// Turns finished bytes into progress. A job counts the same bytes once per phase.
pub struct Meter<'a> {
    pub control: &'a Control,
    phase: Phase,
    done: u64,
    total: u64,
}

impl<'a> Meter<'a> {
    pub fn new(control: &'a Control, phase: Phase, total: u64) -> Self {
        control.report(phase, 0, 0.0);
        Self {
            control,
            phase,
            done: 0,
            total: total.max(1),
        }
    }
    /// Also stops the job when it was cancelled.
    pub fn add(&mut self, bytes: u64) -> Result<()> {
        self.control.check()?;
        self.done += bytes;
        self.control.report(
            self.phase,
            self.done,
            (self.done as f64 / self.total as f64) as f32,
        );
        Ok(())
    }
    pub fn skipping(&self) -> bool {
        self.control.skipping()
    }
}

struct Chunk {
    to: u64,
    len: usize,
    buf: AlignedBuf,
}

/// Copies the pieces in order. Spots that cannot be read are filled with zeros and counted.
pub fn copy(
    sources: &mut [Box<dyn Source>],
    pieces: &[Piece],
    target: &mut dyn Target,
    meter: &mut Meter,
) -> Result<Copied> {
    thread::scope(|scope| {
        let (full_tx, full_rx) = sync_channel::<Chunk>(BUFFERS);
        let (empty_tx, empty_rx) = sync_channel::<AlignedBuf>(BUFFERS);
        for _ in 0..BUFFERS {
            let _ = empty_tx.send(AlignedBuf::new(CHUNK));
        }
        let reader = scope.spawn(move || read(sources, pieces, full_tx, empty_rx));

        // Moved into a closure so the channels close, and the reader stops, on any exit.
        let written = (move || {
            let mut checks = Vec::new();
            for chunk in full_rx {
                let data = &chunk.buf[..chunk.len];
                target.write_at(chunk.to, data).map_err(Error::WriteDrive)?;
                checks.push(Check {
                    to: chunk.to,
                    len: chunk.len,
                    sum: xxh3_64(data),
                });
                meter.add(chunk.len as u64)?;
                let _ = empty_tx.try_send(chunk.buf);
            }
            target.flush().map_err(Error::WriteDrive)?;
            Ok(checks)
        })();

        let read = reader
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the reader stopped")));
        let checks = written?;
        Ok(Copied {
            damaged: read.map_err(Error::ReadOld)?,
            checks,
        })
    })
}

fn read(
    sources: &mut [Box<dyn Source>],
    pieces: &[Piece],
    full: SyncSender<Chunk>,
    empty: Receiver<AlignedBuf>,
) -> io::Result<u64> {
    let mut damaged = 0;
    let mut nothing = 0;
    for piece in pieces {
        let source = sources[piece.source].as_mut();
        let mut done = 0;
        while done < piece.len {
            let Ok(mut buf) = empty.recv() else {
                return Ok(damaged);
            };
            let len = (piece.len - done).min(CHUNK as u64) as usize;
            let lost = read_around(source, piece.from + done, &mut buf[..len], &STEPS)?;
            damaged += lost;
            nothing = if lost == len as u64 {
                nothing + lost
            } else {
                0
            };
            if nothing >= GONE {
                return Err(io::Error::other("it stopped answering"));
            }
            if full
                .send(Chunk {
                    to: piece.to + done,
                    len,
                    buf,
                })
                .is_err()
            {
                return Ok(damaged);
            }
            done += len as u64;
        }
    }
    Ok(damaged)
}

/// Reads as much as possible and returns how many bytes were lost.
fn read_around(
    source: &mut dyn Source,
    offset: u64,
    data: &mut [u8],
    steps: &[usize],
) -> io::Result<u64> {
    match source.read_at(offset, data) {
        Ok(()) => return Ok(0),
        Err(error) if !is_damage(&error) => return Err(error),
        Err(_) => {}
    }
    let Some((&step, finer)) = steps.split_first() else {
        // A weak spot often gives its data at the second try.
        if source.read_at(offset, data).is_ok() {
            return Ok(0);
        }
        data.fill(0);
        return Ok(data.len() as u64);
    };
    let mut lost = 0;
    let mut at = offset;
    for part in data.chunks_mut(step) {
        lost += read_around(source, at, part, finer)?;
        at += part.len() as u64;
    }
    Ok(lost)
}

/// Windows' numbers for a bad spot on a drive, as opposed to a drive that was unplugged.
pub fn is_damage(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(23 | 27 | 30 | 121 | 483 | 1117 | 1127)
    )
}

/// Reads the new drive back. Returns false when the user chose to skip.
pub fn verify(target: &mut dyn Target, checks: &[Check], meter: &mut Meter) -> Result<bool> {
    let mut buf = AlignedBuf::new(CHUNK);
    for check in checks {
        if meter.skipping() {
            return Ok(false);
        }
        let data = &mut buf[..check.len];
        target.read_at(check.to, data).map_err(Error::ReadDrive)?;
        if xxh3_64(data) != check.sum {
            return Err(Error::VerifyFailed);
        }
        meter.add(check.len as u64)?;
    }
    Ok(true)
}
