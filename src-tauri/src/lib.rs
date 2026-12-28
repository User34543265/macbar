mod folders;

use folders::{AddOutcome, FolderStore, FolderView};
use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

#[derive(Serialize)]
struct FolderList {
    folders: Vec<FolderView>,
    warning: Option<String>,
}

#[derive(Serialize)]
struct AddResult {
    folders: Vec<FolderView>,
    message: String,
}

#[tauri::command]
fn list_folders(store: State<'_, FolderStore>) -> FolderList {
    FolderList {
        folders: store.list(),
        warning: store.warning(),
    }
}

/// Opens the Windows folder picker. It takes no path from the page, so only a
/// folder the user picked in that dialog can be added.
#[tauri::command]
async fn add_folder(
    app: AppHandle,
    window: WebviewWindow,
    store: State<'_, FolderStore>,
) -> Result<AddResult, String> {
    let picked = app
        .dialog()
        .file()
        .set_title("Choose a folder to search")
        .set_parent(&window)
        .blocking_pick_folder();

    let message = match picked {
        None => "No folder added.",
        Some(folder) => {
            let path = folder
                .into_path()
                .map_err(|_| "That isn't a folder on this PC.".to_string())?;
            match store.add(&path)? {
                AddOutcome::Added => "Folder added.",
                AddOutcome::AlreadyCovered => "That folder is already being searched.",
            }
        }
    };
    Ok(AddResult {
        folders: store.list(),
        message: message.to_string(),
    })
}

/// Takes a folder off the search list. Nothing on disk is changed except the
/// app's own settings file.
#[tauri::command]
fn remove_folder(path: String, store: State<'_, FolderStore>) -> Result<Vec<FolderView>, String> {
    store.remove(&path)?;
    Ok(store.list())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let settings = app.path().app_config_dir()?.join("folders.json");
            app.manage(FolderStore::load(settings));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_folders,
            add_folder,
            remove_folder
        ])
        .run(tauri::generate_context!())
        .expect("macbar could not start");
}
