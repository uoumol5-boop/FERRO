//! Finds drives, decides which ones may be erased, and opens them for writing.

mod contents;
mod controllers;
mod disk;
mod rules;
pub mod volume;

pub use contents::{
    Contents, Shape, Unfit, has_windows, layout, least_size, main_partition, shape, starts_new_way,
};
pub use controllers::is_driver_missing;
pub use disk::{
    Bus, Drive, FERRO_USB_MARK, RawDisk, boot_partition, disk_of_path, disks_of_path, ferro_usb,
    find, list, rescue, room_of_path,
};
pub use rules::{
    Issue, backup_place_issues, copy_from_issues, copy_to_issues, ferro_usb_issues, issues,
    restore_to_issues,
};

const ERROR_ACCESS_DENIED: i32 = 5;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The drive is no longer connected")]
    Gone,
    #[error("A different drive is now in that place. Nothing was erased")]
    Changed,
    #[error("This drive is not allowed: {0}")]
    NotAllowed(String),
    #[error(
        "Another program is using the drive. Close any windows or files open on it and try again"
    )]
    InUse,
    #[error("Administrator rights are needed to write to a drive")]
    NeedsAdmin,
    #[error("Could not open the drive: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    fn opening(error: std::io::Error) -> Self {
        if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
            Self::NeedsAdmin
        } else {
            Self::Io(error)
        }
    }
}
