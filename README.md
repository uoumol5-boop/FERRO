<img src="brand/cover.png" alt="Ferro. Write images. Clone drives. Back up Windows. A small app for Windows.">

<a href="https://www.rust-lang.org"><img src="brand/badges/rust.png" height="32" alt="Rust 1.100"></a>
<a href="https://slint.dev"><img src="brand/badges/slint.png" height="32" alt="Slint 1.19"></a>
<a href="https://www.microsoft.com/windows"><img src="brand/badges/windows.png" height="32" alt="Windows 10 | 11"></a>
<a href="LICENSE"><img src="brand/badges/license.png" height="32" alt="License MIT"></a>

# Ferro

Writes system images to USB drives and SD cards on Windows, copies whole drives, saves them in a file and puts them back, and makes a USB that starts a PC into Ferro. Every byte is checked.

**Status: 1.2.0, not tested yet.** Try it first with drives that have nothing important on them.

## Images

- Images: ISO, IMG, RAW and similar, also packed as zip, gz, xz, bz2 or zst
- Only USB drives and SD cards can be erased. Disks inside the PC are refused
- The window runs without administrator rights. A small helper asks for them when you start

## Clone

- The old drive is only read. Your files on it stay as they are
- The drive Windows runs from can be copied while you use it. The copy starts on its own
- The new drive can be bigger, or smaller if the files fit. On a smaller one Ferro copies file by file, which takes longer
- The drive this PC needs to run is never erased
- When a spot of the old drive cannot be read, Ferro goes around it and tells you how much is missing
- Works with SATA, NVMe, USB and older drives, with normal and dynamic drives, with sticks that have no partition table, and between drives with small and big sectors
- A Windows from an old PC (BIOS) can be changed on the way, so new PCs (UEFI) start it. It has to be a 64-bit Windows 8 or newer
- All copies of Windows on one drive stay in the start menu

What it does not do:

- Storage Spaces, and volumes that lie on several drives at once, are refused
- Between drives with different sector sizes only NTFS can be copied. PCs without UEFI only start from drives with small sectors
- A copy of a BitLocker drive is not encrypted. Turn BitLocker on again on the new drive
- The copy starts without its own recovery system. Run `reagentc /enable` as administrator to bring it back

## Backup

- Saves a whole drive, with Windows, programs and files, in one packed `.ferro` file on another drive or in the network
- The drive is only read, and it can be the one Windows runs from
- An older backup with the same name is only replaced when the new one is complete and checked
- Restoring erases the drive you choose, and makes Windows start from it
- To restore the drive Windows runs from, start the PC with a Ferro USB

What it does not do:

- A backup is always complete. It does not save only what has changed, and it does not run by itself
- Single files cannot be taken out of a backup
- The drive you restore to must be as big as the old one's partitions. Cloning can go to a smaller drive, a backup cannot
- A backup is not encrypted, also when the drive was. Keep the file in a safe place
- A drive with FAT32 cannot hold a backup of more than 4 GB

## Ferro USB

For a PC whose Windows does not start, or a drive that is failing. Ferro builds it from the recovery system that is already on your PC, so nothing is downloaded. It needs a USB of 2 GB or more, and 6 GB of free space for a moment.

It clones, backs up and restores. It starts PCs with UEFI and older ones without it. The old PC needs a 64-bit processor that your Windows still supports, because it runs your own recovery system. That is most PCs made since about 2009.

Some PCs need a little help:

- **A drive is missing in the list.** Many laptops with an Intel processor hide their drives until they get a driver from the maker of the PC. Put the folder of the driver in `Ferro\Drivers` on the USB. Ferro loads it when the USB starts. The page "a drive is missing?" shows the steps
- **The PC refuses to start the USB.** An older PC may not know the newest signature of Microsoft yet. Turn off Secure Boot while you use the USB, and turn it on again afterwards. If Windows is protected with BitLocker, have the recovery key ready first
- **The picture is stretched.** Ferro asks the PC for its biggest picture. Some PCs do not offer the full size of the screen before Windows starts, and nothing on the USB can change that

A Ferro USB holds files that belong to Microsoft. Use it for your own PCs and do not share it.

## Log

Ferro notes what it did in `%LOCALAPPDATA%\Ferro\log.txt`, and on a Ferro USB in `Ferro\log.txt`. The names of drives and image files are in it, but not the files on your drives. It is never sent anywhere.

## Build

    cargo build --release

This makes `Ferro.exe` and `ferro-cli.exe` in `target/release`.

## Command line

    ferro-cli list
    ferro-cli list --all
    ferro-cli flash ubuntu.iso --drive 2

## Parts

| Folder | Job |
|---|---|
| `crates/flash-core` | Reads images, writes and verifies |
| `crates/drives` | Finds drives and decides which may be erased |
| `crates/clone-core` | Plans the new drive, writes its partition table, copies and checks, reads and writes backup files |
| `crates/cloner` | Clones, backs up and restores drives, makes Windows start from them, makes the Ferro USB |
| `crates/app` | The window and the administrator helper |
| `crates/cli` | The command line |
| `brand` | Logo, icon and colours |

## Licence

[MIT](LICENSE), © 2026 Murtadha H.

Two parts keep their own licences: [Slint](https://slint.dev), which draws the window, and the font Cascadia Mono by Microsoft ([licence](crates/app/ui/fonts/LICENSE.txt)). When you share the app, keep `LICENSE.txt` and `FONT-LICENCE.txt` with it.
