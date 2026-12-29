//! Reading and writing the app's own small settings files.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Returns the default value if the file doesn't exist yet.
pub fn read_json<T: DeserializeOwned + Default>(file: &Path) -> Result<T, String> {
    match fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.to_string()),
    }
}

/// Writes a temporary file first, so a crash can't leave a half-written one.
pub fn write_json<T: Serialize + ?Sized>(file: &Path, value: &T) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(value)?;
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = file.with_extension("json.tmp");
    fs::write(&temporary, json)?;
    replace_own_file(&temporary, file)
}

/// Puts a finished file in place. Only for files macbar made for itself, never
/// the user's, because it replaces what was there.
#[allow(clippy::disallowed_methods)]
pub fn replace_own_file(temporary: &Path, file: &Path) -> std::io::Result<()> {
    fs::rename(temporary, file)
}
