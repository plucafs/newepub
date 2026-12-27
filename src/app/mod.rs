//! Application entry point for the Blitz renderer.

use std::path::PathBuf;

use anyhow::Result;

use crate::reader::Session;

pub fn run(session: Session) -> Result<()> {
    crate::renderer::run(session)
}

pub fn open(path: PathBuf) -> Result<()> {
    crate::renderer::run_loading(path)
}
