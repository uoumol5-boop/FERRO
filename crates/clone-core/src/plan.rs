use crate::table::table_end;
use crate::{MIB, Partition, Style, usable_end};

/// Room for the files that start Windows, on a drive that has no such partition.
pub const START_SIZE: u64 = 300 * MIB;

/// How a partition may get to the new drive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    /// As it is, or file by file if there is no room for all of it.
    #[default]
    Any,
    /// Only file by file, because the new drive has sectors of another size.
    Files,
    /// Made new and empty for the files that start Windows, for the same reason.
    Start,
}

/// A partition on the old drive.
pub struct Old<'a> {
    pub partition: &'a Partition,
    /// The smallest size its files would fit in. None if it can only be copied as it is.
    pub least: Option<u64>,
    pub way: Way,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    /// Nothing is in it.
    Nothing,
    /// Copied as it is, and made bigger afterwards if there is room.
    Blocks,
    /// Made new, then its files are copied.
    Files,
    /// A new, empty partition for the files that start Windows.
    Start,
}

/// A partition on the new drive.
#[derive(Clone, Copy, Debug)]
pub struct New {
    pub start: u64,
    pub size: u64,
    pub fill: Fill,
    /// Its place in the old list. None if it is new.
    pub from: Option<usize>,
}

/// Growing by less than this is not worth moving anything.
const WORTH_GROWING: u64 = 64 * MIB;

/// Lays out the new drive. `main` gets the space that is left over, and `start_size` asks
/// for a start partition in front of it. The error is the size the new drive needs.
pub fn plan(
    old: &[Old],
    main: Option<usize>,
    start_size: Option<u64>,
    style: Style,
    size: u64,
    sector: u64,
) -> Result<Vec<New>, u64> {
    let end = usable_end(style, size, sector);
    let last = old.iter().map(|o| o.partition.end()).max().unwrap_or(0);
    let same = || {
        old.iter()
            .enumerate()
            .map(|(index, o)| New {
                start: o.partition.start,
                size: o.partition.size,
                fill: if o.partition.kind.is_empty() {
                    Fill::Nothing
                } else {
                    Fill::Blocks
                },
                from: Some(index),
            })
            .collect::<Vec<_>>()
    };
    // Partitions inside a container point at each other, so these are never moved. A drive
    // without a table has nowhere to note another place.
    let is_fixed = |o: &Old| o.partition.logical || o.partition.kind.is_container();
    if style == Style::Bare || old.iter().any(is_fixed) {
        return if last <= end { Ok(same()) } else { Err(last) };
    }

    let rebuilt = old.iter().any(|o| o.way != Way::Any);
    // A volume that was in several pieces becomes one, and that can reach into its neighbour.
    let in_order = old
        .windows(2)
        .all(|pair| pair[0].partition.end() <= pair[1].partition.start);
    let can_stay = start_size.is_none() && !rebuilt && in_order;

    let whole = |o: &Old| {
        let size = up(o.partition.size);
        if o.way == Way::Start {
            size.max(START_SIZE)
        } else {
            size
        }
    };
    // Sizes are only rounded when they have to be.
    let exact = |o: &Old| {
        if rebuilt {
            whole(o)
        } else {
            o.partition.size
        }
    };
    let as_it_is = |o: &Old| match o.way {
        Way::Any => Fill::Blocks,
        Way::Files => Fill::Files,
        Way::Start => Fill::Start,
    };
    let least = |o: &Old| {
        o.least
            .map(up)
            .filter(|&least| o.way != Way::Start && least < o.partition.size)
    };
    let start_size = start_size.map(up);
    let room = down(end).saturating_sub(MIB);
    let full: u64 = old.iter().map(whole).sum::<u64>() + start_size.unwrap_or(0);

    let sizes: Vec<(u64, Fill)> = if room >= full || (can_stay && last <= end) {
        let extra = down(room.saturating_sub(full));
        if can_stay && last <= end && (main.is_none() || extra < WORTH_GROWING) {
            return Ok(same());
        }
        old.iter()
            .enumerate()
            .map(|(index, o)| {
                let grown = if main == Some(index) { extra } else { 0 };
                (exact(o) + grown, as_it_is(o))
            })
            .collect()
    } else {
        let smallest: u64 = old
            .iter()
            .map(|o| least(o).unwrap_or(whole(o)))
            .sum::<u64>()
            + start_size.unwrap_or(0);
        if room < smallest {
            // Without moving anything, a drive of the same size is always big enough.
            let as_before = last + table_end(style, sector);
            let packed = smallest + 3 * MIB;
            return Err(if can_stay {
                packed.min(as_before)
            } else {
                packed
            });
        }
        // Everything that can shrink keeps the same share of its free space.
        let spare = u128::from(room - smallest);
        let free = u128::from((full - smallest).max(1));
        old.iter()
            .map(|o| match least(o) {
                Some(least) => {
                    let own = u128::from(whole(o) - least);
                    (least + down((own * spare / free) as u64), Fill::Files)
                }
                None => (exact(o), as_it_is(o)),
            })
            .collect()
    };

    let mut new = Vec::new();
    let mut at = MIB;
    for (index, (o, (size, fill))) in old.iter().zip(sizes).enumerate() {
        if let (true, Some(size)) = (main == Some(index), start_size) {
            new.push(New {
                start: at,
                size,
                fill: Fill::Start,
                from: None,
            });
            at += size;
        }
        let fill = if o.partition.kind.is_empty() {
            Fill::Nothing
        } else {
            fill
        };
        new.push(New {
            start: at,
            size,
            fill,
            from: Some(index),
        });
        at += up(size);
    }
    Ok(new)
}

fn up(bytes: u64) -> u64 {
    bytes.next_multiple_of(MIB)
}

fn down(bytes: u64) -> u64 {
    bytes / MIB * MIB
}
