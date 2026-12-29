#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod action_log;
mod apply;
mod corner;
mod download;
mod folders;
mod loose;
mod model;
mod organize;
mod plan;
mod requests;
mod search;
mod storage;
mod suggest;
mod undo;

use action_log::ActionLog;
use apply::Outcome;
use corner::CornerWindow;
use folders::{AddOutcome, FolderStore, FolderView};
use model::{Client, ModelManager, ModelView};
use organize::{Route, Task};
use plan::{Plan, PlanStore, PlanView, Planner};
use search::{Filters, Limits, Query, SearchResults};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use suggest::Stuck;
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

/// Uses macbar's standard model, downloading it if needed. The page can't say
/// what to download.
#[tauri::command]
fn set_up_model(models: State<'_, Arc<ModelManager>>) -> ModelView {
    models.set_up_standard();
    models.view()
}

#[tauri::command]
fn pause_download(models: State<'_, Arc<ModelManager>>) -> ModelView {
    models.pause();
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

/// What a request turned out to be. Neither kind changes any files.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Reply {
    /// Filters for the user to see and change.
    Search { filters: Filters },
    /// Changes that wait for the user's approval.
    Plan { plan: PlanView },
    /// It can't be done as asked, so here are other things to try.
    Stuck { stuck: Stuck },
}

/// Has the model turn the words for some files into exact filters, for
/// organizing. Every word has to be used, even one the model left out.
fn read_files(client: &Client, words: &str) -> Result<Query, String> {
    let today = requests::today()?;
    let answer = client.fill_in_filters(&requests::prepare(words, today)?)?;
    let filters = requests::to_filters(&answer, words, today)?;
    let filters = requests::use_every_word(filters, words)?;
    if filters == Filters::default() {
        return Err(format!(
            "{} files you mean. Try naming a topic, file type or date.",
            requests::UNCLEAR
        ));
    }
    filters.validate()
}

/// Reads a plain-English request. The result is only something to show: either
/// filters to search with, or a plan to approve.
#[tauri::command]
async fn read_request(
    request: String,
    models: State<'_, Arc<ModelManager>>,
    store: State<'_, FolderStore>,
    plans: State<'_, PlanStore>,
) -> Result<Reply, String> {
    // A new request replaces any plan still waiting for an answer.
    let ticket = plans.begin();
    let client = models.client()?;
    let roots = store.roots();
    let work = move || read_reply(&client, &roots, &request);
    let reply = tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| "Reading the request stopped unexpectedly. Try again.".to_string())?;
    Ok(match reply {
        Ok(Read::Search(filters)) => Reply::Search { filters },
        Ok(Read::Plan(plan)) => Reply::Plan {
            plan: plans.propose(ticket, plan)?,
        },
        Err(stuck) => Reply::Stuck { stuck },
    })
}

enum Read {
    Search(Filters),
    Plan(Plan),
}

fn read_reply(client: &Client, roots: &[PathBuf], request: &str) -> Result<Read, Stuck> {
    let planner = Planner {
        roots,
        limits: &SEARCH_LIMITS,
    };
    let request = &requests::check(request)?;
    if let Some(stuck) = suggest::refuse(request, &planner) {
        return Err(stuck);
    }
    if organize::route(request)? == Route::Organize {
        let answer = client.read_task(&format!("Request: {request}"))?;
        let task = organize::read_answer(&answer, request)?
            .ok_or_else(|| suggest::not_possible(request, &planner))?;
        if task != Task::Find {
            return planner
                .plan(&task, &|words| read_files(client, words))
                .map(Read::Plan)
                .map_err(|error| other_files(error, &task, &planner));
        }
    }
    let today = requests::today()?;
    let answer = client.fill_in_filters(&requests::prepare(request, today)?)?;
    let filters = requests::to_loose_filters(&answer, request, today);
    filters.clone().validate()?;
    Ok(Read::Search(filters))
}

fn other_files(error: String, task: &Task, planner: &Planner) -> Stuck {
    match task {
        Task::Move {
            files,
            folder,
            inside,
        } => suggest::other_files(error, files, planner, |files| {
            let place = inside.as_ref().map(|i| format!(" inside {i}"));
            format!("move {files} into {folder}{}", place.unwrap_or_default())
        }),
        Task::Rename { files, new_name } => suggest::other_files(error, files, planner, |files| {
            format!("rename {files} to {new_name}")
        }),
        _ => error.into(),
    }
}

/// The Approve button. It sends only the id of the plan on screen, so the page
/// can't change what was approved.
#[tauri::command]
async fn approve_plan(
    id: u64,
    plans: State<'_, PlanStore>,
    store: State<'_, FolderStore>,
    log: State<'_, Arc<ActionLog>>,
) -> Result<Outcome, String> {
    let plan = plans.approve(id)?;
    let (roots, log) = (store.roots(), Arc::clone(&log));
    tauri::async_runtime::spawn_blocking(move || apply::apply(&plan, &roots, &log))
        .await
        .map_err(|_| {
            "macbar stopped unexpectedly. Check the action log to see what changed.".to_string()
        })?
}

/// Plans to undo the last change. It waits for approval like any other plan.
#[tauri::command]
async fn plan_undo(
    plans: State<'_, PlanStore>,
    store: State<'_, FolderStore>,
    log: State<'_, Arc<ActionLog>>,
) -> Result<PlanView, String> {
    let ticket = plans.begin();
    let (roots, log) = (store.roots(), Arc::clone(&log));
    let work = move || undo::plan_undo(&log.read()?, &roots);
    let plan = tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| "macbar couldn't work out what to undo. Try again.".to_string())??;
    plans.propose(ticket, plan)
}

#[tauri::command]
fn cancel_plan(plans: State<'_, PlanStore>) {
    plans.cancel();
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
        .manage(PlanStore::default())
        .setup(|app| {
            let config = app.path().app_config_dir()?;
            app.manage(FolderStore::load(config.join("folders.json")));
            app.manage(Arc::new(ActionLog::new(config.join("actions.jsonl"))));
            let models = ModelManager::load(
                config.join("settings.json"),
                app.path().app_local_data_dir()?.join("models"),
                download::STANDARD_MODEL,
            );
            models.launch();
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
            set_up_model,
            pause_download,
            approve_plan,
            cancel_plan,
            plan_undo,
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
