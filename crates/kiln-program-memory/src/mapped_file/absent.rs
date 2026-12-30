//! The absence of control over the mapped pages of the program. macOS manages them by itself.

use std::io;

/// Does nothing.
///
/// # Errors
///
/// Never.
pub fn unmap_unused() -> io::Result<()> {
    Ok(())
}

/// Does nothing.
///
/// # Errors
///
/// Never.
pub fn map_ahead() -> io::Result<()> {
    Ok(())
}
