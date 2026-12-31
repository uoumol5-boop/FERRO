use crate::MIB;

const RESERVED: u32 = 32;
const FATS: u32 = 2;

/// An empty FAT32 file system, as pieces to write from the start of its partition.
/// `size` must be at least 40 MB with 512-byte sectors and 300 MB with 4096-byte ones.
pub fn format_fat32(
    size: u64,
    sector: u32,
    hidden: u64,
    serial: u32,
    label: &[u8; 11],
) -> Vec<(u64, Vec<u8>)> {
    let total = (size / u64::from(sector)).min(u64::from(u32::MAX)) as u32;
    let cluster_bytes: u32 = match size / MIB {
        0..=300 => 512,
        301..=8192 => 4096,
        8193..=16384 => 8192,
        16385..=32768 => 16384,
        _ => 32768,
    };
    let per_cluster = (cluster_bytes / sector).max(1);
    let most = (total - RESERVED) / per_cluster + 2;
    let fat = (u64::from(most) * 4).div_ceil(u64::from(sector)) as u32;
    let data = RESERVED + FATS * fat;
    let clusters = (total - data) / per_cluster;

    let mut boot = vec![0u8; sector as usize];
    let mut put = |at: usize, bytes: &[u8]| boot[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &[0xEB, 0x58, 0x90]);
    put(3, b"MSWIN4.1");
    put(11, &(sector as u16).to_le_bytes());
    put(13, &[per_cluster as u8]);
    put(14, &(RESERVED as u16).to_le_bytes());
    put(16, &[FATS as u8]);
    put(21, &[0xF8]);
    put(24, &63u16.to_le_bytes());
    put(26, &255u16.to_le_bytes());
    put(28, &(hidden as u32).to_le_bytes());
    put(32, &total.to_le_bytes());
    put(36, &fat.to_le_bytes());
    put(44, &2u32.to_le_bytes());
    put(48, &1u16.to_le_bytes());
    put(50, &6u16.to_le_bytes());
    put(64, &[0x80, 0, 0x29]);
    put(67, &serial.to_le_bytes());
    put(71, label);
    put(82, b"FAT32   ");
    put(510, &[0x55, 0xAA]);

    let mut info = vec![0u8; sector as usize];
    info[..4].copy_from_slice(b"RRaA");
    info[484..488].copy_from_slice(b"rrAa");
    // The root folder already uses one cluster.
    info[488..492].copy_from_slice(&(clusters - 1).to_le_bytes());
    info[492..496].copy_from_slice(&3u32.to_le_bytes());
    info[510..512].copy_from_slice(&[0x55, 0xAA]);

    // Everything up to the end of the root folder, so nothing old is left in between.
    let bytes = |sectors: u32| sectors as usize * sector as usize;
    let mut all = vec![0u8; bytes(data + per_cluster)];
    for at in [0, 6] {
        all[bytes(at)..][..boot.len()].copy_from_slice(&boot);
        all[bytes(at + 1)..][..info.len()].copy_from_slice(&info);
    }
    for copy in 0..FATS {
        let table = &mut all[bytes(RESERVED + copy * fat)..];
        for (entry, value) in [0x0FFF_FFF8u32, 0x0FFF_FFFF, 0x0FFF_FFFF]
            .iter()
            .enumerate()
        {
            table[entry * 4..][..4].copy_from_slice(&value.to_le_bytes());
        }
    }
    let root = &mut all[bytes(data)..];
    root[..11].copy_from_slice(label);
    root[11] = 0x08;
    vec![(0, all)]
}
