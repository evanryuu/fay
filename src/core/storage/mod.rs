pub mod store;

use std::path::PathBuf;

/// The data directory the installed app uses when `FAY_DATA` does not point elsewhere.
pub fn default_root() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Library/Application Support/fay")
}
