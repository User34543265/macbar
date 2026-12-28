//! Carries out an approved plan. This is the only code that changes the user's
//! files, and there is no way to delete or replace one here.

use crate::action_log::{ActionLog, Event};
use crate::folders::display_path;
use crate::plan::{Plan, Skipped, Step, file_name, is_free_for, is_taken};
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, MoveFileExW,
};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub message: String,
    pub problems: Vec<Skipped>,
    /// True if there are file changes that undo can reverse.
    pub can_undo: bool,
}

/// Runs every step of an approved plan. `roots` are the folders that are chosen
/// now, which may have changed since the plan was shown.
pub fn apply(plan: &Plan, roots: &[PathBuf], log: &ActionLog) -> Result<Outcome, String> {
    // Look at everything first. If anything changed since the preview, stop
    // before touching a single file.
    for step in &plan.steps {
        check(step, roots, &plan.steps).map_err(|(path, why)| {
            format!(
                "Nothing was changed, because {} {why}. Ask again to get a new plan.",
                file_name(path)
            )
        })?;
    }

    let mut batch = log.begin(&plan.title, plan.undoes)?;
    let (mut moved, mut problems) = (0, Vec::new());
    for step in &plan.steps {
        // The log is written first, so even a power cut can't hide a change.
        if let Err(e) = batch.write(step, Event::Started) {
            return stopped(moved, &e);
        }
        let result = run(step, roots);
        let event = match &result {
            Ok(()) => Event::Done,
            Err(why) => Event::Failed { why: why.clone() },
        };
        let logged = batch.write(step, event);
        match (step, result) {
            (Step::MoveFile { .. }, Ok(())) => moved += 1,
            (Step::MoveFile { from, .. }, Err(why)) => problems.push(Skipped {
                name: file_name(from),
                reason: why,
            }),
            (Step::CreateFolder(_), Ok(())) => {}
            // Without its folder, nothing else in the plan can work.
            (Step::CreateFolder(path), Err(why)) => {
                return Err(format!(
                    "Nothing was changed. The folder {} couldn't be created: {why}.",
                    display_path(path)
                ));
            }
        }
        if let Err(e) = logged {
            return stopped(moved, &e);
        }
    }

    Ok(Outcome {
        message: describe(plan, moved, problems.len()),
        can_undo: moved > 0 && plan.undoes.is_none(),
        problems,
    })
}

fn describe(plan: &Plan, changed: usize, failed: usize) -> String {
    let total = changed + failed;
    let files = if total == 1 { "file" } else { "files" };
    let verb = if plan.undoes.is_some() {
        "Put back"
    } else if plan.moves_files() {
        "Moved"
    } else {
        "Renamed"
    };
    if let [Step::CreateFolder(path)] = &plan.steps[..] {
        return format!("Done. Created the folder {}.", file_name(path));
    }
    if failed == 0 {
        format!("Done. {verb} {changed} {files}.")
    } else {
        format!("{verb} {changed} of {total} {files}. The rest weren't changed.")
    }
}

fn stopped(moved: usize, error: &str) -> Result<Outcome, String> {
    Err(format!(
        "Stopped after changing {moved}, because the action log couldn't be written: {error}"
    ))
}

type Problem<'a> = (&'a Path, String);

/// Checks one step without changing anything.
fn check<'a>(step: &'a Step, roots: &[PathBuf], steps: &[Step]) -> Result<(), Problem<'a>> {
    let place = |path: &'a Path| {
        let parent = path.parent().unwrap_or(Path::new(""));
        // The plan itself may be about to create this folder.
        let planned = steps
            .iter()
            .any(|s| matches!(s, Step::CreateFolder(new) if new == parent));
        if planned {
            return Ok(());
        }
        is_real_and_chosen(parent, roots).map_err(|why| (parent, why))
    };
    let free = |path: &'a Path| {
        if is_taken(path) {
            Err((path, "already exists there".to_string()))
        } else {
            Ok(())
        }
    };
    match step {
        Step::CreateFolder(path) => {
            place(path)?;
            free(path)
        }
        Step::MoveFile { from, to } => {
            is_same_file(from, roots).map_err(|why| (from.as_path(), why))?;
            place(to)?;
            if is_free_for(from, to) {
                Ok(())
            } else {
                Err((to, "already exists there".to_string()))
            }
        }
    }
}

/// The path must lead exactly where it says, with no links on the way, and be
/// inside a folder that is still chosen.
pub fn is_real_and_chosen(path: &Path, roots: &[PathBuf]) -> Result<(), String> {
    match fs::canonicalize(path) {
        Err(_) => Err("can't be found any more".to_string()),
        Ok(real) if real != path => Err("now leads somewhere else".to_string()),
        Ok(real) if !roots.iter().any(|root| real.starts_with(root)) => {
            Err("isn't in a folder you've chosen".to_string())
        }
        Ok(_) => Ok(()),
    }
}

pub fn is_same_file(path: &Path, roots: &[PathBuf]) -> Result<(), String> {
    is_real_and_chosen(path, roots)?;
    let is_file = fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    is_file
        .then_some(())
        .ok_or("isn't a normal file any more".to_string())
}

/// Carries out one step, checking again with the folders held in place.
fn run(step: &Step, roots: &[PathBuf]) -> Result<(), String> {
    match step {
        Step::CreateFolder(path) => {
            let _held = hold_folder(path.parent(), roots)?;
            // Fails if anything with that name exists.
            fs::create_dir(path).map_err(|e| explain(&e))
        }
        Step::MoveFile { from, to } => {
            let _from_held = hold_folder(from.parent(), roots)?;
            let _to_held = hold_folder(to.parent(), roots)?;
            is_same_file(from, roots)?;
            move_without_replacing(from, to).map_err(|e| explain(&e))
        }
    }
}

/// Opens a folder in a way that stops other programs renaming, moving or
/// deleting it, then checks where it really is. The answer stays true for as
/// long as the returned handle is open.
fn hold_folder(folder: Option<&Path>, roots: &[PathBuf]) -> Result<File, String> {
    let folder = folder.ok_or("it has no folder")?;
    let held = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)
        .map_err(|e| explain(&e))?;
    is_real_and_chosen(folder, roots).map_err(|why| format!("its folder {why}"))?;
    Ok(held)
}

/// Rust's own `fs::rename` replaces files, so it isn't used here. With no flags,
/// this Windows call fails if the name is taken, and also refuses to move to
/// another drive, which would mean copying and then deleting.
fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both are valid UTF-16 strings ending in zero that outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn explain(error: &io::Error) -> String {
    let code = error.raw_os_error().and_then(|c| u32::try_from(c).ok());
    match (error.kind(), code) {
        (_, Some(ERROR_SHARING_VIOLATION)) => "it's open in another program".to_string(),
        (_, Some(ERROR_ACCESS_DENIED)) => "Windows didn't allow it".to_string(),
        (io::ErrorKind::AlreadyExists, _) => {
            "something with that name is already there".to_string()
        }
        (io::ErrorKind::NotFound, _) => "it can't be found any more".to_string(),
        (io::ErrorKind::CrossesDevices, _) => "it's on a different drive".to_string(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::tests::make_junction;
    use tempfile::TempDir;

    struct Fixture {
        temp: TempDir,
        docs: PathBuf,
        outside: PathBuf,
        log: ActionLog,
    }

    fn fixture(files: &[&str]) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let (docs, outside) = (base.join("Docs"), base.join("Docs2"));
        fs::create_dir(&docs).unwrap();
        fs::create_dir(&outside).unwrap();
        for file in files {
            fs::write(docs.join(file), *file).unwrap();
        }
        Fixture {
            temp,
            log: ActionLog::new(base.join("actions.jsonl")),
            docs,
            outside,
        }
    }

    impl Fixture {
        fn plan(&self, new_folder: bool, files: &[&str]) -> Plan {
            let folder = self.docs.join("Done");
            let mut steps = Vec::new();
            if new_folder {
                steps.push(Step::CreateFolder(folder.clone()));
            }
            steps.extend(files.iter().map(|f| Step::MoveFile {
                from: self.docs.join(f),
                to: folder.join(f),
            }));
            Plan {
                title: "Test".into(),
                steps,
                skipped: Vec::new(),
                undoes: None,
            }
        }

        fn apply(&self, plan: &Plan) -> Result<Outcome, String> {
            apply(plan, std::slice::from_ref(&self.docs), &self.log)
        }

        fn read(&self, file: &str) -> String {
            fs::read_to_string(self.docs.join(file)).unwrap_or_default()
        }

        fn log_text(&self) -> String {
            fs::read_to_string(self.temp.path().join("actions.jsonl")).unwrap_or_default()
        }
    }

    #[test]
    fn moves_files_and_logs_each_step() {
        let f = fixture(&["a.txt", "é 文.txt", "stay.txt"]);
        let outcome = f.apply(&f.plan(true, &["a.txt", "é 文.txt"])).unwrap();
        assert_eq!(outcome.message, "Done. Moved 2 files.");
        assert_eq!(f.read("Done/a.txt"), "a.txt");
        assert_eq!(f.read("Done/é 文.txt"), "é 文.txt");
        assert!(!f.docs.join("a.txt").exists());
        assert_eq!(f.read("stay.txt"), "stay.txt");

        let entries: Vec<serde_json::Value> = f
            .log_text()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let events: Vec<&str> = entries
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            events,
            ["started", "done", "started", "done", "started", "done"]
        );
        assert_eq!(
            entries[3]["step"]["move_file"]["from"],
            f.docs.join("a.txt").to_str().unwrap()
        );
        assert!(entries.iter().all(|e| e["batch"] == entries[0]["batch"]));
    }

    #[test]
    fn a_name_taken_after_the_preview_stops_everything() {
        let f = fixture(&["a.txt", "b.txt"]);
        fs::create_dir(f.docs.join("Done")).unwrap();
        let plan = f.plan(false, &["a.txt", "b.txt"]);
        fs::write(f.docs.join("Done/b.txt"), "precious").unwrap();
        assert!(
            f.apply(&plan)
                .unwrap_err()
                .starts_with("Nothing was changed")
        );
        assert_eq!(f.read("Done/b.txt"), "precious");
        assert_eq!(
            (f.read("a.txt"), f.read("b.txt")),
            ("a.txt".into(), "b.txt".into())
        );
        assert_eq!(f.log_text(), "");
    }

    #[test]
    fn the_move_itself_never_replaces_a_file() {
        let f = fixture(&["a.txt", "b.txt"]);
        let error = move_without_replacing(&f.docs.join("a.txt"), &f.docs.join("B.TXT"));
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            (f.read("a.txt"), f.read("b.txt")),
            ("a.txt".into(), "b.txt".into())
        );
    }

    #[test]
    fn a_file_in_use_is_left_and_the_rest_are_moved() {
        let f = fixture(&["a.txt", "b.txt"]);
        let plan = f.plan(true, &["a.txt", "b.txt"]);
        let open = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(f.docs.join("a.txt"))
            .unwrap();
        let outcome = f.apply(&plan).unwrap();
        drop(open);
        assert!(outcome.message.starts_with("Moved 1 of 2 files"));
        assert_eq!(outcome.problems[0].name, "a.txt");
        assert_eq!(outcome.problems[0].reason, "it's open in another program");
        assert_eq!(
            (f.read("a.txt"), f.read("Done/b.txt")),
            ("a.txt".into(), "b.txt".into())
        );
        assert!(f.log_text().contains("\"failed\""));
    }

    #[test]
    fn a_folder_swapped_for_a_link_is_refused() {
        let f = fixture(&["a.txt"]);
        let plan = f.plan(false, &["a.txt"]);
        make_junction(&f.docs.join("Done"), &f.outside);
        assert!(f.apply(&plan).is_err());
        // Even without the first look, the step itself refuses.
        assert!(run(&plan.steps[0], std::slice::from_ref(&f.docs)).is_err());
        assert_eq!(f.read("a.txt"), "a.txt");
        assert_eq!(fs::read_dir(&f.outside).unwrap().count(), 0);
    }

    #[test]
    fn nothing_moves_in_from_or_out_to_other_folders() {
        let f = fixture(&["a.txt"]);
        fs::write(f.outside.join("secret.txt"), "secret").unwrap();
        for (from, to) in [
            (f.docs.join("a.txt"), f.outside.join("a.txt")),
            (f.outside.join("secret.txt"), f.docs.join("secret.txt")),
            (
                f.docs.join("a.txt"),
                f.docs.join("..").join("Docs2").join("a.txt"),
            ),
        ] {
            let step = Step::MoveFile { from, to };
            assert!(run(&step, std::slice::from_ref(&f.docs)).is_err());
            let plan = Plan {
                title: String::new(),
                steps: vec![step],
                skipped: Vec::new(),
                undoes: None,
            };
            assert!(f.apply(&plan).is_err());
        }
        // A folder taken off the list after the preview counts too.
        assert!(apply(&f.plan(true, &["a.txt"]), &[], &f.log).is_err());
        assert_eq!(f.read("a.txt"), "a.txt");
        assert!(!f.docs.join("Done").exists());
    }

    #[test]
    fn a_held_folder_cannot_be_swapped() {
        let f = fixture(&[]);
        let inner = f.docs.join("inner");
        fs::create_dir(&inner).unwrap();
        let held = hold_folder(Some(&inner), std::slice::from_ref(&f.docs)).unwrap();
        assert!(fs::rename(&inner, f.docs.join("other")).is_err());
        assert!(fs::rename(&f.docs, f.temp.path().join("Docs3")).is_err());
        assert!(fs::remove_dir(&inner).is_err());
        drop(held);
        assert!(fs::rename(&inner, f.docs.join("other")).is_ok());
    }

    #[test]
    fn nothing_moves_if_the_log_cannot_be_written() {
        let f = fixture(&["a.txt"]);
        let blocked = ActionLog::new(f.docs.clone());
        let plan = f.plan(true, &["a.txt"]);
        assert!(apply(&plan, std::slice::from_ref(&f.docs), &blocked).is_err());
        assert_eq!(f.read("a.txt"), "a.txt");
        assert!(!f.docs.join("Done").exists());
    }
}
