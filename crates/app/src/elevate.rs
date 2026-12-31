//! Starts the helper with administrator rights and relays its reports.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_NOWAIT,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    SetNamedPipeHandleState,
};
use windows::Win32::System::Threading::{GetProcessId, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::helper;
use crate::job::{Job, Reply, Report, Task};

#[derive(Default)]
pub struct Requests {
    pub cancel: AtomicBool,
    pub skip_verify: AtomicBool,
}

pub enum Failure {
    /// The user said no to the Windows prompt.
    Declined,
    Broken(String),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Broken(format!("The helper stopped before it finished: {error}"))
    }
}

impl From<windows::core::Error> for Failure {
    fn from(error: windows::core::Error) -> Self {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            Self::Declined
        } else {
            Self::Broken(format!("Could not start the helper: {}", error.message()))
        }
    }
}

/// Blocks until the job ends. The final report is anything but Progress.
pub fn run(
    task: Task,
    requests: &Requests,
    mut on_report: impl FnMut(&Report),
) -> Result<Report, Failure> {
    if drives::rescue() {
        return Ok(helper::run_here(task, requests, on_report)?);
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = format!(r"\\.\pipe\Ferro-{}-{nanos}", std::process::id());
    let pipe = create_pipe(&name)?;
    let job = Job {
        pipe: name,
        window_process: std::process::id(),
        task,
    };
    let helper = start(&job)?;
    connect(&pipe, &helper)?;

    let mut lines = BufReader::new(&pipe);
    loop {
        let mut line = String::new();
        if lines.read_line(&mut line)? == 0 {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
        }
        let report: Report = serde_json::from_str(&line).map_err(io::Error::from)?;
        let reply = if requests.cancel.load(Ordering::Relaxed) {
            Reply::Cancel
        } else if requests.skip_verify.load(Ordering::Relaxed) {
            Reply::SkipVerify
        } else {
            Reply::Continue
        };
        let mut answer = serde_json::to_vec(&reply).map_err(io::Error::from)?;
        answer.push(b'\n');
        let sent = (&pipe).write_all(&answer);
        if !matches!(report, Report::Progress { .. }) {
            return Ok(report);
        }
        sent?;
        on_report(&report);
    }
}

fn create_pipe(name: &str) -> Result<File, Failure> {
    // SAFETY: the name outlives the call, and the handle is owned by the File.
    unsafe {
        let handle = CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            None,
        );
        if handle.is_invalid() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(File::from_raw_handle(handle.0))
    }
}

fn start(job: &Job) -> Result<OwnedHandle, Failure> {
    let program = HSTRING::from(std::env::current_exe()?.as_path());
    let arguments = HSTRING::from(format!("--helper {}", job.encode()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        ..Default::default()
    };
    // SAFETY: every pointer in `info` outlives the call, and the returned handle is ours.
    unsafe {
        ShellExecuteExW(&mut info)?;
        if info.hProcess.is_invalid() {
            return Err(Failure::Broken("Could not start the helper".into()));
        }
        Ok(OwnedHandle::from_raw_handle(info.hProcess.0))
    }
}

/// Waits for our own helper, and refuses any other program that connects.
fn connect(pipe: &File, helper: &OwnedHandle) -> Result<(), Failure> {
    let pipe = HANDLE(pipe.as_raw_handle());
    let helper = HANDLE(helper.as_raw_handle());
    // SAFETY: both handles stay open for the whole function.
    unsafe {
        loop {
            match ConnectNamedPipe(pipe, None) {
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
                _ => {}
            }
            if WaitForSingleObject(helper, 50) == WAIT_OBJECT_0 {
                return Err(Failure::Broken(
                    "The helper closed before it started".into(),
                ));
            }
            sleep(Duration::from_millis(50));
        }
        let mut client = 0;
        GetNamedPipeClientProcessId(pipe, &mut client)?;
        if client != GetProcessId(helper) {
            return Err(Failure::Broken("Another program tried to interfere".into()));
        }
        let mode = PIPE_READMODE_BYTE | PIPE_WAIT;
        SetNamedPipeHandleState(pipe, Some(&mode), None, None)?;
    }
    Ok(())
}
