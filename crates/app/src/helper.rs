//! Does the work on the drives. It runs with administrator rights, does one job and exits.
//! On the Ferro USB everything has these rights, so there it is part of the window.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cloner::{Starts, Summary};
use drives::RawDisk;
use flash_core::{Control, Error, Image, Phase};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;

use crate::elevate::Requests;
use crate::job::{Job, Picked, Reply, Report, Stage, Start, Task};

const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
/// Folders inside folders inside folders need a lot of it.
const STACK: usize = 16 * 1024 * 1024;
const PAUSE: Duration = Duration::from_millis(150);

pub fn run(encoded: &str) -> i32 {
    let Some(job) = Job::decode(encoded) else {
        return 2;
    };
    match talk(job) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn talk(job: Job) -> io::Result<()> {
    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(&job.pipe)?;
    let mut server = 0;
    // SAFETY: the pipe is open for the whole call.
    unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut server) }?;
    if server != job.window_process {
        return Err(io::ErrorKind::PermissionDenied.into());
    }

    let control = Arc::new(Control::default());
    let worker = begin(job.task, control.clone())?;

    let mut replies = BufReader::new(&pipe);
    while !worker.is_finished() {
        match exchange(&pipe, &mut replies, &progress(&control)) {
            Ok(Reply::Continue) => {}
            Ok(Reply::SkipVerify) => control.skip_verify(),
            Ok(Reply::Cancel) => control.cancel(),
            Err(error) => {
                // The window is gone, so stop writing and leave.
                control.cancel();
                let _ = worker.join();
                return Err(error);
            }
        }
        thread::sleep(PAUSE);
    }
    // The last notes for the log.
    exchange(&pipe, &mut replies, &progress(&control))?;
    exchange(&pipe, &mut replies, &end(worker)).map(|_| ())
}

/// Does the same without a second program.
pub fn run_here(
    task: Task,
    requests: &Requests,
    mut on_report: impl FnMut(&Report),
) -> io::Result<Report> {
    let control = Arc::new(Control::default());
    let worker = begin(task, control.clone())?;
    while !worker.is_finished() {
        if requests.cancel.load(Ordering::Relaxed) {
            control.cancel();
        }
        if requests.skip_verify.load(Ordering::Relaxed) {
            control.skip_verify();
        }
        on_report(&progress(&control));
        thread::sleep(PAUSE);
    }
    on_report(&progress(&control));
    Ok(end(worker))
}

fn begin(task: Task, control: Arc<Control>) -> io::Result<JoinHandle<Report>> {
    thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || work(&task, &control))
}

fn end(worker: JoinHandle<Report>) -> Report {
    worker.join().unwrap_or_else(|_| Report::Failed {
        message: "The helper stopped unexpectedly".into(),
        cancelled: false,
        erased: true,
    })
}

fn progress(control: &Control) -> Report {
    let progress = control.progress();
    Report::Progress {
        stage: match progress.phase {
            Phase::Preparing => Stage::Preparing,
            Phase::Writing => Stage::Writing,
            Phase::Verifying => Stage::Verifying,
            Phase::Finishing => Stage::Finishing,
            Phase::Unpacking => Stage::Unpacking,
            Phase::AddingDrivers => Stage::AddingDrivers,
            Phase::Packing => Stage::Packing,
        },
        bytes: progress.bytes,
        fraction: progress.fraction,
        notes: control.take_notes(),
    }
}

fn exchange(mut pipe: &File, replies: &mut impl BufRead, report: &Report) -> io::Result<Reply> {
    let mut line = serde_json::to_vec(report)?;
    line.push(b'\n');
    pipe.write_all(&line)?;
    let mut reply = String::new();
    if replies.read_line(&mut reply)? == 0 {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    Ok(serde_json::from_str(&reply)?)
}

type Tried<T> = Result<T, Box<dyn std::error::Error>>;

fn work(task: &Task, control: &Control) -> Report {
    let mut erased = false;
    // Nothing the window checked is trusted here. Everything is read again.
    let result = match task {
        Task::Image { path, drive } => flash(Path::new(path), drive, control, &mut erased),
        Task::Clone { from, to, uefi } => clone(from, to, *uefi, control, &mut erased),
        Task::Backup { from, file } => back_up(from, Path::new(file), control),
        Task::Restore { file, to, uefi } => {
            restore(Path::new(file), to, *uefi, control, &mut erased)
        }
        Task::FerroUsb { drive } => make(drive, control, &mut erased),
    };
    result.unwrap_or_else(|error| Report::Failed {
        cancelled: matches!(error.downcast_ref::<Error>(), Some(Error::Cancelled))
            || error
                .downcast_ref::<cloner::Error>()
                .is_some_and(cloner::Error::is_cancelled),
        message: error.to_string(),
        erased,
    })
}

fn flash(path: &Path, drive: &Picked, control: &Control, erased: &mut bool) -> Tried<Report> {
    let image = Image::open(path)?;
    let drive = drive.find()?;
    let issues = drives::issues(&drive, Some(&image), drives::disk_of_path(path));
    if let Some(issue) = issues.into_iter().find(|i| i.blocking) {
        return Err(issue.message.into());
    }
    control.check()?;

    // From here a failure may leave the drive without its old contents.
    let mut disk = match RawDisk::erase(&drive) {
        Ok(disk) => disk,
        Err(error) => {
            *erased = matches!(error, drives::Error::Io(_));
            return Err(error.into());
        }
    };
    *erased = true;
    let summary = flash_core::flash(&image, &mut disk, control)?;
    control.set_phase(Phase::Finishing);
    Ok(Report::Flashed {
        verified: summary.verified,
        ejected: disk.finish(),
    })
}

fn clone(
    from: &Picked,
    to: &Picked,
    uefi: bool,
    control: &Control,
    erased: &mut bool,
) -> Tried<Report> {
    cloner::clone_drive(&from.find()?, &to.find()?, uefi, control, erased)
        .map(cloned)
        .map_err(Into::into)
}

fn restore(
    file: &Path,
    to: &Picked,
    uefi: bool,
    control: &Control,
    erased: &mut bool,
) -> Tried<Report> {
    cloner::restore(file, &to.find()?, uefi, control, erased)
        .map(cloned)
        .map_err(Into::into)
}

fn cloned(summary: Summary) -> Report {
    Report::Cloned {
        verified: summary.verified,
        damaged: summary.damaged,
        skipped: summary.skipped,
        starts: match summary.starts {
            Starts::NoWindows => None,
            Starts::Yes => Some(Start::Ready),
            Starts::No => Some(Start::Unsure),
            Starts::Elsewhere => Some(Start::Elsewhere),
        },
        opened: summary.opened,
    }
}

fn back_up(from: &Picked, file: &Path, control: &Control) -> Tried<Report> {
    let saved = cloner::back_up(&from.find()?, file, control)?;
    Ok(Report::Saved {
        size: saved.size,
        verified: saved.verified,
        damaged: saved.damaged,
        opened: saved.opened,
    })
}

fn make(drive: &Picked, control: &Control, erased: &mut bool) -> Tried<Report> {
    let made = cloner::make_ferro_usb(&drive.find()?, control, erased)?;
    Ok(Report::Made {
        unplug: made.unplug,
        has_drivers: made.has_drivers,
        starts_old: made.starts_old,
    })
}
