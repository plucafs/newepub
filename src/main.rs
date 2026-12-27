mod app;
mod epub;
mod positions;
mod reader;
mod renderer;
mod settings;

use std::path::PathBuf;

fn main() {
    if let Err(error) = run() {
        eprintln!("newepub: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    let session = match path {
        Some(path) => {
            let session = reader::Session::open(&path)?;
            let mut settings = settings::SettingsStore::load();
            if let Err(error) = settings.add_recent_book(&path) {
                eprintln!("newepub: could not save recent books: {error:#}");
            }
            session
        }
        None => reader::Session::welcome()?,
    };
    app::run(session)
}
