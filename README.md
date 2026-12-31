<p align="center">
  <img src="brand/cover.png" alt="Ferro. Write images. Clone drives. Back up Windows. A small app for Windows.">
</p>

<p align="center">
  <a href="https://www.rust-lang.org"><img src="brand/badges/rust.png" height="32" alt="Rust 1.100"></a>
  <a href="https://slint.dev"><img src="brand/badges/slint.png" height="32" alt="Slint 1.19"></a>
  <a href="https://www.microsoft.com/windows"><img src="brand/badges/windows.png" height="32" alt="Windows 10 | 11"></a>
  <a href="LICENSE"><img src="brand/badges/license.png" height="32" alt="License MIT"></a>
</p>

<h3 align="center">Your drive, moved, saved and checked byte by byte.</h3>

<p align="center">
  One small window and three steps: what, where, finish.
</p>

<p align="center">
  <a href="https://github.com/uoumol5-boop/FERRO/releases/latest/download/Ferro.exe"><img src="brand/badges/download.png" height="48" alt="Download Ferro.exe"></a>
</p>

<p align="center">
  <a href="#download">Download</a> &nbsp;·&nbsp;
  <a href="#images">Images</a> &nbsp;·&nbsp;
  <a href="#clone">Clone</a> &nbsp;·&nbsp;
  <a href="#backup">Backup</a> &nbsp;·&nbsp;
  <a href="#ferro-usb">Ferro USB</a> &nbsp;·&nbsp;
  <a href="#four-looks">Looks</a> &nbsp;·&nbsp;
  <a href="#build">Build</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-reduced-motion: reduce)" srcset="brand/screens/tape.png">
    <img src="brand/screens/ferro.png" width="640" alt="The window of Ferro. It picks an image, selects a USB, writes, checks and is done.">
  </picture>
  <br>
  <sub>Writing an image, much faster than in real life. The drives in all pictures are examples.</sub>
</p>

<p align="center"><img src="brand/strip.png" alt=""></p>

## What it does

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="brand/cards/image.png" alt="A shining disc">
      <h3>Write images</h3>
      <p>Puts a system image on a USB drive or an SD card, ready to start a PC from.</p>
    </td>
    <td width="50%" valign="top">
      <img src="brand/cards/clone.png" alt="One hard drive becomes two">
      <h3>Clone drives</h3>
      <p>Copies a whole drive to a new one, even the one Windows runs from, while you use it.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="brand/cards/backup.png" alt="A safe">
      <h3>Back up Windows</h3>
      <p>Saves Windows, programs and files in one packed file, and puts them back when you need them.</p>
    </td>
    <td width="50%" valign="top">
      <img src="brand/cards/usb.png" alt="A laptop that has started into Ferro">
      <h3>Start without Windows</h3>
      <p>Makes a USB that starts a PC straight into Ferro, for when Windows does not.</p>
    </td>
  </tr>
</table>

## Nothing is erased by surprise

<img align="right" width="340" src="brand/screens/ask.png" alt="Ferro asks: erase the new drive? It names the drive and what is on it.">

- **It asks first.** Ferro names the drive before it erases anything
- **Not the drive you run from.** The drive this PC needs to run is never erased
- **The old drive is only read.** Your files on it stay as they are
- **Everything is checked.** Ferro reads back what it wrote and compares it
- **Few rights.** The window runs without administrator rights. A small helper asks for them when you start

<br clear="both">

<p align="center"><img src="brand/strip.png" alt=""></p>

## Images

Takes `ISO`, `IMG`, `RAW` and similar, also packed as `zip`, `gz`, `xz`, `bz2` or `zst`.

Only USB drives and SD cards can be chosen here. Disks inside the PC are refused.

## Clone

- **Copy while you work.** The drive Windows runs from can be copied while you use it. The copy starts on its own
- **Bigger or smaller.** The new drive can be smaller if the files fit. Ferro then copies file by file, which takes longer
- **From an old PC to a new one.** A Windows from an old PC (BIOS) can be changed on the way, so new PCs (UEFI) start it. It has to be a 64-bit Windows 8 or newer
- **Failing drives.** When a spot of the old drive cannot be read, Ferro goes around it and tells you how much is missing
- **Nearly every drive.** SATA, NVMe, USB and older ones, normal and dynamic drives, sticks that have no partition table, small and big sectors
- **More than one Windows.** All copies of Windows on one drive stay in the start menu

<details>
<summary><b>What cloning does not do</b></summary>

- Storage Spaces, and volumes that lie on several drives at once, are refused
- Between drives with different sector sizes only NTFS can be copied. PCs without UEFI only start from drives with small sectors
- A copy of a BitLocker drive is not encrypted. Turn BitLocker on again on the new drive
- The copy starts without its own recovery system. Run `reagentc /enable` as administrator to bring it back

</details>

## Backup

- **One file.** A whole drive, with Windows, programs and files, in one packed `.ferro` file on another drive or in the network
- **While you work.** The drive is only read, and it can be the one Windows runs from
- **The old one stays until the new one is good.** An older backup with the same name is only replaced when the new one is complete and checked
- **Back to a working PC.** Restoring erases the drive you choose, and makes Windows start from it. To restore the drive Windows runs from, start the PC with a Ferro USB

<details>
<summary><b>What a backup does not do</b></summary>

- A backup is always complete. It does not save only what has changed, and it does not run by itself
- Single files cannot be taken out of a backup
- The drive you restore to must be as big as the old one's partitions. Cloning can go to a smaller drive, a backup cannot
- A backup is not encrypted, also when the drive was. Keep the file in a safe place
- A drive with FAT32 cannot hold a backup of more than 4 GB

</details>

<p align="center"><img src="brand/strip.png" alt=""></p>

## Ferro USB

For a PC whose Windows does not start, or a drive that is failing. It clones, backs up and restores.

<p align="center">
  <img src="brand/screens/usb.png" width="760" alt="A PC that has started from the Ferro USB, with the list of its drives.">
</p>

1. In Ferro, choose **clone**, then **make a Ferro USB**
2. Plug it into the PC and turn the PC on
3. Press <kbd>F12</kbd>, <kbd>F11</kbd> or <kbd>Esc</kbd> until a list opens, and pick the USB

Ferro builds it from the recovery system that is already on your PC, so nothing is downloaded. It needs a USB of 2 GB or more, and 6 GB of free space for a moment.

It starts PCs with UEFI and older ones without it. The old PC needs a 64-bit processor that your Windows still supports, because it runs your own recovery system. That is most PCs made since about 2009.

<details>
<summary><b>A drive is missing in the list</b></summary>

<br>

Many laptops with an Intel processor hide their drives until they get a driver from the maker of the PC. Put the folder of the driver in `Ferro\Drivers` on the USB. Ferro loads it when the USB starts. The page "a drive is missing?" shows the steps.

</details>

<details>
<summary><b>The PC refuses to start the USB</b></summary>

<br>

An older PC may not know the newest signature of Microsoft yet. Turn off Secure Boot while you use the USB, and turn it on again afterwards. If Windows is protected with BitLocker, have the recovery key ready first.

</details>

<details>
<summary><b>The picture is stretched</b></summary>

<br>

Ferro asks the PC for its biggest picture. Some PCs do not offer the full size of the screen before Windows starts, and nothing on the USB can change that.

</details>

> [!NOTE]
> A Ferro USB holds files that belong to Microsoft. Use it for your own PCs and do not share it.

## Four looks

Switch between them at any time under **theme**.

<table>
  <tr>
    <td width="50%" align="center"><img src="brand/screens/tape.png" alt="Tape: a strip of red tape marks the step"><br><b>Tape</b></td>
    <td width="50%" align="center"><img src="brand/screens/sentence.png" alt="Sentence: write this image to this USB"><br><b>Sentence</b></td>
  </tr>
  <tr>
    <td width="50%" align="center"><img src="brand/screens/full-sentence.png" alt="Full sentence: write this image to this USB and finish"><br><b>Full sentence</b></td>
    <td width="50%" align="center"><img src="brand/screens/big-stamp.png" alt="Big stamp: one big button at a time"><br><b>Big stamp</b></td>
  </tr>
</table>

<p align="center"><img src="brand/strip.png" alt=""></p>

## Download

**[Ferro.exe](https://github.com/uoumol5-boop/FERRO/releases/latest/download/Ferro.exe)** for Windows 10 and 11. Open it, there is nothing to install. All versions are on the [release page](https://github.com/uoumol5-boop/FERRO/releases).

Windows may say that it does not know this app, because the file is not signed. **More info** shows a button to run it anyway.

## Build

To build it yourself you need Windows, [Rust](https://www.rust-lang.org/tools/install) 1.100 or newer and the C++ build tools of Visual Studio.

```
git clone https://github.com/uoumol5-boop/FERRO.git
cd FERRO
cargo build --release
```

This makes `Ferro.exe` and `ferro-cli.exe` in `target/release`.

<details>
<summary><b>Command line</b></summary>

```
ferro-cli list
ferro-cli list --all
ferro-cli flash ubuntu.iso --drive 2
```

</details>

<details>
<summary><b>Parts of the code</b></summary>

<br>

| Folder | Job |
|---|---|
| `crates/flash-core` | Reads images, writes and verifies |
| `crates/drives` | Finds drives and decides which may be erased |
| `crates/clone-core` | Plans the new drive, writes its partition table, copies and checks, reads and writes backup files |
| `crates/cloner` | Clones, backs up and restores drives, makes Windows start from them, makes the Ferro USB |
| `crates/app` | The window and the administrator helper |
| `crates/cli` | The command line |
| `tools` | Collects the licences for a release |
| `brand` | Logo, icon, colours and the pictures on this page |

</details>

<details>
<summary><b>The log</b></summary>

<br>

Ferro notes what it did in `%LOCALAPPDATA%\Ferro\log.txt`, and on a Ferro USB in `Ferro\log.txt`. The names of drives and image files are in it, but not the files on your drives. It is never sent anywhere.

</details>

## Licence

[MIT](LICENSE), © 2026 Murtadha H.

Two parts keep their own licences: [Slint](https://slint.dev), which draws the window, and the font Cascadia Mono by Microsoft ([licence](crates/app/ui/fonts/LICENSE.txt)). The licences of the libraries inside are in `THIRD-PARTY.txt` on the release page. When you share the app, keep all three licence files with it.
