use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use drives::{Drive, Issue};
use flash_core::Image;
use slint::winit_030::winit::platform::windows::{Color, WindowAttributesExtWindows};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, VecModel, Weak};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{FirmwareTypeUefi, GetFirmwareType};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};

use crate::backups::{self, Found, Place, Target};
use crate::elevate::{self, Failure, Requests};
use crate::ink;
use crate::job::{Report, Stage, Start, Task};
use crate::log;
use crate::rescue::{load_drivers, tool};

slint::include_modules!();

const FILTER: [&str; 15] = [
    "iso",
    "img",
    "raw",
    "bin",
    "wic",
    "dsk",
    "usb",
    "hddimg",
    "sdcard",
    "rpi-sdimg",
    "gz",
    "bz2",
    "xz",
    "zst",
    "zip",
];

#[derive(Default)]
struct State {
    image: Option<Image>,
    image_disk: Option<u32>,
    image_error: String,
    /// Counts choices, so a slow file cannot replace one picked after it.
    opening: u32,
    /// Every drive in the PC.
    drives: Vec<Drive>,
    /// The USB an image is written to.
    usb: Option<Drive>,
    /// The drive that is copied or saved.
    from: Option<Drive>,
    /// The new drive of a copy.
    to: Option<Drive>,
    /// Where a backup is saved.
    target: Option<Target>,
    /// The last backup that was finished. The next one gets another name.
    saved: Option<PathBuf>,
    /// The backup that is restored, and the drive it goes to.
    backup: Option<Found>,
    backup_error: String,
    restore: Option<Drive>,
    /// Only on the Ferro USB, which has no Windows to choose files with.
    places: Vec<Place>,
    found: Vec<Found>,
    /// The USB that becomes a Ferro USB.
    maker: Option<Drive>,
    job: Option<Arc<Requests>>,
}

impl State {
    /// The places a backup of the picked drive can go to, the ones that cannot be used last.
    fn listed_places(&self) -> Vec<(&Place, Vec<Issue>)> {
        let mut rows: Vec<_> =
            self.places
                .iter()
                .map(|place| {
                    let issues = self.from.as_ref().map(|from| {
                        drives::backup_place_issues(from, &place.disks, Some(&place.room))
                    });
                    (place, issues.unwrap_or_default())
                })
                .collect();
        rows.sort_by_key(|(_, issues)| blocked(issues));
        rows
    }

    fn target_issues(&self) -> Vec<Issue> {
        match (&self.from, &self.target) {
            (Some(from), Some(target)) => {
                drives::backup_place_issues(from, &target.disks, target.room.as_ref())
            }
            _ => Vec::new(),
        }
    }

    /// The drives in the list that is open, the ones that cannot be used last.
    fn listed(&self, listing: Listing) -> Vec<(&Drive, Vec<Issue>)> {
        let mut rows: Vec<_> = self
            .drives
            .iter()
            .filter(|drive| match listing {
                Listing::Image | Listing::Maker => is_usb(drive),
                Listing::From | Listing::To | Listing::Restore => true,
                Listing::Save | Listing::Backups => false,
            })
            .map(|drive| (drive, self.issues(listing, drive)))
            .collect();
        rows.sort_by_key(|(_, issues)| blocked(issues));
        rows
    }

    fn issues(&self, listing: Listing, drive: &Drive) -> Vec<Issue> {
        match listing {
            Listing::Image => drives::issues(drive, self.image.as_ref(), self.image_disk),
            Listing::From => drives::copy_from_issues(drive),
            Listing::To => drives::copy_to_issues(drive, self.from.as_ref()),
            Listing::Restore => {
                let backup = self.backup.as_ref();
                let disks = backup.map_or(&[][..], |backup| &backup.disks);
                drives::restore_to_issues(drive, backup.map(|b| &b.info), disks)
            }
            Listing::Maker => drives::ferro_usb_issues(drive),
            Listing::Save | Listing::Backups => Vec::new(),
        }
    }

    fn picked(&self, listing: Listing) -> Option<&Drive> {
        match listing {
            Listing::Image => self.usb.as_ref(),
            Listing::From => self.from.as_ref(),
            Listing::To => self.to.as_ref(),
            Listing::Restore => self.restore.as_ref(),
            Listing::Maker => self.maker.as_ref(),
            Listing::Save | Listing::Backups => None,
        }
    }

    /// The picked drive, if nothing speaks against using it.
    fn usable(&self, listing: Listing) -> Option<&Drive> {
        self.picked(listing)
            .filter(|drive| !blocked(&self.issues(listing, drive)))
    }

    /// Takes over a new list of drives. A drive that was unplugged is no longer picked.
    fn update(&mut self, found: Vec<Drive>) {
        let had_usb = self.drives.iter().any(is_usb);
        for picked in [
            &mut self.usb,
            &mut self.from,
            &mut self.to,
            &mut self.restore,
            &mut self.maker,
        ] {
            if let Some(old) = picked.take() {
                *picked = found.iter().find(|drive| drive.same_device(&old)).cloned();
            }
        }
        let mut usb = found.iter().filter(|drive| is_usb(drive));
        if let (false, Some(only), None) = (had_usb, usb.next(), usb.next()) {
            self.usb.get_or_insert_with(|| only.clone());
            self.maker.get_or_insert_with(|| only.clone());
        }
        // The same for a file on a drive that is gone.
        let there = |disks: &[u32]| disks.iter().all(|d| found.iter().any(|f| f.number == *d));
        self.target.take_if(|target| !there(&target.disks));
        self.backup.take_if(|backup| !there(&backup.disks));
        self.drives = found;
    }
}

fn is_usb(drive: &Drive) -> bool {
    drive.external() && !drive.system
}

fn blocked(issues: &[Issue]) -> bool {
    issues.iter().any(|issue| issue.blocking)
}

type Shared = Arc<Mutex<State>>;

fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn run() -> Result<(), slint::PlatformError> {
    let rescue = drives::rescue();
    let mut backend = slint::BackendSelector::new().with_winit_window_attributes_hook(|window| {
        window.with_title_background_color(Some(Color::from_rgb(10, 10, 10)))
    });
    if rescue {
        // The recovery system has no graphics driver.
        backend = backend.renderer_name("software".into());
    }
    backend.select()?;
    let ui = MainWindow::new()?;
    let state = Shared::default();
    if rescue {
        ui.set_rescue(true);
        ui.set_mode(Mode::Clone);
        ui.global::<Theme>().set_tilts(false);
        ui.window().set_fullscreen(true);
    }
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.global::<Theme>().set_motion(animations_on());
    ui.global::<Ink>()
        .on_torn(|width, height, rough, seed| ink::torn(width, height, rough, seed).into());
    ui.global::<Ink>()
        .on_stripes(|width, height| ink::stripes(width, height).into());
    ui.set_style(saved_style());
    ui.on_style_picked(save_style);

    ui.on_choose_image({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            let (ui, state) = (ui.clone(), state.clone());
            thread::spawn(move || {
                let file = rfd::FileDialog::new()
                    .set_title("Choose an image")
                    .add_filter("Disk images", &FILTER)
                    .add_filter("All files", &["*"])
                    .pick_file();
                if let Some(path) = file {
                    open_image(ui, state, path);
                }
            });
        }
    });
    ui.on_choose_backup({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            let (ui, state) = (ui.clone(), state.clone());
            thread::spawn(move || {
                let file = rfd::FileDialog::new()
                    .set_title("Choose a backup")
                    .add_filter("Ferro backups", &[cloner::BACKUP])
                    .pick_file();
                if let Some(path) = file {
                    open_backup(ui, state, path);
                }
            });
        }
    });
    ui.on_choose_place({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            let drive = lock(&state)
                .from
                .as_ref()
                .map_or("Drive".into(), |from| name(from).to_owned());
            let (ui, state) = (ui.clone(), state.clone());
            thread::spawn(move || {
                let file = rfd::FileDialog::new()
                    .set_title("Save the backup on another drive")
                    .add_filter("Ferro backups", &[cloner::BACKUP])
                    .set_file_name(backups::name_for(&drive))
                    .save_file();
                let Some(path) = file else { return };
                let target = Target::new(backups::with_end(path));
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    let mut state = lock(&state);
                    if state.job.is_none() {
                        state.target = Some(target);
                        show(&ui, &state);
                    }
                });
            });
        }
    });
    ui.window().on_winit_window_event({
        let (ui, state) = (ui.as_weak(), state.clone());
        move |_, event| {
            let Some(window) = ui.upgrade() else {
                return EventResult::Propagate;
            };
            match event {
                _ if window.get_rescue() => {}
                winit::event::WindowEvent::HoveredFile(_) => window.set_dropping(true),
                winit::event::WindowEvent::HoveredFileCancelled => window.set_dropping(false),
                winit::event::WindowEvent::DroppedFile(path) => {
                    window.set_dropping(false);
                    if window.get_page() == Page::Select {
                        let (ui, state, path) = (ui.clone(), state.clone(), path.clone());
                        if backups::is_backup(&path) {
                            window.set_mode(Mode::Restore);
                            thread::spawn(move || open_backup(ui, state, path));
                        } else {
                            window.set_mode(Mode::Image);
                            thread::spawn(move || open_image(ui, state, path));
                        }
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        }
    });
    ui.on_mode_picked({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            if let Some(ui) = ui.upgrade() {
                show(&ui, &lock(&state));
            }
        }
    });
    ui.on_list_opened({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            if let Some(ui) = ui.upgrade() {
                show(&ui, &lock(&state));
                if ui.get_listing() == Listing::Backups && !ui.get_searching() {
                    search(&ui, &state);
                }
            }
        }
    });
    ui.on_select_drive({
        let (ui, state) = (ui.as_weak(), state.clone());
        move |index| {
            if let Some(ui) = ui.upgrade() {
                pick(&ui, &mut lock(&state), index as usize);
            }
        }
    });
    ui.on_flash({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            if let Some(ui) = ui.upgrade() {
                match ui.get_mode() {
                    Mode::Image => write(&ui, &state),
                    Mode::Clone => copy(&ui, &state),
                    Mode::Backup => save(&ui, &state),
                    Mode::Restore => restore(&ui, &state),
                }
            }
        }
    });
    ui.on_make_usb({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            let Some(ui) = ui.upgrade() else { return };
            let drive = lock(&state).usable(Listing::Maker).map(Into::into);
            if let Some(drive) = drive {
                ui.set_maker_error("".into());
                start(&ui, &state, Task::FerroUsb { drive });
            }
        }
    });
    ui.on_is_key(|text| key(&text).is_some());
    ui.on_unlock({
        let (ui, state) = (ui.as_weak(), state.clone());
        move |text| {
            if let (Some(ui), Some(key)) = (ui.upgrade(), key(&text)) {
                unlock(&ui, &state, key);
            }
        }
    });
    ui.on_turn_off(move || {
        let done = if rescue {
            tool("wpeutil.exe").arg("shutdown").spawn()
        } else {
            tool("shutdown.exe").args(["/s", "/t", "0"]).spawn()
        };
        drop(done);
    });
    ui.on_restart(|| {
        if tool("wpeutil.exe").arg("reboot").spawn().is_err() {
            // The recovery system also restarts the PC when Ferro ends.
            let _ = slint::quit_event_loop();
        }
    });
    ui.on_load_drivers({
        let ui = ui.as_weak();
        move || {
            if let Some(ui) = ui.upgrade() {
                add_drivers(&ui);
            }
        }
    });
    ui.on_open_log(|| {
        if let Some(file) = log::file() {
            if !file.is_file() {
                log::write(&["nothing was done yet".into()]);
            }
            drop(tool("notepad.exe").arg(file).spawn());
        }
    });
    ui.on_cancel({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            if let Some(job) = &lock(&state).job {
                job.cancel.store(true, Ordering::Relaxed);
                if let Some(ui) = ui.upgrade() {
                    ui.set_cancelling(true);
                    ui.set_close_blocked(false);
                }
            }
        }
    });
    ui.on_skip_verify({
        let state = state.clone();
        move || {
            if let Some(job) = &lock(&state).job {
                job.skip_verify.store(true, Ordering::Relaxed);
            }
        }
    });
    ui.window().on_close_requested({
        let (ui, state) = (ui.as_weak(), state.clone());
        move || {
            if lock(&state).job.is_none() {
                // The PC would restart. There is a button for that.
                return if rescue {
                    CloseRequestResponse::KeepWindowShown
                } else {
                    CloseRequestResponse::HideWindow
                };
            }
            if let Some(ui) = ui.upgrade() {
                ui.set_close_blocked(true);
            }
            CloseRequestResponse::KeepWindowShown
        }
    });

    watch_drives(ui.as_weak(), state, rescue);
    if rescue {
        add_drivers(&ui);
    }
    ui.run()
}

/// The names are also used in the saved file, so they must stay the same.
const STYLES: [(Style, &str); 4] = [
    (Style::Tape, "tape"),
    (Style::Sentence, "sentence"),
    (Style::Words, "words"),
    (Style::Stamp, "stamp"),
];

fn style_file(app: &str) -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("APPDATA")?)
            .join(app)
            .join("theme.txt"),
    )
}

fn saved_style() -> Style {
    // The app was called FerroFlash up to 0.7.0.
    let saved = ["Ferro", "FerroFlash"]
        .iter()
        .find_map(|app| fs::read_to_string(style_file(app)?).ok())
        .unwrap_or_default();
    STYLES
        .iter()
        .find(|(_, name)| *name == saved.trim())
        .map_or(Style::Tape, |(style, _)| *style)
}

/// The theme still changes when it cannot be saved. It is only forgotten when the app closes.
fn save_style(style: Style) {
    let (Some(file), Some((_, name))) = (
        style_file("Ferro"),
        STYLES.iter().find(|(s, _)| *s == style),
    ) else {
        return;
    };
    if let Some(folder) = file.parent() {
        let _ = fs::create_dir_all(folder);
    }
    let _ = fs::write(file, name);
}

fn watch_drives(ui: Weak<MainWindow>, state: Shared, rescue: bool) {
    thread::spawn(move || {
        loop {
            if lock(&state).job.is_none() {
                let found = drives::list();
                let places = if rescue {
                    backups::places()
                } else {
                    Vec::new()
                };
                let is_hidden = rescue && drives::is_driver_missing();
                let on_battery = on_battery();
                let state = state.clone();
                let sent = ui.upgrade_in_event_loop(move |ui| {
                    let mut state = lock(&state);
                    if state.job.is_some() {
                        return;
                    }
                    state.update(found);
                    state.places = places;
                    ui.set_scanned(true);
                    ui.set_drives_hidden(is_hidden);
                    ui.set_on_battery(on_battery);
                    show(&ui, &state);
                });
                if sent.is_err() {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(1500));
        }
    });
}

/// Loads the drivers that were put on the Ferro USB.
fn add_drivers(ui: &MainWindow) {
    if ui.get_loading() {
        return;
    }
    ui.set_loading(true);
    ui.set_driver_note("".into());
    let ui = ui.as_weak();
    thread::spawn(move || {
        let (found, loaded) = load_drivers();
        if found > 0 {
            log::write(&[format!("{loaded} of {found} drivers on the USB were loaded")]);
        }
        let note = match (found, loaded) {
            (0, _) => "no drivers are on the USB yet.".into(),
            (_, 0) => "none of the drivers fit this PC.".into(),
            _ => format!("loaded {loaded} of {found}. look at the list again."),
        };
        let _ = ui.upgrade_in_event_loop(move |ui| {
            ui.set_loading(false);
            ui.set_driver_note(note.into());
        });
    });
}

/// True for a laptop without its charger.
fn on_battery() -> bool {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: the structure outlives the call.
    unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.ACLineStatus == 0
}

/// True if this PC was started the new way.
fn has_uefi() -> bool {
    let mut kind = Default::default();
    // SAFETY: the number outlives the call.
    unsafe { GetFirmwareType(&mut kind) }.is_ok() && kind == FirmwareTypeUefi
}

/// Runs on its own thread, because a file on a slow disk can take a while to open.
fn open_image(ui: Weak<MainWindow>, state: Shared, path: PathBuf) {
    let turn = {
        let mut state = lock(&state);
        state.opening += 1;
        state.opening
    };
    let path = backups::reachable(path);
    let result = Image::open(&path);
    let disk = drives::disk_of_path(&path);
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let mut state = lock(&state);
        if state.opening != turn || state.job.is_some() {
            return;
        }
        match result {
            Ok(image) => {
                state.image_error.clear();
                state.image = Some(image);
                state.image_disk = disk;
            }
            Err(error) => {
                state.image_error = error.to_string();
                state.image = None;
                state.image_disk = None;
            }
        }
        show(&ui, &state);
    });
}

/// The same for a backup.
fn open_backup(ui: Weak<MainWindow>, state: Shared, path: PathBuf) {
    let turn = {
        let mut state = lock(&state);
        state.opening += 1;
        state.opening
    };
    let result = Found::open(&path);
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let mut state = lock(&state);
        if state.opening != turn || state.job.is_some() {
            return;
        }
        state.backup_error = match &result {
            Ok(_) => String::new(),
            Err(error) => plain(&error.to_string()).to_owned(),
        };
        state.backup = result.ok();
        ui.set_new_way(has_uefi());
        show(&ui, &state);
    });
}

/// Looks for backups on all drives, which can take a while.
fn search(ui: &MainWindow, state: &Shared) {
    ui.set_searching(true);
    let (ui, state) = (ui.as_weak(), state.clone());
    thread::spawn(move || {
        let found = backups::find();
        let _ = ui.upgrade_in_event_loop(move |ui| {
            let mut state = lock(&state);
            state.found = found;
            ui.set_searching(false);
            show(&ui, &state);
        });
    });
}

fn place_rows(state: &State) -> Vec<DriveRow> {
    let rows = state.listed_places().into_iter();
    rows.map(|(place, issues)| {
        let on = |drive: &&Drive| place.disks.contains(&drive.number);
        let drive = state.drives.iter().find(on).map_or("Drive", name);
        let label = place.room.label.as_str();
        DriveRow {
            badge: letter_of(&place.root).into(),
            name: if label.is_empty() { drive } else { label }.into(),
            detail: format!("{} free", bytes(place.room.free)).into(),
            note: issues
                .first()
                .map_or_else(|| format!("On {drive}"), |i| i.message.clone())
                .into(),
            blocked: blocked(&issues),
            selected: state
                .target
                .as_ref()
                .is_some_and(|target| target.path.starts_with(&place.root)),
        }
    })
    .collect()
}

fn backup_rows(state: &State) -> Vec<DriveRow> {
    let rows = state.found.iter();
    rows.map(|found| {
        let [.., hour, minute] = found.info.made;
        let picked = state.backup.as_ref();
        DriveRow {
            badge: letter_of(&found.path.to_string_lossy()).into(),
            name: plain_name(&found.info.name).into(),
            detail: bytes(found.info.used).into(),
            note: format!(
                "Made {} {hour:02}:{minute:02}",
                backups::day(&found.info.made)
            )
            .into(),
            blocked: false,
            selected: picked.is_some_and(|picked| picked.path == found.path),
        }
    })
    .collect()
}

/// The drive letter a path starts with, or a line if it has none.
fn letter_of(path: &str) -> &str {
    match path.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => &path[..2],
        _ => "–",
    }
}

fn show(ui: &MainWindow, state: &State) {
    let listing = ui.get_listing();
    show_drives(
        ui,
        match listing {
            Listing::Save => place_rows(state),
            Listing::Backups => backup_rows(state),
            _ => drive_rows(state, listing),
        },
    );
    match ui.get_mode() {
        Mode::Image => show_image(ui, state),
        Mode::Clone => show_copy(ui, state),
        Mode::Backup => show_backup(ui, state),
        Mode::Restore => show_restore(ui, state),
    }

    let maker = state.maker.as_ref();
    ui.set_maker_name(
        maker
            .map_or(String::new(), |d| format!("{} {}", name(d), letter(d)))
            .trim()
            .into(),
    );
    let note = maker.and_then(|drive| state.issues(Listing::Maker, drive).into_iter().next());
    ui.set_maker_note(note.map_or(String::new(), |issue| issue.message).into());
    ui.set_maker_ready(state.usable(Listing::Maker).is_some());
}

fn drive_rows(state: &State, listing: Listing) -> Vec<DriveRow> {
    let rows = state.listed(listing);
    let picked = state.picked(listing);
    let rows = rows.iter().map(|(drive, issues)| DriveRow {
        badge: badge(drive)
            .unwrap_or(if drive.contents.partitions == 0 {
                "new"
            } else {
                "–"
            })
            .into(),
        name: name(drive).into(),
        detail: detail(drive).into(),
        note: issues
            .first()
            .map_or_else(|| holds(drive, listing), |i| i.message.clone())
            .into(),
        blocked: blocked(issues),
        selected: picked.is_some_and(|picked| picked.same_device(drive)),
    });
    rows.collect()
}

fn show_image(ui: &MainWindow, state: &State) {
    if let Some(image) = &state.image {
        ui.set_image_name(image.name().into());
        ui.set_image_short(short(&image.name()).into());
        ui.set_image_detail(
            match image.size.exact() {
                Some(size) if size != image.file_size => {
                    format!(
                        "{} packed, {} unpacked",
                        bytes(image.file_size),
                        bytes(size)
                    )
                }
                Some(size) => bytes(size),
                None => format!("{} packed", bytes(image.file_size)),
            }
            .into(),
        );
        ui.set_image_warning(
            if image.windows {
                "Windows image. It may not start a PC"
            } else if !image.bootable {
                "It may not start a PC"
            } else {
                ""
            }
            .into(),
        );
    } else {
        ui.set_image_name("".into());
        ui.set_image_detail("".into());
        ui.set_image_warning("".into());
    }
    ui.set_image_error(state.image_error.as_str().into());
    ui.set_target_holds("".into());
    ui.set_can_pick(state.drives.iter().any(is_usb));
    show_target(ui, state, Listing::Image);
    ui.set_ready(state.image.is_some() && state.usable(Listing::Image).is_some());
}

/// The drive that is copied or saved.
fn show_from(ui: &MainWindow, state: &State) {
    if let Some(from) = &state.from {
        let used = format!("{} used of {}", bytes(from.contents.used), bytes(from.size));
        ui.set_image_name(name(from).into());
        ui.set_image_short(
            format!("{} {}", brief(name(from)), letter(from))
                .trim()
                .into(),
        );
        ui.set_image_detail(used.into());
    } else {
        ui.set_image_name("".into());
        ui.set_image_detail("".into());
    }
    ui.set_image_warning("".into());
    ui.set_image_error("".into());
}

/// True if the picked drive can be read.
fn from_is_open(state: &State) -> bool {
    state
        .usable(Listing::From)
        .is_some_and(|from| from.contents.locked.is_none())
}

fn show_copy(ui: &MainWindow, state: &State) {
    show_from(ui, state);
    show_new(ui, state, Listing::To);
    ui.set_ready(from_is_open(state) && state.usable(Listing::To).is_some());
    let from = state.from.as_ref();
    ui.set_can_convert(from.is_some_and(|from| from.contents.convertible));
    if state.from.is_none() && ui.get_page() == Page::Confirm {
        ui.set_page(Page::Select);
    }
}

fn show_backup(ui: &MainWindow, state: &State) {
    show_from(ui, state);
    ui.set_can_pick(state.from.is_some());
    let issues = state.target_issues();
    if let Some(target) = &state.target {
        let file = target.path.file_stem().unwrap_or_default();
        let free = target.room.as_ref().map(|room| room.free);
        let note = issues.first().map_or("", |issue| &issue.message);
        ui.set_drive_note(note.into());
        ui.set_drive_name(short_backup(&file.to_string_lossy()).into());
        ui.set_drive_badge(
            match letter_of(&target.path.to_string_lossy()) {
                "–" => "",
                letter => letter,
            }
            .into(),
        );
        ui.set_drive_size(
            free.map_or(String::new(), |free| format!("{} free", bytes(free)))
                .into(),
        );
    } else {
        ui.set_drive_note("".into());
        ui.set_drive_name("".into());
    }
    ui.set_ready(from_is_open(state) && state.target.is_some() && !blocked(&issues));
}

fn show_restore(ui: &MainWindow, state: &State) {
    if let Some(Found { info, .. }) = &state.backup {
        let drive = plain_name(&info.name);
        ui.set_image_name(drive.into());
        ui.set_image_short(brief(drive).into());
        ui.set_image_detail(format!("{}, {}", bytes(info.used), backups::day(&info.made)).into());
    } else {
        ui.set_image_name("".into());
        ui.set_image_detail("".into());
    }
    let needs_usb = state.backup.is_some() && state.restore.is_none() && !ui.get_rescue();
    ui.set_image_warning(
        if needs_usb {
            "to restore your Windows drive, start the PC with a Ferro USB."
        } else {
            ""
        }
        .into(),
    );
    ui.set_image_error(state.backup_error.as_str().into());
    show_new(ui, state, Listing::Restore);
    ui.set_ready(state.backup.is_some() && state.usable(Listing::Restore).is_some());
    let backup = state.backup.as_ref();
    ui.set_can_convert(backup.is_some_and(|backup| backup.info.convertible));
    if state.backup.is_none() && ui.get_page() == Page::Confirm {
        ui.set_page(Page::Select);
    }
}

/// The drive a copy or a backup is written to.
fn show_new(ui: &MainWindow, state: &State, listing: Listing) {
    let holds = state
        .picked(listing)
        .map_or(String::new(), |to| match &to.contents {
            contents if contents.partitions == 0 => "Windows sees nothing on it.".into(),
            contents if contents.windows => {
                format!("it holds Windows and {}.", bytes(contents.used))
            }
            contents => format!("it holds {} now.", bytes(contents.used)),
        });
    ui.set_target_holds(holds.into());
    ui.set_can_pick(
        state
            .listed(listing)
            .iter()
            .any(|(_, issues)| !blocked(issues)),
    );
    show_target(ui, state, listing);
}

/// The drive that will be erased.
fn show_target(ui: &MainWindow, state: &State, listing: Listing) {
    if let Some(drive) = state.picked(listing) {
        let note = state.issues(listing, drive).into_iter().next();
        ui.set_drive_note(note.map_or(String::new(), |issue| issue.message).into());
        ui.set_drive_name(
            if listing == Listing::Image {
                name(drive).into()
            } else {
                brief(name(drive))
            }
            .into(),
        );
        ui.set_drive_badge(
            if listing == Listing::Image {
                badge(drive).unwrap_or("USB")
            } else {
                letter(drive)
            }
            .into(),
        );
        ui.set_drive_size(bytes(drive.size).into());
    } else {
        ui.set_drive_note("".into());
        ui.set_drive_name("".into());
        if ui.get_page() == Page::Confirm {
            // The drive was unplugged while the question was open.
            ui.set_page(Page::Select);
        }
    }
}

/// A click on a drive in the list.
fn pick(ui: &MainWindow, state: &mut State, index: usize) {
    let listing = ui.get_listing();
    if matches!(listing, Listing::Save | Listing::Backups) {
        return pick_file(ui, state, listing, index);
    }
    let Some(drive) = state
        .listed(listing)
        .get(index)
        .map(|(drive, _)| (*drive).clone())
    else {
        return;
    };
    let mut page = Page::Select;
    match listing {
        Listing::Image => state.usb = Some(drive),
        Listing::To => state.to = Some(drive),
        Listing::Restore => state.restore = Some(drive),
        Listing::Save | Listing::Backups => {}
        Listing::Maker => {
            state.maker = Some(drive);
            page = Page::Make;
        }
        Listing::From => {
            if drive.contents.locked.is_some() {
                ui.set_locked_name(
                    format!("{} {}", brief(name(&drive)), letter(&drive))
                        .trim()
                        .into(),
                );
                ui.set_unlock_error("".into());
                page = Page::Locked;
            }
            if state.to.as_ref().is_some_and(|to| to.same_device(&drive)) {
                state.to = None;
            }
            if !state
                .from
                .as_ref()
                .is_some_and(|old| old.same_device(&drive))
            {
                // The file has the name of the other drive.
                state.target = None;
                ui.set_new_way(has_uefi());
            }
            state.from = Some(drive);
        }
    }
    show(ui, state);
    ui.set_page(page);
}

/// A click on a place or a backup in a list of the Ferro USB.
fn pick_file(ui: &MainWindow, state: &mut State, listing: Listing, index: usize) {
    if listing == Listing::Backups {
        let Some(backup) = state.found.get(index).cloned() else {
            return;
        };
        state.backup = Some(backup);
        state.backup_error.clear();
        ui.set_new_way(has_uefi());
    } else {
        let drive = state.from.as_ref().map_or("Drive", name);
        let Some(target) = state.listed_places().get(index).map(|(place, _)| Target {
            path: backups::path_in(place, drive),
            disks: place.disks.clone(),
            room: Some(place.room.clone()),
        }) else {
            return;
        };
        state.target = Some(target);
    }
    show(ui, state);
    ui.set_page(Page::Select);
}

/// A recovery key is 48 digits. People type it with or without the lines between them.
fn key(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
    if digits.len() != 48 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let groups: Vec<&str> = (0..8).map(|i| &digits[i * 6..i * 6 + 6]).collect();
    Some(groups.join("-"))
}

fn unlock(ui: &MainWindow, state: &Shared, key: String) {
    let Some(drive) = lock(state).from.clone() else {
        return;
    };
    let Some(device) = drive.contents.locked.clone() else {
        return;
    };
    ui.set_unlocking(true);
    ui.set_unlock_error("".into());
    let (ui, state) = (ui.as_weak(), state.clone());
    thread::spawn(move || {
        let volume = drives::volume::list()
            .into_iter()
            .find(|v| v.device == device);
        let letter = volume.and_then(|v| v.mounts.into_iter().find(|m| m.len() == 3));
        let place = letter.map_or(format!(r"{device}\"), |m| m[..2].to_owned());
        let done = tool("manage-bde.exe")
            .args(["-unlock", &place, "-RecoveryPassword", &key])
            .output();
        let error = match done {
            Ok(done) if done.status.success() => "",
            Ok(_) => "that key does not open this drive.",
            Err(_) => "this recovery system cannot unlock drives.",
        };
        let found = drives::list();
        let _ = ui.upgrade_in_event_loop(move |ui| {
            let mut state = lock(&state);
            state.update(found);
            ui.set_unlocking(false);
            ui.set_unlock_error(error.into());
            // One drive can have more than one locked part.
            let locked = state
                .from
                .as_ref()
                .is_some_and(|from| from.contents.locked.is_some());
            if error.is_empty() && locked {
                ui.set_unlock_error("one part is open. another part has its own key.".into());
            }
            show(&ui, &state);
            if !locked && ui.get_page() == Page::Locked {
                ui.set_page(Page::Select);
            }
        });
    });
}

fn name(drive: &Drive) -> &str {
    plain_name(&drive.name)
}

/// Some drives say how they are connected before they say their name.
fn plain_name(name: &str) -> &str {
    ["NVMe ", "ATA "]
        .iter()
        .find_map(|word| name.strip_prefix(word))
        .unwrap_or(name)
}

/// The first words of a long drive name.
fn brief(name: &str) -> String {
    const MOST: usize = 16;
    if name.chars().count() <= MOST {
        return name.into();
    }
    let start: String = name.chars().take(MOST + 1).collect();
    match start.rfind(' ') {
        Some(end) if end >= 8 => start[..end].into(),
        _ => name.chars().take(MOST - 1).chain(['…']).collect(),
    }
}

/// What to say about a drive in the list when nothing is wrong with it.
fn holds(drive: &Drive, listing: Listing) -> String {
    let used = bytes(drive.contents.used);
    match listing {
        Listing::Image | Listing::Maker => String::new(),
        _ if drive.contents.partitions == 0 => "Windows sees nothing on it".into(),
        Listing::From => format!("Files only, {used} used"),
        _ if drive.contents.windows => format!("Windows is on it, {used} used"),
        _ => format!("{used} used"),
    }
}

/// Keeps both ends of a long file name, since the version is at the start and the type at the end.
fn short(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    if letters.len() <= 19 {
        return name.into();
    }
    let start: String = letters[..9].iter().collect();
    let end: String = letters[letters.len() - 9..].iter().collect();
    format!("{start}…{end}")
}

/// The same for a backup, which has its day at the end.
fn short_backup(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    if letters.len() <= 19 {
        return name.into();
    }
    let start: String = letters[..8].iter().collect();
    let end: String = letters[letters.len() - 10..].iter().collect();
    format!("{}…{}", start.trim_end(), end.trim_start())
}

/// Changes only what is different. The drives are checked all the time, and replacing the
/// whole list would make it blink.
fn show_drives(ui: &MainWindow, rows: Vec<DriveRow>) {
    let model = ui.get_drives();
    let Some(shown) = model.as_any().downcast_ref::<VecModel<DriveRow>>() else {
        ui.set_drives(ModelRc::new(VecModel::from(rows)));
        return;
    };
    while shown.row_count() > rows.len() {
        shown.remove(shown.row_count() - 1);
    }
    for (index, row) in rows.into_iter().enumerate() {
        match shown.row_data(index) {
            Some(old) if old == row => {}
            Some(_) => shown.set_row_data(index, row),
            None => shown.push(row),
        }
    }
}

/// The drive letter, which is how people know their drive in Windows.
fn letter(drive: &Drive) -> &str {
    let letters = drive.mounts.iter().map(|m| m.trim_end_matches('\\'));
    letters.filter(|m| m.len() == 2).next().unwrap_or("")
}

/// The letter, or what else to call a drive that has none.
fn badge(drive: &Drive) -> Option<&str> {
    match letter(drive) {
        "" => is_usb(drive).then_some("USB"),
        letter => Some(letter),
    }
}

fn detail(drive: &Drive) -> String {
    let others: Vec<&str> = drive
        .mounts
        .iter()
        .skip(1)
        .map(|m| m.trim_end_matches('\\'))
        .collect();
    if others.is_empty() {
        bytes(drive.size)
    } else {
        format!("{}, also {}", bytes(drive.size), others.join(" "))
    }
}

fn animations_on() -> bool {
    let mut on = windows::core::BOOL(1);
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    asked.is_err() || on.as_bool()
}

fn write(ui: &MainWindow, state: &Shared) {
    let current = lock(state);
    let (Some(image), Some(drive)) = (&current.image, current.usable(Listing::Image)) else {
        return;
    };
    let (path, drive) = (text_of(&image.path), drive.into());
    drop(current);
    match path {
        Some(path) => start(ui, state, Task::Image { path, drive }),
        None => {
            lock(state).image_error = UNUSUAL_NAME.into();
            show(ui, &lock(state));
            ui.set_page(Page::Select);
        }
    }
}

fn copy(ui: &MainWindow, state: &Shared) {
    let current = lock(state);
    let (Some(from), Some(to)) = (current.usable(Listing::From), current.usable(Listing::To))
    else {
        return;
    };
    let task = Task::Clone {
        from: from.into(),
        to: to.into(),
        uefi: from.contents.convertible && ui.get_new_way(),
    };
    drop(current);
    start(ui, state, task);
}

fn save(ui: &MainWindow, state: &Shared) {
    let mut current = lock(state);
    let saved = current.saved.take();
    if let Some(target) = &mut current.target {
        if saved.as_ref() == Some(&target.path) {
            target.path = backups::free(&target.path);
            show(ui, &current);
        }
    }
    let (true, Some(from), Some(target)) = (
        from_is_open(&current) && !blocked(&current.target_issues()),
        &current.from,
        &current.target,
    ) else {
        return;
    };
    let (from, file) = (from.into(), text_of(&target.path));
    drop(current);
    match file {
        Some(file) => start(ui, state, Task::Backup { from, file }),
        None => {
            // Asks for another name.
            lock(state).target = None;
            show(ui, &lock(state));
        }
    }
}

fn restore(ui: &MainWindow, state: &Shared) {
    let current = lock(state);
    let (Some(backup), Some(to)) = (&current.backup, current.usable(Listing::Restore)) else {
        return;
    };
    let (file, to) = (text_of(&backup.path), to.into());
    let uefi = backup.info.convertible && ui.get_new_way();
    drop(current);
    match file {
        Some(file) => start(ui, state, Task::Restore { file, to, uefi }),
        None => {
            lock(state).backup_error = UNUSUAL_NAME.into();
            show(ui, &lock(state));
            ui.set_page(Page::Select);
        }
    }
}

const UNUSUAL_NAME: &str = "Rename this file using ordinary letters and try again";

/// The helper gets the path as text, which is not possible for a few very unusual names.
fn text_of(path: &Path) -> Option<String> {
    path.to_str().map(str::to_owned)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image,
    Clone,
    Backup,
    Restore,
    Maker,
}

fn start(window: &MainWindow, state: &Shared, task: Task) {
    let requests = Arc::new(Requests::default());
    {
        let mut current = lock(state);
        if current.job.is_some() {
            return;
        }
        current.job = Some(requests.clone());
        log::started(&task, &current.drives);
    }
    let kind = match task {
        Task::Image { .. } => Kind::Image,
        Task::Clone { .. } => Kind::Clone,
        Task::Backup { .. } => Kind::Backup,
        Task::Restore { .. } => Kind::Restore,
        Task::FerroUsb { .. } => Kind::Maker,
    };
    if window.get_rescue() {
        window.set_stage("preparing".into());
        window.set_stage_note("looking at the drives".into());
    } else {
        window.set_stage("click Yes in Windows".into());
        window.set_stage_note(
            if kind == Kind::Backup {
                "it needs your OK"
            } else {
                "it asks before erasing"
            }
            .into(),
        );
    }
    window.set_percent("".into());
    window.set_pace("".into());
    window.set_written(0.0);
    window.set_checked(0.0);
    window.set_verifying(false);
    window.set_cancelling(false);
    window.set_close_blocked(false);
    window.set_page(if kind == Kind::Maker {
        Page::Making
    } else {
        Page::Flashing
    });

    let (ui, state) = (window.as_weak(), state.clone());
    thread::spawn(move || {
        let mut phase = (Stage::Preparing, Instant::now());
        let result = elevate::run(task, &requests, |report| {
            let Report::Progress {
                stage,
                fraction,
                ref notes,
                ..
            } = *report
            else {
                return;
            };
            log::write(notes);
            if stage != phase.0 {
                phase = (stage, Instant::now());
            }
            let elapsed = phase.1.elapsed();
            let _ = ui.upgrade_in_event_loop(move |ui| match kind {
                Kind::Maker => making(&ui, stage, fraction),
                _ => progress(&ui, kind, stage, fraction, elapsed),
            });
        });
        match &result {
            Ok(report) => log::ended(report),
            Err(Failure::Declined) => log::write(&["Windows was not allowed to do it".into()]),
            Err(Failure::Broken(message)) => log::write(&[format!("stopped: {message}")]),
        }
        let _ = ui.upgrade_in_event_loop(move |ui| {
            {
                let mut state = lock(&state);
                state.job = None;
                if matches!(result, Ok(Report::Saved { .. })) {
                    state.saved = state.target.as_ref().map(|target| target.path.clone());
                }
            }
            ui.set_close_blocked(false);
            finish(&ui, kind, result);
        });
    });
}

fn finish(ui: &MainWindow, kind: Kind, result: Result<Report, Failure>) {
    let failed = match kind {
        Kind::Image => "writing failed",
        Kind::Clone => "copying failed",
        Kind::Backup => "saving failed",
        Kind::Restore => "restoring failed",
        Kind::Maker => "",
    };
    let file;
    let (page, title, text, note) = match result {
        Ok(Report::Flashed { verified, ejected }) => (
            Page::Done,
            "done",
            if ejected {
                "you can unplug it"
            } else {
                "eject it in Windows"
            },
            if verified {
                "every byte checked"
            } else {
                "not checked"
            }
            .into(),
        ),
        Ok(Report::Cloned {
            verified,
            damaged,
            skipped,
            starts,
            opened,
        }) => (
            note_page(ui, notes(kind, damaged, skipped, starts, opened)),
            "done",
            match (kind, starts) {
                (Kind::Restore, Some(_)) if ui.get_rescue() => "restart the PC",
                (_, Some(_)) => "now swap the drives",
                (Kind::Restore, None) => "the drive is ready",
                (_, None) => "the new drive is ready",
            },
            checked(verified, damaged + skipped).into(),
        ),
        Ok(Report::Saved {
            size,
            verified,
            damaged,
            opened,
        }) => {
            file = format!("saved, {}", bytes(size));
            (
                note_page(ui, notes(kind, damaged, 0, None, opened)),
                "done",
                file.as_str(),
                checked(verified, damaged).into(),
            )
        }
        Ok(Report::Made {
            unplug,
            has_drivers,
            starts_old,
        }) => {
            ui.set_made_note(
                if !has_drivers {
                    "a storage driver of this PC could not be added. Ferro may not see every drive."
                } else if !unplug {
                    "eject it in Windows before you unplug it."
                } else if !starts_old {
                    "it starts PCs with UEFI. those are nearly all PCs made since 2012."
                } else {
                    "the key is different on some PCs. it often shows for a moment when the PC turns on."
                }
                .into(),
            );
            ui.set_page(Page::Made);
            return;
        }
        Ok(Report::Failed {
            message,
            cancelled,
            erased,
        }) => (
            Page::Failed,
            if cancelled { "cancelled" } else { failed },
            "try again",
            after(kind, (!cancelled).then_some(plain(&message)), erased),
        ),
        Err(Failure::Declined) => (
            Page::Failed,
            "permission needed",
            "try again",
            if kind == Kind::Backup {
                "Windows only lets administrators read a whole drive. Nothing was saved."
            } else {
                "Windows only lets administrators write to a whole drive. Nothing was changed."
            }
            .into(),
        ),
        Err(Failure::Broken(message)) => (
            Page::Failed,
            failed,
            "try again",
            if kind == Kind::Backup {
                format!("{}. No backup was saved.", plain(&message))
            } else {
                format!(
                    "{}. The {} may have been erased.",
                    plain(&message),
                    target(kind)
                )
            },
        ),
        Ok(Report::Progress { .. }) => return,
    };
    if kind == Kind::Maker {
        ui.set_maker_error(note.into());
        ui.set_page(Page::Make);
        return;
    }
    ui.set_result_title(title.into());
    ui.set_result_text(text.into());
    ui.set_result_note(note.into());
    ui.set_page(page);
}

/// Things to know come first, on a page of their own.
fn note_page(ui: &MainWindow, notes: Vec<slint::SharedString>) -> Page {
    let page = if notes.is_empty() {
        Page::Done
    } else {
        Page::Notes
    };
    ui.set_notes(ModelRc::new(VecModel::from(notes)));
    page
}

fn checked(verified: bool, missing: u64) -> &'static str {
    match (verified, missing) {
        (false, _) => "not checked",
        (true, 0) => "every byte checked",
        (true, _) => "the rest was checked",
    }
}

fn target(kind: Kind) -> &'static str {
    match kind {
        Kind::Image | Kind::Backup | Kind::Restore => "drive",
        Kind::Clone => "new drive",
        Kind::Maker => "USB",
    }
}

/// What state the drive is in after a job that did not finish.
fn after(kind: Kind, problem: Option<&str>, erased: bool) -> String {
    let drive = target(kind);
    match (problem, erased) {
        (None, _) if kind == Kind::Backup => "No backup was saved. The drive was only read.".into(),
        (Some(problem), _) if kind == Kind::Backup => format!("{problem}. No backup was saved."),
        (None, true) if kind == Kind::Restore => {
            "The drive is empty now. The backup is still there.".into()
        }
        (None, true) if kind == Kind::Clone => {
            "The new drive is empty now. The old one was only read.".into()
        }
        (None, true) => {
            format!("The {drive} is empty now. Write it again or format it in Windows.")
        }
        (None, false) => format!("Nothing on the {drive} was changed."),
        (Some(problem), true) => format!("{problem}. The {drive} has been erased."),
        (Some(problem), false) => format!("{problem}. Nothing on the {drive} was changed."),
    }
}

/// What the user must know about a job that did not go perfectly.
fn notes(
    kind: Kind,
    damaged: u64,
    skipped: u64,
    starts: Option<Start>,
    opened: bool,
) -> Vec<slint::SharedString> {
    let mut notes = Vec::new();
    if damaged > 0 {
        let what = match kind {
            Kind::Backup => "the drive could not be read",
            Kind::Restore => "the backup is damaged",
            _ => "the old drive could not be read",
        };
        notes.push(format!(
            "{} of {what}. some files may be broken.",
            bytes(damaged)
        ));
    }
    if skipped > 0 {
        let files = if skipped == 1 {
            "1 file".into()
        } else {
            format!("{skipped} files")
        };
        notes.push(format!("{files} could not be copied."));
    }
    if starts == Some(Start::Elsewhere) {
        notes.push(
            "another drive of this PC starts this Windows. keep that drive in the PC.".into(),
        );
    }
    let perfect = damaged + skipped == 0 && starts != Some(Start::Unsure);
    if starts == Some(Start::Unsure) {
        notes.push(
            if kind == Kind::Restore {
                "Windows was restored, but it may not start from this drive."
            } else {
                "Windows was copied, but it may not start from the new drive."
            }
            .into(),
        );
    }
    // The page has room for four of them, and the others matter more.
    if opened && notes.len() < 3 {
        notes.push(
            if kind == Kind::Backup {
                "the drive is protected with BitLocker, but this backup is not. keep it safe."
            } else {
                "the old drive is protected with BitLocker, the new one is not. turn it on again."
            }
            .into(),
        );
    }
    if !perfect {
        notes.push(
            match kind {
                Kind::Backup => "the drive may be failing. save your important files twice.",
                Kind::Restore => "keep the backup until you are sure that nothing is missing.",
                _ => "keep the old drive until you are sure that nothing is missing.",
            }
            .into(),
        );
    }
    notes.into_iter().map(Into::into).collect()
}

/// Windows adds an error number and a full stop, which only make a message harder to read.
fn plain(message: &str) -> &str {
    message
        .split(" (os error")
        .next()
        .unwrap_or(message)
        .trim_end_matches('.')
}

/// Making a Ferro USB has one bar for all of its steps.
fn making(ui: &MainWindow, stage: Stage, fraction: f32) {
    ui.set_stage(
        match stage {
            Stage::Preparing => "preparing",
            Stage::Unpacking => "unpacking the recovery system",
            Stage::AddingDrivers => "adding your PC's drivers",
            Stage::Packing => "packing it again",
            Stage::Writing => "writing",
            Stage::Verifying => "checking",
            Stage::Finishing => "finishing",
        }
        .into(),
    );
    if matches!(stage, Stage::Preparing | Stage::Finishing) {
        ui.set_percent("".into());
        return;
    }
    ui.set_written(fraction);
    ui.set_percent(format!("{}%", (fraction * 100.0) as u32).into());
}

fn progress(ui: &MainWindow, kind: Kind, stage: Stage, fraction: f32, elapsed: Duration) {
    let (title, note) = match (stage, kind) {
        (Stage::Writing, Kind::Clone) => ("copying", "keep both plugged in"),
        (Stage::Writing, Kind::Backup) => ("saving", "keep both plugged in"),
        (Stage::Writing, Kind::Restore) => ("restoring", "keep both plugged in"),
        (Stage::Writing, _) => ("writing", "keep it plugged in"),
        (Stage::Verifying, _) => ("checking", "reading it back"),
        (Stage::Finishing, _) => ("finishing", "almost done"),
        (_, Kind::Clone | Kind::Backup) => ("preparing", "looking at the files"),
        (_, Kind::Restore) => ("preparing", "clearing the drive"),
        _ => ("preparing", "clearing the USB"),
    };
    ui.set_stage(title.into());
    ui.set_stage_note(note.into());
    ui.set_verifying(stage == Stage::Verifying);
    match stage {
        Stage::Writing => ui.set_written(fraction),
        Stage::Verifying => {
            ui.set_written(1.0);
            ui.set_checked(fraction);
        }
        _ => {
            ui.set_percent("".into());
            ui.set_pace("".into());
            return;
        }
    }
    ui.set_percent(format!("{}%", (fraction * 100.0) as u32).into());

    // The first moments are too uneven to judge the speed from.
    let seconds = elapsed.as_secs_f64();
    if seconds < 2.0 || fraction <= 0.0 {
        ui.set_pace("".into());
        return;
    }
    let left = seconds * (1.0 - f64::from(fraction)) / f64::from(fraction);
    let left = match left as u64 {
        s @ 0..60 => format!("{s} sec"),
        s => format!("{} min", s.div_ceil(60)),
    };
    ui.set_pace(format!("{left} left").into());
}

fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e12 {
        format!("{:.1} TB", n / 1e12)
    } else if n >= 99.95e9 {
        format!("{:.0} GB", n / 1e9)
    } else if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.0} MB", n / 1e6)
    } else {
        format!("{:.0} KB", (n / 1e3).ceil())
    }
}
