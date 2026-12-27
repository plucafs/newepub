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
    let Some(path) = std::env::args_os().nth(1) else {
        anyhow::bail!("usage: newepub <book.epub>");
    };
    let path = PathBuf::from(path);
    let session = reader::Session::open(&path)?;
    app::run(session)
}
