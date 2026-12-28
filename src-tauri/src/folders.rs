//! The list of folders the user has allowed macbar to search.

use serde::Serialize;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, PartialEq, Eq)]
pub enum AddOutcome {
    Added,
    /// The folder, or one that contains it, is already on the list.
    AlreadyCovered,
}

#[derive(Debug, Serialize)]
pub struct FolderView {
    pub path: String,
    pub available: bool,
}

pub struct FolderStore {
    settings_file: PathBuf,
    folders: Mutex<Vec<PathBuf>>,
    warning: Option<String>,
}

impl FolderStore {
    /// Loads the saved list. If it can't be read, the list starts empty, so a
    /// damaged file can never widen what gets searched.
    pub fn load(settings_file: PathBuf) -> Self {
        let loaded = match fs::read(&settings_file) {
            Ok(bytes) => serde_json::from_slice::<Vec<PathBuf>>(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        };
        let (folders, warning) = match loaded {
            Ok(folders) => (folders, None),
            Err(e) => (
                Vec::new(),
                Some(format!(
                    "Your saved folders couldn't be read, so the list is empty. Add them again. ({e})"
                )),
            ),
        };
        Self {
            settings_file,
            folders: Mutex::new(folders),
            warning,
        }
    }

    pub fn warning(&self) -> Option<String> {
        self.warning.clone()
    }

    pub fn list(&self) -> Vec<FolderView> {
        self.lock()
            .iter()
            .map(|path| FolderView {
                path: display_path(path),
                available: path.is_dir(),
            })
            .collect()
    }

    /// The real locations of the chosen folders, for searching.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.lock().clone()
    }

    /// Resolves the folder to its real location, then adds it to the list.
    pub fn add(&self, path: &Path) -> Result<AddOutcome, String> {
        let real =
            fs::canonicalize(path).map_err(|e| format!("That folder can't be opened: {e}"))?;
        if !real.is_dir() {
            return Err("That isn't a folder.".to_string());
        }

        let mut folders = self.lock();
        // Path::starts_with compares whole components, so C:\Docs2 does not
        // count as being inside C:\Docs.
        if folders.iter().any(|existing| real.starts_with(existing)) {
            return Ok(AddOutcome::AlreadyCovered);
        }
        // Drop folders inside the new one, so no file is searched twice.
        let mut updated: Vec<PathBuf> = folders
            .iter()
            .filter(|existing| !existing.starts_with(&real))
            .cloned()
            .collect();
        updated.push(real);
        self.save(&updated)?;
        *folders = updated;
        Ok(AddOutcome::Added)
    }

    /// Removes an entry from the list. The folder itself is not touched.
    pub fn remove(&self, shown_path: &str) -> Result<(), String> {
        let mut folders = self.lock();
        let updated: Vec<PathBuf> = folders
            .iter()
            .filter(|existing| display_path(existing) != shown_path)
            .cloned()
            .collect();
        if updated.len() == folders.len() {
            return Err("That folder isn't on the list.".to_string());
        }
        self.save(&updated)?;
        *folders = updated;
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Vec<PathBuf>> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes a temporary file first, so a crash can't leave a half-written list.
    fn save(&self, folders: &[PathBuf]) -> Result<(), String> {
        let write = || -> std::io::Result<()> {
            let json = serde_json::to_vec_pretty(folders)?;
            if let Some(parent) = self.settings_file.parent() {
                fs::create_dir_all(parent)?;
            }
            let temporary = self.settings_file.with_extension("json.tmp");
            fs::write(&temporary, json)?;
            fs::rename(&temporary, &self.settings_file)
        };
        write().map_err(|e| format!("Your folder list couldn't be saved: {e}"))
    }
}

/// Windows adds `\\?\` to resolved paths. Hide it when showing them to people.
pub(crate) fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{share}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn setup() -> (TempDir, FolderStore) {
        let temp = tempfile::tempdir().unwrap();
        let store = FolderStore::load(temp.path().join("config").join("folders.json"));
        (temp, store)
    }

    fn make_dir(temp: &TempDir, name: &str) -> PathBuf {
        let path = temp.path().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn shown(path: &Path) -> String {
        display_path(&fs::canonicalize(path).unwrap())
    }

    fn listed(store: &FolderStore) -> Vec<String> {
        store.list().into_iter().map(|f| f.path).collect()
    }

    #[test]
    fn starts_with_no_folders() {
        let (_temp, store) = setup();
        assert!(store.list().is_empty());
        assert!(store.warning().is_none());
    }

    #[test]
    fn added_folder_is_remembered() {
        let (temp, store) = setup();
        let docs = make_dir(&temp, "Docs");
        assert_eq!(store.add(&docs), Ok(AddOutcome::Added));

        let reopened = FolderStore::load(store.settings_file.clone());
        assert_eq!(listed(&reopened), [shown(&docs)]);
    }

    #[test]
    fn same_or_inner_folder_is_already_covered() {
        let (temp, store) = setup();
        let docs = make_dir(&temp, "Docs");
        let inner = make_dir(&temp, "Docs/Taxes");
        store.add(&docs).unwrap();
        assert_eq!(store.add(&docs), Ok(AddOutcome::AlreadyCovered));
        assert_eq!(store.add(&inner), Ok(AddOutcome::AlreadyCovered));
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn dot_dot_is_resolved_before_checking() {
        let (temp, store) = setup();
        let docs = make_dir(&temp, "Docs");
        let other = make_dir(&temp, "Other");
        store.add(&docs).unwrap();
        // Looks like it is inside Docs, but really points at Other.
        assert_eq!(
            store.add(&docs.join("..").join("Other")),
            Ok(AddOutcome::Added)
        );
        assert_eq!(listed(&store), [shown(&docs), shown(&other)]);
    }

    #[test]
    fn similar_name_is_a_different_folder() {
        let (temp, store) = setup();
        store.add(&make_dir(&temp, "Docs")).unwrap();
        assert_eq!(store.add(&make_dir(&temp, "Docs2")), Ok(AddOutcome::Added));
        assert_eq!(store.list().len(), 2);
    }

    #[test]
    fn outer_folder_replaces_inner_one() {
        let (temp, store) = setup();
        let inner = make_dir(&temp, "Docs/Taxes");
        store.add(&inner).unwrap();
        let docs = temp.path().join("Docs");
        assert_eq!(store.add(&docs), Ok(AddOutcome::Added));
        assert_eq!(listed(&store), [shown(&docs)]);
    }

    #[test]
    fn files_and_missing_folders_are_rejected() {
        let (temp, store) = setup();
        let file = temp.path().join("note.txt");
        fs::write(&file, "hello").unwrap();
        assert!(store.add(&file).is_err());
        assert!(store.add(&temp.path().join("missing")).is_err());
        assert!(store.list().is_empty());
    }

    #[test]
    fn removing_keeps_the_real_folder_and_its_files() {
        let (temp, store) = setup();
        let docs = make_dir(&temp, "Docs");
        let file = docs.join("note.txt");
        fs::write(&file, "hello").unwrap();
        store.add(&docs).unwrap();
        store.remove(&shown(&docs)).unwrap();
        assert!(store.list().is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), "hello");
    }

    #[test]
    fn removing_an_unknown_folder_is_an_error() {
        let (temp, store) = setup();
        store.add(&make_dir(&temp, "Docs")).unwrap();
        assert!(store.remove(r"C:\Windows").is_err());
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn damaged_settings_search_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let settings = temp.path().join("folders.json");
        fs::write(&settings, "not json").unwrap();
        let store = FolderStore::load(settings);
        assert!(store.list().is_empty());
        assert!(store.warning().is_some());
    }

    #[test]
    fn windows_prefix_is_hidden() {
        assert_eq!(display_path(Path::new(r"\\?\C:\Docs")), r"C:\Docs");
        assert_eq!(display_path(Path::new(r"\\?\UNC\nas\Docs")), r"\\nas\Docs");
    }
}
