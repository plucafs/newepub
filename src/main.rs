mod app;
mod book_settings;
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
    match path {
        Some(path) => app::open(path),
        None => {
            let session = reader::Session::welcome()?;
            app::run(session)
        }
    }
}
