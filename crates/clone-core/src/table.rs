use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::MIB;

/// In the byte order used on disk, which is also how Windows keeps it in memory.
pub type Guid = [u8; 16];

const ENTRIES: usize = 128;
const ENTRY: usize = 128;
/// The part of the first sector that holds the program a BIOS starts.
const BOOT_CODE: usize = 440;

pub const EFI: Guid = guid(0xC12A7328_F81F_11D2_BA4B_00A0C93EC93B);
pub const RESERVED: Guid = guid(0xE3C9E316_0B5C_4DB8_817D_F92DF00215AE);
pub const BASIC: Guid = guid(0xEBD0A0A2_B9E5_4433_87C0_68B6B72699C7);
const RECOVERY: Guid = guid(0xDE94BBA4_06D1_4D40_A16A_BFD50179D6AC);
/// The list of volumes on a dynamic drive, and the space they lie in.
const DYNAMIC_LIST: Guid = guid(0x5808C8AA_7E8F_42E0_85D2_E1E90434CFB3);
const DYNAMIC_SPACE: Guid = guid(0xAF9B60A0_1431_4F62_BC68_3311714A69AD);
const POOLED: Guid = guid(0xE75CAF8F_F680_4CEE_AFA3_B001E56EFC2D);

const fn guid(value: u128) -> Guid {
    let b = value.to_be_bytes();
    [
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15],
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    Gpt,
    Mbr,
    /// No table at all. One volume fills the whole drive, as on some USB sticks.
    Bare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Gpt(Guid),
    Mbr(u8),
}

impl Kind {
    pub fn is_efi(self) -> bool {
        self == Self::Gpt(EFI)
    }
    /// Holds nothing that has to be copied.
    pub fn is_empty(self) -> bool {
        self == Self::Gpt(RESERVED) || self.is_container()
    }
    /// Holds other partitions.
    pub fn is_container(self) -> bool {
        matches!(self, Self::Mbr(0x05 | 0x0F | 0x85))
    }
    /// Belongs to a dynamic drive. Windows keeps its volumes in a list of its own, which can
    /// also join several drives.
    pub fn is_dynamic(self) -> bool {
        self == Self::Gpt(DYNAMIC_LIST) || self.is_dynamic_space()
    }
    /// The space on a dynamic drive that its volumes lie in.
    pub fn is_dynamic_space(self) -> bool {
        matches!(self, Self::Gpt(DYNAMIC_SPACE) | Self::Mbr(0x42))
    }
    /// Belongs to a storage pool, so one drive alone makes no sense.
    pub fn is_pooled(self) -> bool {
        self == Self::Gpt(POOLED)
    }
    /// What an old kind of partition is called in a new kind of table. None if it is not one
    /// that Windows uses.
    pub fn in_gpt(self) -> Option<Self> {
        match self {
            Self::Gpt(_) => Some(self),
            Self::Mbr(0x01 | 0x04 | 0x06 | 0x07 | 0x0B | 0x0C | 0x0E) => Some(Self::Gpt(BASIC)),
            Self::Mbr(0x27) => Some(Self::Gpt(RECOVERY)),
            Self::Mbr(_) => None,
        }
    }
    pub fn is_recovery(self) -> bool {
        matches!(self, Self::Gpt(RECOVERY) | Self::Mbr(0x27))
    }
    /// Windows gives these a new identity. Others, such as Linux, look their old one up.
    pub fn is_windows(self) -> bool {
        match self {
            Self::Gpt(kind) => [EFI, RESERVED, BASIC, RECOVERY].contains(&kind),
            Self::Mbr(_) => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Partition {
    /// In bytes from the start of the drive.
    pub start: u64,
    pub size: u64,
    pub kind: Kind,
    /// Only used by GPT, and for a volume of a dynamic drive. Otherwise all zeros.
    pub id: Guid,
    pub attributes: u64,
    #[serde(serialize_with = "write_name", deserialize_with = "read_name")]
    pub name: [u16; 36],
    /// Only used by MBR. The BIOS starts this one.
    pub active: bool,
    /// Lies inside a container and is not in the main table.
    pub logical: bool,
}

fn write_name<S: Serializer>(name: &[u16; 36], to: S) -> Result<S::Ok, S::Error> {
    name.as_slice().serialize(to)
}

fn read_name<'a, D: Deserializer<'a>>(from: D) -> Result<[u16; 36], D::Error> {
    let name = Vec::<u16>::deserialize(from)?;
    name.try_into()
        .map_err(|_| serde::de::Error::custom("a name with the wrong length"))
}

impl Partition {
    pub fn end(&self) -> u64 {
        self.start + self.size
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Layout {
    pub style: Style,
    /// The first four bytes are the signature of an MBR drive.
    pub id: Guid,
    pub partitions: Vec<Partition>,
}

/// The second copy of a GPT table takes the end of the drive.
pub fn table_end(style: Style, sector: u64) -> u64 {
    if style == Style::Gpt {
        sector + (ENTRIES * ENTRY) as u64
    } else {
        0
    }
}

/// The first byte that can no longer be part of a partition.
pub fn usable_end(style: Style, size: u64, sector: u64) -> u64 {
    match style {
        Style::Gpt => size.saturating_sub(table_end(style, sector)),
        Style::Mbr => size.min(u64::from(u32::MAX) * sector),
        Style::Bare => size,
    }
}

/// The partition table as pieces to write, in the order they should be written.
/// `shown` decides which partitions are in it. The others keep their place.
pub fn encode(
    layout: &Layout,
    size: u64,
    sector: u64,
    boot_code: &[u8],
    shown: impl Fn(usize) -> bool,
) -> Vec<(u64, Vec<u8>)> {
    if layout.style == Style::Bare {
        return Vec::new();
    }
    let mut first = vec![0; sector as usize];
    let code = boot_code.len().min(BOOT_CODE);
    first[..code].copy_from_slice(&boot_code[..code]);
    first[510..512].copy_from_slice(&[0x55, 0xAA]);

    if layout.style == Style::Mbr {
        first[440..444].copy_from_slice(&layout.id[..4]);
        let main = layout
            .partitions
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.logical);
        for (slot, (index, partition)) in main.take(4).enumerate() {
            let Kind::Mbr(kind) = partition.kind else {
                continue;
            };
            if shown(index) {
                mbr_entry(
                    &mut first[446 + slot * 16..][..16],
                    kind,
                    partition.active,
                    partition.start / sector,
                    partition.size / sector,
                );
            }
        }
        return vec![(0, first)];
    }

    let total = size / sector;
    mbr_entry(&mut first[446..462], 0xEE, false, 1, total - 1);
    let mut entries = vec![0; ENTRIES * ENTRY];
    for (index, partition) in layout.partitions.iter().enumerate().take(ENTRIES) {
        let Kind::Gpt(kind) = partition.kind else {
            continue;
        };
        if !shown(index) {
            continue;
        }
        let entry = &mut entries[index * ENTRY..][..ENTRY];
        entry[..16].copy_from_slice(&kind);
        entry[16..32].copy_from_slice(&partition.id);
        entry[32..40].copy_from_slice(&(partition.start / sector).to_le_bytes());
        entry[40..48].copy_from_slice(&(partition.end() / sector - 1).to_le_bytes());
        entry[48..56].copy_from_slice(&partition.attributes.to_le_bytes());
        for (place, letter) in entry[56..].chunks_exact_mut(2).zip(partition.name) {
            place.copy_from_slice(&letter.to_le_bytes());
        }
    }
    let length = entries.len() as u64 / sector;
    let header = |own: u64, other: u64, table: u64| {
        let mut header = vec![0; sector as usize];
        header[..8].copy_from_slice(b"EFI PART");
        header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        header[12..16].copy_from_slice(&92u32.to_le_bytes());
        header[24..32].copy_from_slice(&own.to_le_bytes());
        header[32..40].copy_from_slice(&other.to_le_bytes());
        header[40..48].copy_from_slice(&(2 + length).to_le_bytes());
        header[48..56].copy_from_slice(&(total - 2 - length).to_le_bytes());
        header[56..72].copy_from_slice(&layout.id);
        header[72..80].copy_from_slice(&table.to_le_bytes());
        header[80..84].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
        header[84..88].copy_from_slice(&(ENTRY as u32).to_le_bytes());
        header[88..92].copy_from_slice(&crc32fast::hash(&entries).to_le_bytes());
        let sum = crc32fast::hash(&header[..92]);
        header[16..20].copy_from_slice(&sum.to_le_bytes());
        header
    };
    let last = total - 1;
    let backup = [entries.clone(), header(last, 1, last - length)].concat();
    let start = [first, header(1, last, 2), entries].concat();
    vec![((last - length) * sector, backup), (0, start)]
}

fn mbr_entry(entry: &mut [u8], kind: u8, active: bool, start: u64, length: u64) {
    entry[0] = if active { 0x80 } else { 0 };
    // The old way to give a place, filled with the value that means "too far away".
    entry[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    entry[4] = kind;
    entry[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    entry[8..12].copy_from_slice(&(start as u32).to_le_bytes());
    entry[12..16].copy_from_slice(&(length.min(u64::from(u32::MAX)) as u32).to_le_bytes());
}

const _: () = assert!((ENTRIES * ENTRY) as u64 + 2 * 4096 < MIB);
