use std::io;

/// Windows has many words for a drive that is suddenly gone or silent.
fn reason(error: &io::Error) -> String {
    const GONE: [i32; 6] = [21, 55, 433, 1006, 1112, 1167];
    match error.raw_os_error() {
        Some(code) if GONE.contains(&code) => {
            "It stopped answering. Plug it in again and start over".into()
        }
        _ => error.to_string(),
    }
}

/// Every message is written for the person using the app.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Could not read the image: {0}")]
    ReadImage(#[source] io::Error),
    #[error("Could not write to the drive: {}", reason(.0))]
    WriteDrive(#[source] io::Error),
    #[error("Could not read the drive back: {}", reason(.0))]
    ReadDrive(#[source] io::Error),
    #[error("Could not read the old drive: {}", reason(.0))]
    ReadOld(#[source] io::Error),
    #[error("The image is damaged or incomplete: {0}")]
    Corrupt(String),
    #[error("{0} files are not supported")]
    Unsupported(&'static str),
    #[error("This zip has no disk image in it")]
    ZipEmpty,
    #[error("This zip has more than one disk image in it. Unzip it and choose one")]
    ZipSeveral,
    #[error("The image is empty")]
    Empty,
    #[error("The image is bigger than the drive")]
    TooBig,
    #[error("The drive does not hold what was written to it. It may be faulty or fake")]
    VerifyFailed,
    #[error("Cancelled")]
    Cancelled,
}
