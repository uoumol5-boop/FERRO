//! Reads operating system images and writes them to a target, verifying every byte.

mod buffer;
mod error;
mod flash;
mod image;

pub use buffer::AlignedBuf;
pub use error::Error;
pub use flash::{Control, Phase, Progress, Summary, Target, flash};
pub use image::{Format, Image, ImageSize};

pub type Result<T> = std::result::Result<T, Error>;
