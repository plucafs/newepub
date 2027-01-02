#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod book_settings;
mod epub;
mod platform;
mod positions;
mod reader;
mod renderer;
mod settings;

use std::path::PathBuf;

fn main() {
    platform::normalize_data_dirs();
    if let Err(error) = run() {
        report_fatal_error(&error);
        std::process::exit(1);
    }
}

fn report_fatal_error(error: &anyhow::Error) {
    let message = format!("{error:#}");
    eprintln!("newepub: {message}");
    #[cfg(all(windows, not(debug_assertions)))]
    {
        let _ = rfd::MessageDialog::new()
            .set_title("Newepub")
            .set_description(&message)
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}

fn run() -> anyhow::Result<()> {
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    match path {
        Some(path) => app::open(path),
        None => {
            let session = reader::Session::welcome()?;
            app::run(session)
        }
    }
}
