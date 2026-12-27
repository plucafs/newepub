//! Application entry point for the Blitz renderer.

use anyhow::Result;

use crate::reader::Session;

pub fn run(session: Session) -> Result<()> {
    crate::renderer::run(session)
}
