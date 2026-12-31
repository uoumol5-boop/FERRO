//! Plans the new drive, writes its partition table, and copies and checks what is on it.
//! Nothing here knows about Windows.

mod archive;
mod copy;
mod fat32;
mod plan;
mod table;

pub use archive::{Backup, BackupError, Info, Packer, describe};
pub use copy::{Check, Copied, Meter, Piece, Source, copy, is_damage, verify};
pub use fat32::format_fat32;
pub use plan::{Fill, New, Old, START_SIZE, Way, plan};
pub use table::{
    BASIC, EFI, Guid, Kind, Layout, Partition, RESERVED, Style, encode, table_end, usable_end,
};

pub const MIB: u64 = 1024 * 1024;
