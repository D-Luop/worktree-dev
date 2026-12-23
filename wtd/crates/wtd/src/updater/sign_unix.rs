//! No Authenticode outside Windows: downloads are checked by their published SHA-256 only.

use std::path::Path;

use anyhow::Result;

pub fn is_signed(_p: &Path) -> bool {
    false
}

pub fn verify(_p: &Path) -> Result<()> {
    Ok(())
}
