//! Builds the exact list of changes for the user to approve.
//!
//! Nothing here changes a file. A plan is kept in Rust, and the window only
//! gets its text and an id to approve. Names and paths can't be sent back.

use crate::folders::display_path;
use crate::organize::Task;
use crate::search::{Limits, Query, find_files, find_folders};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const MAX_NAME_CHARS: usize = 120;
const PLAN_LIFETIME: Duration = Duration::from_secs(10 * 60);
const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    CreateFolder(PathBuf),
    /// Also used for renaming, which is a move within the same folder.
    MoveFile {
        from: PathBuf,
        to: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub title: String,
    pub steps: Vec<Step>,
    pub skipped: Vec<Skipped>,
    /// For an undo, the batch in the action log that it reverses.
    pub undoes: Option<i64>,
}

impl Plan {
    /// True for plans that move files, as opposed to renaming them or only
    /// making a folder.
    pub fn moves_files(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s, Step::MoveFile { from, to } if from.parent() != to.parent()))
    }
}

/// What the window shows. It is only text: the real paths stay in Rust.
#[derive(Debug, Serialize)]
pub struct PlanView {
    id: u64,
    title: String,
    steps: Vec<StepView>,
    skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StepView {
    CreateFolder {
        path: String,
    },
    Move {
        name: String,
        from: String,
        to: String,
    },
    Rename {
        name: String,
        new_name: String,
        folder: String,
    },
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn count_files(count: usize) -> String {
    format!("{count} file{}", if count == 1 { "" } else { "s" })
}

impl Step {
    fn view(&self) -> StepView {
        let folder = |path: &Path| path.parent().map(display_path).unwrap_or_default();
        match self {
            Step::CreateFolder(path) => StepView::CreateFolder {
                path: display_path(path),
            },
            Step::MoveFile { from, to } if from.parent() == to.parent() => StepView::Rename {
                name: file_name(from),
                new_name: file_name(to),
                folder: folder(from),
            },
            Step::MoveFile { from, to } => StepView::Move {
                name: file_name(from),
                from: folder(from),
                to: folder(to),
            },
        }
    }
}

/// Checks a name for a new file or folder. It has to be a single name that
/// Windows treats literally, so it can't lead anywhere else.
pub fn check_name(name: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("\"{name}\" can't be used as a name: {why}."));
    if name.trim().is_empty() {
        return Err("The name is empty.".to_string());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("Keep names under {MAX_NAME_CHARS} characters."));
    }
    if name
        .chars()
        .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return refuse(r#"names can't contain < > : " / \ | ? *"#);
    }
    // Invisible characters, and ones that make text display backwards.
    if name.chars().any(|c| {
        matches!(c, '\u{ad}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
    }) {
        return refuse("it contains invisible characters");
    }
    // Windows quietly drops these, so the real name would be different.
    if name.ends_with(['.', ' ']) || name.starts_with(' ') {
        return refuse("it can't start with a space, or end with a space or full stop");
    }
    // Names such as CON and NUL mean devices, whatever ending they have.
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|device| {
        base.strip_prefix(device).is_some_and(|n| {
            n.chars().count() == 1 && n.chars().all(|c| "0123456789¹²³".contains(c))
        })
    });
    if numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str()) {
        return refuse("Windows keeps that name for itself");
    }
    Ok(())
}

/// True if anything is there, including a link that leads nowhere.
pub fn is_taken(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// True if the file can take this name without replacing anything. Changing only
/// the capital letters is fine, because Windows sees that as the same file.
pub fn is_free_for(from: &Path, to: &Path) -> bool {
    !is_taken(to) || (from != to && fs::canonicalize(to).is_ok_and(|real| real == *from))
}

/// How the message starts when there are no files to change.
pub const NO_MATCH: &str = "No files matched";

/// How the request's words for its files are turned into search filters.
pub type ReadFiles<'a> = &'a dyn Fn(&str) -> Result<Query, String>;

pub struct Planner<'a> {
    pub roots: &'a [PathBuf],
    pub limits: &'a Limits,
}

impl Planner<'_> {
    pub fn plan(&self, task: &Task, read_files: ReadFiles) -> Result<Plan, String> {
        match task {
            Task::Find => Err("That request only looks for files.".to_string()),
            Task::CreateFolder { folder, inside } => {
                check_name(folder)?;
                let parent = match inside {
                    Some(name) => self.only_folder(name)?,
                    None => self.only_root(folder)?,
                };
                let path = parent.join(folder);
                if is_taken(&path) {
                    return Err(format!("{} already exists.", display_path(&path)));
                }
                Ok(Plan {
                    title: format!("Create the folder {folder}"),
                    steps: vec![Step::CreateFolder(path)],
                    skipped: Vec::new(),
                    undoes: None,
                })
            }
            Task::Move {
                files,
                folder,
                inside,
            } => {
                check_name(folder)?;
                let found = self.files(files, false, read_files)?;
                self.plan_move(found, folder, inside.as_deref())
            }
            Task::Rename { files, new_name } => {
                check_name(new_name)?;
                let found = self.files(files, true, read_files)?;
                plan_rename(found, new_name)
            }
        }
    }

    /// The files a request means. An exact file name wins, so "notes.txt"
    /// doesn't also pick up "meeting notes.txt".
    fn files(
        &self,
        words: &str,
        renaming: bool,
        read_files: ReadFiles,
    ) -> Result<Vec<PathBuf>, String> {
        let exact = strip_small_words(words).to_lowercase();
        let mut found = find_files(self.roots, self.limits, |name, _, _| {
            let name = name.to_lowercase();
            name == exact
                || (renaming && Path::new(&name).file_stem().is_some_and(|s| s == &*exact))
        });
        if found.total == 0 && !found.timed_out {
            let query = read_files(words)?;
            found = find_files(self.roots, self.limits, |name, modified, size| {
                query.matches(name, modified, size)
            });
        }
        if found.timed_out {
            return Err("Looking for the files took too long, so the list may be incomplete. Try a smaller folder.".to_string());
        }
        if found.total == 0 {
            return Err(format!("{NO_MATCH} \"{words}\"."));
        }
        if found.total > found.paths.len() {
            return Err(format!(
                "That matches {}. macbar changes at most {} at a time, so try being more specific.",
                count_files(found.total),
                self.limits.max_results
            ));
        }
        found.paths.sort();
        Ok(found.paths)
    }

    fn folders_named(&self, name: &str) -> Result<Vec<PathBuf>, String> {
        find_folders(self.roots, self.limits, name)
            .ok_or("Looking for the folder took too long. Try a smaller folder.".to_string())
    }

    /// The one existing folder with this name.
    fn only_folder(&self, name: &str) -> Result<PathBuf, String> {
        let mut found = self.folders_named(name)?;
        match found.len() {
            0 => Err(format!(
                "There's no folder called \"{name}\" in the folders you chose."
            )),
            1 => Ok(found.remove(0)),
            _ => Err(several_folders(name, &found)),
        }
    }

    fn only_root(&self, folder: &str) -> Result<PathBuf, String> {
        match self.roots {
            [root] => Ok(root.clone()),
            _ => Err(format!(
                "Say where it should go, such as \"create {folder} in {}\".",
                self.roots
                    .first()
                    .map_or("Documents".into(), |r| file_name(r))
            )),
        }
    }

    fn plan_move(
        &self,
        files: Vec<PathBuf>,
        folder: &str,
        inside: Option<&str>,
    ) -> Result<Plan, String> {
        let parent = inside.map(|name| self.only_folder(name)).transpose()?;
        let mut existing = self.folders_named(folder)?;
        if let Some(parent) = &parent {
            existing.retain(|f| f.parent() == Some(parent));
        }
        let mut steps = Vec::new();
        let destination = match existing.len() {
            0 => {
                // A new folder goes in the chosen folder that holds the files.
                let holds_all = |root: &&PathBuf| files.iter().all(|f| f.starts_with(root));
                let parent = parent
                    .or_else(|| self.roots.iter().find(holds_all).cloned())
                    .map_or_else(|| self.only_root(folder), Ok)?;
                let path = parent.join(folder);
                if is_taken(&path) {
                    return Err(format!(
                        "{} already exists and isn't a normal folder.",
                        display_path(&path)
                    ));
                }
                steps.push(Step::CreateFolder(path.clone()));
                path
            }
            1 => existing.remove(0),
            _ => return Err(several_folders(folder, &existing)),
        };

        let mut changes = Changes::default();
        for from in files {
            if from.parent() == Some(&destination) {
                changes.skip(&from, "it's already there");
            } else if from.components().next() != destination.components().next() {
                changes.skip(&from, "it's on a different drive");
            } else {
                let to = destination.join(file_name(&from));
                changes.add(from, to);
            }
        }
        steps.extend(changes.steps);
        changes.steps = steps;
        let title = |count| format!("Move {count} into {}", file_name(&destination));
        changes.into_plan(title)
    }
}

/// Files to change, each checked so that nothing is ever replaced.
#[derive(Default)]
struct Changes {
    steps: Vec<Step>,
    skipped: Vec<Skipped>,
    /// Destinations already used in this plan. Windows ignores letter case.
    used: HashSet<String>,
}

impl Changes {
    fn skip(&mut self, file: &Path, reason: &'static str) {
        self.skipped.push(Skipped {
            name: file_name(file),
            reason: reason.to_string(),
        });
    }

    fn is_free(&self, to: &Path) -> bool {
        !is_taken(to) && !self.used.contains(&to.to_string_lossy().to_lowercase())
    }

    fn add(&mut self, from: PathBuf, to: PathBuf) {
        // A name that isn't valid text can't be shown properly for approval.
        if from.to_str().is_none() {
            self.skip(&from, "its name can't be shown properly");
        } else if fs::symlink_metadata(&from)
            .map_or(true, |m| m.file_attributes() & HIDDEN_OR_SYSTEM != 0)
        {
            self.skip(&from, "it's a hidden or system file");
        } else if from == to {
            self.skip(&from, "it already has that name");
        } else if self.used.contains(&to.to_string_lossy().to_lowercase())
            || !is_free_for(&from, &to)
        {
            self.skip(&from, "a file with that name is already there");
        } else {
            self.used.insert(to.to_string_lossy().to_lowercase());
            self.steps.push(Step::MoveFile { from, to });
        }
    }

    fn into_plan(self, title: impl Fn(String) -> String) -> Result<Plan, String> {
        let is_file = |s: &&Step| matches!(s, Step::MoveFile { .. });
        let count = self.steps.iter().filter(is_file).count();
        if count == 0 {
            let first = &self.skipped[0];
            let others = match self.skipped.len() - 1 {
                0 => String::new(),
                n => format!(" {n} more can't be changed either."),
            };
            return Err(format!(
                "Nothing to change. {}: {}.{others}",
                first.name, first.reason
            ));
        }
        Ok(Plan {
            title: title(count_files(count)),
            steps: self.steps,
            skipped: self.skipped,
            undoes: None,
        })
    }
}

/// Files stay where they are and keep their type. Several files get a number
/// each, skipping any number that is already in use.
fn plan_rename(files: Vec<PathBuf>, new_name: &str) -> Result<Plan, String> {
    let ending = |path: &Path| {
        path.extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default()
    };
    let same_type = files
        .iter()
        .all(|f| ending(f).to_lowercase() == ending(Path::new(new_name)).to_lowercase());
    let base = match Path::new(new_name).file_stem() {
        Some(stem) if same_type && !ending(Path::new(new_name)).is_empty() => {
            stem.to_string_lossy().into_owned()
        }
        _ => new_name.to_string(),
    };
    let numbered = files.len() > 1;
    let mut changes = Changes::default();
    let mut number = 0;
    for from in files {
        let folder = from.parent().unwrap_or(Path::new("")).to_path_buf();
        let to = if numbered {
            loop {
                number += 1;
                let to = folder.join(format!("{base} {number}{}", ending(&from)));
                if changes.is_free(&to) {
                    break to;
                }
            }
        } else {
            folder.join(format!("{base}{}", ending(&from)))
        };
        check_name(&file_name(&to))?;
        changes.add(from, to);
    }
    changes.into_plan(|count| format!("Rename {count}"))
}

fn several_folders(name: &str, found: &[PathBuf]) -> String {
    let list: Vec<String> = found.iter().take(3).map(|f| display_path(f)).collect();
    format!(
        "There's more than one folder called \"{name}\": {}. Say which folder it's inside.",
        list.join(", ")
    )
}

/// "the file called notes.txt" means "notes.txt".
fn strip_small_words(words: &str) -> &str {
    const SMALL: &[&str] = &["my", "the", "a", "file", "files", "called", "named"];
    let is_small = |w: &str| SMALL.contains(&w.to_lowercase().as_str());
    let mut text = words.trim().trim_matches(['"', '\'', '“', '”']);
    while let Some((first, rest)) = text.split_once(' ')
        && is_small(first)
    {
        text = rest.trim_start();
    }
    while let Some((rest, last)) = text.rsplit_once(' ')
        && is_small(last)
    {
        text = rest.trim_end();
    }
    text.trim_matches(['"', '\'', '“', '”'])
}

struct Pending {
    id: u64,
    plan: Plan,
    made: Instant,
}

/// Holds the one plan that is waiting for an answer.
#[derive(Default)]
pub struct PlanStore {
    inner: Mutex<Waiting>,
}

#[derive(Default)]
struct Waiting {
    /// Goes up with each request or cancel, so a request the user stopped
    /// can't put a plan on screen later.
    request: u64,
    last_id: u64,
    plan: Option<Pending>,
}

impl PlanStore {
    /// Call when a request comes in. It drops any earlier plan and returns a
    /// ticket for `propose`.
    pub fn begin(&self) -> u64 {
        let mut inner = self.lock();
        inner.plan = None;
        inner.request += 1;
        inner.request
    }

    /// Keeps a plan and returns what to show, unless its request was stopped
    /// or replaced in the meantime.
    pub fn propose(&self, ticket: u64, plan: Plan) -> Result<PlanView, String> {
        let mut inner = self.lock();
        if inner.request != ticket {
            return Err("Stopped.".to_string());
        }
        inner.last_id += 1;
        let view = PlanView {
            id: inner.last_id,
            title: plan.title.clone(),
            steps: plan.steps.iter().map(Step::view).collect(),
            skipped: plan.skipped.clone(),
        };
        inner.plan = Some(Pending {
            id: view.id,
            plan,
            made: Instant::now(),
        });
        Ok(view)
    }

    /// Hands over the plan the user approved. Each plan works once, and only
    /// if it is still the one on screen.
    pub fn approve(&self, id: u64) -> Result<Plan, String> {
        let mut inner = self.lock();
        match inner.plan.take_if(|p| p.id == id) {
            Some(p) if p.made.elapsed() < PLAN_LIFETIME => Ok(p.plan),
            _ => Err("That plan is no longer valid. Ask again to get a new one.".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.begin();
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Filters;
    use crate::search::tests::make_junction;
    use tempfile::TempDir;

    const LIMITS: Limits = Limits {
        max_results: 5,
        max_time: Duration::from_secs(30),
    };

    /// `Docs` is chosen; `Docs2` beside it is not.
    fn fixture(files: &[&str]) -> (TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        fs::create_dir_all(base.join("Docs2/Secret")).unwrap();
        fs::write(base.join("Docs2/Secret/tax.pdf"), "secret").unwrap();
        let docs = base.join("Docs");
        fs::create_dir(&docs).unwrap();
        for file in files {
            let path = docs.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, *file).unwrap();
        }
        (temp, docs)
    }

    /// Stands in for the model: every word must be in the file's name.
    fn by_words(words: &str) -> Result<Query, String> {
        Filters {
            name_words: words.split(' ').map(str::to_string).collect(),
            ..Filters::default()
        }
        .validate()
    }

    fn plan_in(roots: &[PathBuf], task: Task) -> Result<Plan, String> {
        Planner {
            roots,
            limits: &LIMITS,
        }
        .plan(&task, &by_words)
    }

    fn move_to(
        root: &Path,
        files: &str,
        folder: &str,
        inside: Option<&str>,
    ) -> Result<Plan, String> {
        plan_in(
            &[root.to_path_buf()],
            Task::Move {
                files: files.into(),
                folder: folder.into(),
                inside: inside.map(str::to_string),
            },
        )
    }

    fn rename(root: &Path, files: &str, new_name: &str) -> Result<Plan, String> {
        plan_in(
            &[root.to_path_buf()],
            Task::Rename {
                files: files.into(),
                new_name: new_name.into(),
            },
        )
    }

    /// Each file change as "old > new", relative to the chosen folder.
    fn changes(plan: &Plan, root: &Path) -> Vec<String> {
        let short = |p: &Path| {
            p.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        };
        plan.steps
            .iter()
            .map(|step| match step {
                Step::CreateFolder(path) => format!("new {}", short(path)),
                Step::MoveFile { from, to } => format!("{} > {}", short(from), short(to)),
            })
            .collect()
    }

    #[test]
    fn moving_uses_an_existing_folder_or_plans_a_new_one() {
        let (_temp, docs) = fixture(&["tax a.pdf", "sub/tax b.pdf", "Money/x.txt", "other.txt"]);
        let plan = move_to(&docs, "tax", "money", None).unwrap();
        assert_eq!(plan.title, "Move 2 files into Money");
        assert_eq!(
            changes(&plan, &docs),
            [
                "sub/tax b.pdf > Money/tax b.pdf",
                "tax a.pdf > Money/tax a.pdf"
            ]
        );
        let plan = move_to(&docs, "tax a.pdf", "New", Some("sub")).unwrap();
        assert_eq!(
            changes(&plan, &docs),
            ["new sub/New", "tax a.pdf > sub/New/tax a.pdf"]
        );
        // Planning changed nothing.
        assert!(!docs.join("sub/New").exists());
        assert!(docs.join("tax a.pdf").exists());
    }

    #[test]
    fn never_plans_to_replace_a_file() {
        let (_temp, docs) = fixture(&[
            "tax.pdf",
            "a/Tax.pdf",
            "b/tax.pdf",
            "Done/tax2.pdf",
            "tax2.pdf",
        ]);
        let plan = move_to(&docs, "tax", "Done", None).unwrap();
        // Three files would share one name, so only the first is moved.
        assert_eq!(changes(&plan, &docs), ["a/Tax.pdf > Done/Tax.pdf"]);
        assert_eq!(plan.skipped.len(), 4);
        fs::write(docs.join("other.pdf"), "x").unwrap();
        let error = rename(&docs, "other.pdf", "TAX").unwrap_err();
        assert!(error.contains("already there"), "{error}");
    }

    #[test]
    fn renaming_keeps_the_type_and_numbers_several_files() {
        let (_temp, docs) = fixture(&[
            "notes.txt",
            "meeting notes.txt",
            "img a.JPG",
            "img b.png",
            "Trip 1.JPG",
        ]);
        let one = rename(&docs, "the file notes.txt", "ideas").unwrap();
        assert_eq!(changes(&one, &docs), ["notes.txt > ideas.txt"]);
        let same_ending = rename(&docs, "notes", "ideas.txt").unwrap();
        assert_eq!(changes(&same_ending, &docs), ["notes.txt > ideas.txt"]);
        let several = rename(&docs, "img", "Trip").unwrap();
        assert_eq!(
            changes(&several, &docs),
            ["img a.JPG > Trip 2.JPG", "img b.png > Trip 3.png"]
        );
    }

    #[test]
    fn cannot_reach_outside_the_chosen_folder() {
        let (_temp, docs) = fixture(&["tax a.pdf"]);
        let outside = docs.parent().unwrap().join("Docs2");
        make_junction(&docs.join("Link"), &outside);
        // Folders outside, or behind a link, are never found.
        assert!(move_to(&docs, "tax a", "New", Some("Docs2")).is_err());
        assert!(move_to(&docs, "tax a", "New", Some("Secret")).is_err());
        assert!(move_to(&docs, "tax a", "Link", None).is_err());
        for name in [
            "..",
            r"..\Docs2",
            "../Docs2",
            r"C:\Windows",
            "C:",
            "a/b",
            ".",
        ] {
            assert!(move_to(&docs, "tax a", name, None).is_err(), "{name}");
            assert!(rename(&docs, "tax a.pdf", name).is_err(), "{name}");
        }
        // The file behind the link isn't touched either.
        let plan = move_to(&docs, "tax", "New", None).unwrap();
        assert_eq!(
            changes(&plan, &docs),
            ["new New", "tax a.pdf > New/tax a.pdf"]
        );
    }

    #[test]
    fn tricky_names_are_refused() {
        for name in [
            "",
            " ",
            "CON",
            "nul.txt",
            "com1",
            "LPT¹",
            "aux .txt",
            "a:b",
            "a?",
            "end.",
            "end ",
            " start",
            "gpj\u{202e}exe",
            "zero\u{200b}width",
            "line\nbreak",
            "tab\t",
            &"x".repeat(121),
        ] {
            assert!(check_name(name).is_err(), "{name:?}");
        }
        for name in [
            "Taxes",
            "2025 photos",
            "Été",
            "v1.2",
            "console",
            "com10",
            ".notes",
            "a & b's",
        ] {
            assert!(check_name(name).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn unclear_requests_are_refused() {
        let (_temp, docs) = fixture(&["a/Same/x.txt", "b/Same/y.txt", "tax.pdf"]);
        assert!(
            move_to(&docs, "tax", "Same", None)
                .unwrap_err()
                .contains("more than one")
        );
        assert!(move_to(&docs, "tax", "Same", Some("b")).is_ok());
        assert!(
            move_to(&docs, "zebra", "Same", Some("b"))
                .unwrap_err()
                .contains("No files")
        );
        assert!(
            plan_in(
                std::slice::from_ref(&docs),
                Task::CreateFolder {
                    folder: "a".into(),
                    inside: None
                }
            )
            .is_err()
        );
        // With two chosen folders, a new one needs a place.
        let other = docs.parent().unwrap().join("Docs2");
        let task = Task::CreateFolder {
            folder: "New".into(),
            inside: None,
        };
        assert!(plan_in(&[docs, other], task).unwrap_err().contains("where"));
    }

    #[test]
    fn too_many_files_are_refused_not_cut_short() {
        let names: Vec<String> = (0..6).map(|n| format!("tax {n}.pdf")).collect();
        let (_temp, docs) = fixture(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(
            move_to(&docs, "tax", "New", None)
                .unwrap_err()
                .contains("at most 5")
        );
    }

    #[test]
    fn hidden_files_are_left_alone() {
        let (_temp, docs) = fixture(&["tax a.pdf", "tax b.pdf"]);
        let hidden = std::process::Command::new("attrib")
            .arg("+h")
            .arg(display_path(&docs.join("tax b.pdf")))
            .status()
            .unwrap();
        assert!(hidden.success());
        let plan = move_to(&docs, "tax", "New", None).unwrap();
        assert_eq!(
            changes(&plan, &docs),
            ["new New", "tax a.pdf > New/tax a.pdf"]
        );
        assert_eq!(plan.skipped.len(), 1);
    }

    #[test]
    fn a_plan_can_be_approved_once_and_only_while_current() {
        let (_temp, docs) = fixture(&["tax.pdf"]);
        let store = PlanStore::default();
        let plan = move_to(&docs, "tax", "New", None).unwrap();
        let propose = |plan: &Plan| store.propose(store.begin(), plan.clone()).unwrap().id;
        let first = propose(&plan);
        let second = propose(&plan);
        assert!(store.approve(first).is_err());
        assert!(store.approve(second + 1).is_err());
        assert_eq!(store.approve(second), Ok(plan.clone()));
        assert!(store.approve(second).is_err());

        let cancelled = propose(&plan);
        store.cancel();
        assert!(store.approve(cancelled).is_err());

        let old = propose(&plan);
        store.lock().plan.as_mut().unwrap().made -= PLAN_LIFETIME;
        assert!(store.approve(old).is_err());
    }

    #[test]
    fn a_stopped_request_cannot_bring_up_a_plan_later() {
        let (_temp, docs) = fixture(&["tax.pdf"]);
        let store = PlanStore::default();
        let plan = move_to(&docs, "tax", "New", None).unwrap();
        let stopped = store.begin();
        store.cancel();
        assert!(store.propose(stopped, plan.clone()).is_err());

        // A slow, older request must not replace the newer one's plan.
        let (slow, newer) = (store.begin(), store.begin());
        let shown = store.propose(newer, plan.clone()).unwrap().id;
        assert!(store.propose(slow, plan.clone()).is_err());
        assert_eq!(store.approve(shown), Ok(plan));
    }
}
