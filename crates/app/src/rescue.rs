//! What only the Ferro USB does: everything in the right size without Windows' settings, and
//! drivers for PCs that hide their drives.

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const NO_WINDOW: u32 = 0x0800_0000;
/// Folders inside folders that are looked into.
const DEPTH: u32 = 6;

/// The recovery system does not know how big the screen is. A screen with twice the lines is
/// usually not twice as high, so everything has to be drawn bigger there. Call this before
/// anything else runs.
pub fn fit_screen() {
    // SAFETY: only asks for two numbers.
    let (width, height) =
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    // SAFETY: there is no second thread yet that could read it at the same time.
    unsafe { std::env::set_var("SLINT_SCALE_FACTOR", scale(width, height).to_string()) };
}

/// In steps of a quarter, so lines and letters stay sharp.
fn scale(width: i32, height: i32) -> f32 {
    let by_height = height as f32 / 1080.0;
    // The window must also fit on a screen that stands upright.
    let by_width = width as f32 / 600.0;
    ((by_height.min(by_width) * 4.0).round() / 4.0).clamp(1.0, 4.0)
}

/// A program that comes with Windows, without its black window.
pub fn tool(name: &str) -> Command {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut command = Command::new(PathBuf::from(windows).join("System32").join(name));
    command.creation_flags(NO_WINDOW);
    command
}

/// Loads every driver that was put on the Ferro USB, until the PC is turned off. Returns how
/// many there are and how many of them work.
pub fn load_drivers() -> (usize, usize) {
    let mut found = Vec::new();
    for usb in drives::ferro_usb() {
        let letter = usb.mounts.iter().find(|mount| mount.len() == 3);
        let root = letter.cloned().unwrap_or(format!(r"{}\", usb.device));
        look(&Path::new(&root).join(cloner::DRIVERS), DEPTH, &mut found);
    }
    let loads = |driver: &&PathBuf| {
        let done = tool("drvload.exe").arg(driver).output();
        done.is_ok_and(|done| done.status.success())
    };
    (found.len(), found.iter().filter(loads).count())
}

fn look(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                look(&path, depth - 1, found);
            }
        } else if path.extension().is_some_and(|end| end.eq_ignore_ascii_case("inf")) {
            found.push(path);
        }
    }
}
