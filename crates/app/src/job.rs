//! What the window and the administrator helper say to each other.
//!
//! The job is fixed on the command line the user approves, so the pipe can only
//! report progress, cancel, or skip verification. It can never pick another drive.
//! The helper always speaks first and waits for one reply.

use drives::Drive;
use serde::{Deserialize, Serialize};

/// Enough to be sure that a drive is still the one the user picked.
#[derive(Clone, Serialize, Deserialize)]
pub struct Picked {
    pub number: u32,
    pub name: String,
    pub serial: String,
    pub size: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Task {
    Image { path: String, drive: Picked },
    /// `uefi` changes an old kind of drive so that new PCs can start it.
    Clone { from: Picked, to: Picked, uefi: bool },
    Backup { from: Picked, file: String },
    Restore { file: String, to: Picked, uefi: bool },
    FerroUsb { drive: Picked },
}

#[derive(Serialize, Deserialize)]
pub struct Job {
    pub pipe: String,
    pub window_process: u32,
    pub task: Task,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    Preparing,
    Writing,
    Verifying,
    Finishing,
    Unpacking,
    AddingDrivers,
    Packing,
}

/// How a copied Windows starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Start {
    Ready,
    Unsure,
    /// With files that are on another drive.
    Elsewhere,
}

#[derive(Serialize, Deserialize)]
pub enum Report {
    Progress {
        stage: Stage,
        bytes: u64,
        fraction: f32,
        /// New lines for the log.
        notes: Vec<String>,
    },
    Flashed {
        verified: bool,
        ejected: bool,
    },
    /// Also after a restore. `damaged` counts bytes and `skipped` files. `starts` is None
    /// without a Windows. `opened` is true if only the old drive is encrypted.
    Cloned {
        verified: bool,
        damaged: u64,
        skipped: u64,
        starts: Option<Start>,
        opened: bool,
    },
    /// `size` is the length of the backup.
    Saved {
        size: u64,
        verified: bool,
        damaged: u64,
        opened: bool,
    },
    Made {
        unplug: bool,
        has_drivers: bool,
        starts_old: bool,
    },
    Failed {
        message: String,
        cancelled: bool,
        erased: bool,
    },
}

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Continue,
    SkipVerify,
    Cancel,
}

impl From<&Drive> for Picked {
    fn from(drive: &Drive) -> Self {
        Self {
            number: drive.number,
            name: drive.name.clone(),
            serial: drive.serial.clone(),
            size: drive.size,
        }
    }
}

impl Picked {
    pub fn find(&self) -> Result<Drive, drives::Error> {
        let drive = drives::find(self.number).ok_or(drives::Error::Gone)?;
        if drive.name != self.name || drive.serial != self.serial || drive.size != self.size {
            return Err(drives::Error::Changed);
        }
        Ok(drive)
    }
}

impl Job {
    /// Hex needs no quoting on a command line.
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        json.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn decode(hex: &str) -> Option<Self> {
        let bytes: Option<Vec<u8>> = hex
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        serde_json::from_slice(&bytes?).ok()
    }
}
