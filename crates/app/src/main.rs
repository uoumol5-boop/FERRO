#![windows_subsystem = "windows"]

mod backups;
mod elevate;
mod helper;
mod ink;
mod job;
mod log;
mod rescue;
mod window;

fn main() {
    let mut arguments = std::env::args().skip(1);
    if arguments.next().as_deref() == Some("--helper") {
        let job = arguments.next().unwrap_or_default();
        std::process::exit(helper::run(&job));
    }
    if drives::rescue() {
        rescue::fit_screen();
    }
    if let Err(error) = window::run() {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Ferro")
            .set_description(format!("Ferro could not open its window: {error}"))
            .show();
    }
}
