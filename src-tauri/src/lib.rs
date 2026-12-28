mod folders;
mod model;
mod requests;
mod search;
mod storage;

use folders::{AddOutcome, FolderStore, FolderView};
use model::{ModelManager, ModelView};
use search::{Filters, Limits, SearchResults};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

const SEARCH_LIMITS: Limits = Limits {
    max_results: 200,
    max_time: Duration::from_secs(30),
};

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

/// Finds files in the chosen folders. The filters can't name a folder, and the
/// work runs on a background thread so the window stays responsive.
#[tauri::command]
async fn search_files(
    filters: Filters,
    store: State<'_, FolderStore>,
) -> Result<SearchResults, String> {
    let query = filters.validate()?;
    let roots = store.roots();
    if roots.is_empty() {
        return Err("Choose a folder to search first.".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || search::search(&roots, &query, &SEARCH_LIMITS))
        .await
        .map_err(|_| "The search stopped unexpectedly. Try again.".to_string())
}

#[tauri::command]
fn model_status(models: State<'_, Arc<ModelManager>>) -> ModelView {
    models.view()
}

/// Opens the Windows file picker for the model. Like add_folder, it takes no
/// path from the page.
#[tauri::command]
async fn choose_model(
    app: AppHandle,
    window: WebviewWindow,
    models: State<'_, Arc<ModelManager>>,
) -> Result<ModelView, String> {
    let picked = app
        .dialog()
        .file()
        .set_title("Choose a model file")
        .add_filter("AI model", &["gguf"])
        .set_parent(&window)
        .blocking_pick_file();
    if let Some(file) = picked {
        let path = file
            .into_path()
            .map_err(|_| "That isn't a file on this PC.".to_string())?;
        models.choose(&path)?;
    }
    Ok(models.view())
}

/// Has the model turn a plain-English request into filters. It returns them for
/// the user to see and change, and doesn't search by itself.
#[tauri::command]
async fn read_request(
    request: String,
    models: State<'_, Arc<ModelManager>>,
) -> Result<Filters, String> {
    let client = models.client()?;
    tauri::async_runtime::spawn_blocking(move || {
        let today = requests::today()?;
        let answer = client.fill_in_filters(&requests::prepare(&request, today)?)?;
        let filters = requests::to_filters(&answer, &request, today)?;
        if filters == Filters::default() {
            return Err("I couldn't find anything to search for in that. Try naming a topic, file type or date.".to_string());
        }
        filters.clone().validate()?;
        Ok(filters)
    })
    .await
    .map_err(|_| "Reading the request stopped unexpectedly. Try again.".to_string())?
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let config = app.path().app_config_dir()?;
            app.manage(FolderStore::load(config.join("folders.json")));
            let models = ModelManager::load(config.join("settings.json"));
            models.start();
            app.manage(models);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_folders,
            add_folder,
            remove_folder,
            search_files,
            model_status,
            choose_model,
            read_request
        ])
        .run(tauri::generate_context!())
        .expect("macbar could not start");
}
