mod corner;
mod folders;
mod model;
mod requests;
mod search;
mod storage;

use corner::CornerWindow;
use folders::{AddOutcome, FolderStore, FolderView};
use model::{ModelManager, ModelView};
use search::{Filters, Limits, SearchResults};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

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

const HOTKEY_NAME: &str = "Ctrl+Shift+Space";

fn hotkey() -> Shortcut {
    Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space)
}

#[derive(Serialize)]
struct HotkeyStatus {
    keys: &'static str,
    works: bool,
}

#[tauri::command]
fn hotkey_status(app: AppHandle) -> HotkeyStatus {
    HotkeyStatus {
        keys: HOTKEY_NAME,
        works: app.global_shortcut().is_registered(hotkey()),
    }
}

/// The page only says how tall its content is. Rust limits it and picks the
/// position.
#[tauri::command]
fn set_window_height(height: f64, window: WebviewWindow) -> Result<(), String> {
    corner::set_height(&window, height)
}

#[tauri::command]
fn hide_window(window: WebviewWindow) -> Result<(), String> {
    window
        .hide()
        .map_err(|e| format!("The window couldn't be hidden: {e}"))
}

/// Needed because the window has no title bar or taskbar button.
#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn with_main_window(app: &AppHandle, action: impl Fn(&WebviewWindow) -> Result<(), String>) {
    if let Some(window) = app.get_webview_window("main")
        && let Err(e) = action(&window)
    {
        eprintln!("{e}");
    }
}

pub fn run() {
    tauri::Builder::default()
        // Must come first. Opening macbar again shows the copy already running.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            with_main_window(app, corner::show);
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if *shortcut == hotkey() && event.state() == ShortcutState::Pressed {
                        with_main_window(app, corner::toggle);
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .manage(CornerWindow::default())
        .setup(|app| {
            let config = app.path().app_config_dir()?;
            app.manage(FolderStore::load(config.join("folders.json")));
            let models = ModelManager::load(config.join("settings.json"));
            models.start();
            app.manage(models);

            // Another program may own the hotkey. The app still works, and
            // settings says so.
            if let Err(e) = app.global_shortcut().register(hotkey()) {
                eprintln!("The hotkey couldn't be set: {e}");
            }
            with_main_window(app.handle(), corner::show);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_folders,
            add_folder,
            remove_folder,
            search_files,
            model_status,
            choose_model,
            read_request,
            hotkey_status,
            set_window_height,
            hide_window,
            quit
        ])
        .on_window_event(|window, event| {
            // Keep to the corner if the display scaling changes.
            if let WindowEvent::ScaleFactorChanged { .. } = event {
                with_main_window(window.app_handle(), corner::dock);
            }
        })
        .run(tauri::generate_context!())
        .expect("macbar could not start");
}
