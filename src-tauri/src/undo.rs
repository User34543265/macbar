//! Plans how to undo the last change, using the action log.
//!
//! Undoing only moves files back or gives them their old names, and it is shown
//! for approval like any other plan. Folders macbar made stay where they are,
//! because removing one would be deleting.

use crate::action_log::{Event, Record};
use crate::apply::{is_real_and_chosen, is_same_file};
use crate::folders::display_path;
use crate::plan::{Plan, Skipped, Step, file_name, is_taken};
use std::path::{Path, PathBuf};

const FOLDER_STAYS: &str = "this folder stays, because macbar can't delete";

/// What is left to undo from one approved plan.
struct Batch<'a> {
    id: i64,
    title: &'a str,
    /// Oldest first, as (old place, new place).
    moved: Vec<(&'a Path, &'a Path)>,
    folders: Vec<&'a Path>,
}

/// Works out what each earlier plan changed, minus anything already undone.
fn history(records: &[Record]) -> Vec<Batch<'_>> {
    let mut batches: Vec<Batch> = Vec::new();
    for record in records {
        if let Some(original) = record.undoes {
            // An undo isn't a change to undo. It cancels out earlier ones.
            if let (Event::Done, Step::MoveFile { from, to }) = (&record.event, &record.step)
                && let Some(batch) = batches.iter_mut().find(|b| b.id == original)
            {
                batch.moved.retain(|m| *m != (to.as_path(), from.as_path()));
            }
            continue;
        }
        if batches.last().is_none_or(|b| b.id != record.batch) {
            batches.push(Batch {
                id: record.batch,
                title: &record.title,
                moved: Vec::new(),
                folders: Vec::new(),
            });
        }
        let Some(batch) = batches.last_mut() else {
            continue;
        };
        // A step that started counts even if macbar was cut off before noting
        // the result. Whether it happened is checked on the disk below.
        match (&record.event, &record.step) {
            (Event::Started, Step::MoveFile { from, to }) => batch.moved.push((from, to)),
            (Event::Started, Step::CreateFolder(path)) => batch.folders.push(path),
            (Event::Failed { .. }, Step::MoveFile { from, to }) => {
                batch.moved.retain(|m| *m != (from.as_path(), to.as_path()));
            }
            (Event::Failed { .. }, Step::CreateFolder(path)) => {
                batch.folders.retain(|f| f != path);
            }
            (Event::Done, _) => {}
        }
    }
    batches
}

/// Plans to undo the newest change that can still be undone. The log is only a
/// record of names, so every path is checked against the chosen folders again.
pub fn plan_undo(records: &[Record], roots: &[PathBuf]) -> Result<Plan, String> {
    let batches = history(records);
    // Problems that stop a newer change from being undone.
    let mut blocked: Vec<Skipped> = Vec::new();
    for (age, batch) in batches.iter().rev().enumerate() {
        let mut steps = Vec::new();
        let mut skipped = Vec::new();
        for &(old, new) in batch.moved.iter().rev() {
            if !is_taken(new) && is_taken(old) {
                // It's already back, or it never moved.
                continue;
            }
            match can_go_back(old, new, roots) {
                Ok(()) => steps.push(Step::MoveFile {
                    from: new.to_path_buf(),
                    to: old.to_path_buf(),
                }),
                Err(reason) => skipped.push(Skipped {
                    name: file_name(new),
                    reason,
                }),
            }
        }
        let newest = age == 0;
        if !steps.is_empty() || (newest && batch.moved.is_empty()) {
            let there = batch.folders.iter().filter(|f| is_taken(f));
            skipped.extend(there.map(|folder| Skipped {
                name: file_name(folder),
                reason: FOLDER_STAYS.to_string(),
            }));
        }
        blocked.extend(skipped);
        if !steps.is_empty() {
            return Ok(Plan {
                title: format!("Undo: {}", batch.title),
                steps,
                skipped: blocked,
                undoes: Some(batch.id),
            });
        }
    }
    Err(match blocked.first() {
        None => "There's nothing to undo.".to_string(),
        Some(first) => format!(
            "There's nothing macbar can undo. {}: {}.",
            first.name, first.reason
        ),
    })
}

fn can_go_back(old: &Path, new: &Path, roots: &[PathBuf]) -> Result<(), String> {
    is_same_file(new, roots).map_err(|why| format!("it {why}"))?;
    let folder = old.parent().unwrap_or(Path::new(""));
    is_real_and_chosen(folder, roots)
        .map_err(|why| format!("its old folder {} {why}", display_path(folder)))?;
    if crate::plan::is_free_for(new, old) {
        Ok(())
    } else {
        Err("another file now has its old name".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action_log::ActionLog;
    use crate::apply::apply;
    use std::fs;
    use tempfile::TempDir;

    struct Fixture {
        _temp: TempDir,
        docs: PathBuf,
        log_file: PathBuf,
        log: ActionLog,
    }

    fn fixture(files: &[&str]) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let docs = base.join("Docs");
        fs::create_dir(&docs).unwrap();
        for file in files {
            fs::write(docs.join(file), *file).unwrap();
        }
        let log_file = base.join("actions.jsonl");
        Fixture {
            _temp: temp,
            docs,
            log: ActionLog::new(log_file.clone()),
            log_file,
        }
    }

    impl Fixture {
        /// Applies steps written as "a.txt > Done/a.txt" or "new Done".
        fn run(&self, title: &str, steps: &[&str]) {
            let steps = steps
                .iter()
                .map(|s| match s.split_once(" > ") {
                    Some((from, to)) => Step::MoveFile {
                        from: self.path(from),
                        to: self.path(to),
                    },
                    None => Step::CreateFolder(self.path(s.trim_start_matches("new "))),
                })
                .collect();
            let plan = Plan {
                title: title.into(),
                steps,
                skipped: Vec::new(),
                undoes: None,
            };
            let outcome = apply(&plan, std::slice::from_ref(&self.docs), &self.log).unwrap();
            assert_eq!(outcome.problems, []);
        }

        fn path(&self, name: &str) -> PathBuf {
            self.docs.join(name.replace('/', "\\"))
        }

        fn plan(&self) -> Result<Plan, String> {
            plan_undo(&self.log.read().unwrap(), std::slice::from_ref(&self.docs))
        }

        fn undo(&self) -> String {
            let plan = self.plan().unwrap();
            apply(&plan, std::slice::from_ref(&self.docs), &self.log).unwrap();
            plan.title
        }

        fn has(&self, name: &str) -> bool {
            fs::read_dir(self.path(name).parent().unwrap())
                .is_ok_and(|d| d.flatten().any(|e| e.path() == self.path(name)))
        }
    }

    #[test]
    fn undoes_changes_newest_first_until_none_are_left() {
        let f = fixture(&["a.txt", "b.txt"]);
        f.run(
            "Move",
            &["new Done", "a.txt > Done/a.txt", "b.txt > Done/b.txt"],
        );
        f.run("Rename", &["Done/a.txt > Done/c.txt"]);
        let before = fs::read_to_string(&f.log_file).unwrap();

        assert_eq!(f.undo(), "Undo: Rename");
        assert!(f.has("Done/a.txt"));
        let plan = f.plan().unwrap();
        assert_eq!(plan.skipped[0].reason, FOLDER_STAYS);
        assert_eq!(f.undo(), "Undo: Move");
        assert_eq!(fs::read_to_string(f.path("a.txt")).unwrap(), "a.txt");
        assert!(f.has("b.txt") && !f.has("Done/a.txt"));
        // The folder isn't deleted, and an undo is never undone.
        assert!(f.path("Done").is_dir());
        assert_eq!(f.plan().unwrap_err(), "There's nothing to undo.");
        // The log is only ever added to.
        assert!(
            fs::read_to_string(&f.log_file)
                .unwrap()
                .starts_with(&before)
        );
    }

    #[test]
    fn never_replaces_a_new_file_with_the_old_name() {
        let f = fixture(&["a.txt", "b.txt"]);
        f.run(
            "Move",
            &["new Done", "a.txt > Done/a.txt", "b.txt > Done/b.txt"],
        );
        fs::write(f.path("a.txt"), "newer").unwrap();
        let plan = f.plan().unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.skipped[0].name, "a.txt");
        f.undo();
        assert_eq!(fs::read_to_string(f.path("a.txt")).unwrap(), "newer");
        assert_eq!(fs::read_to_string(f.path("Done/a.txt")).unwrap(), "a.txt");
        // Once the name is free, the rest can still be undone.
        fs::remove_file(f.path("a.txt")).unwrap();
        f.undo();
        assert_eq!(fs::read_to_string(f.path("a.txt")).unwrap(), "a.txt");
    }

    #[test]
    fn a_change_that_cannot_be_undone_does_not_block_older_ones() {
        let f = fixture(&["a.txt", "b.txt"]);
        f.run("First", &["a.txt > a2.txt"]);
        f.run("Second", &["b.txt > b2.txt"]);
        fs::remove_file(f.path("b2.txt")).unwrap();
        let plan = f.plan().unwrap();
        assert_eq!(plan.title, "Undo: First");
        assert_eq!(plan.skipped[0].name, "b2.txt");
    }

    #[test]
    fn a_new_folder_alone_cannot_be_undone() {
        let f = fixture(&["a.txt"]);
        f.run("Folder", &["new Empty"]);
        assert!(f.plan().unwrap_err().contains("can't delete"));
        assert!(f.path("Empty").is_dir());
    }

    #[test]
    fn recovers_when_macbar_was_cut_off() {
        let f = fixture(&["a.txt", "b.txt", "c.txt"]);
        f.run("Move", &["a.txt > a2.txt", "b.txt > b2.txt"]);
        // Drop the last result, and leave half a line behind.
        let text = fs::read_to_string(&f.log_file).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        let last = lines.pop().unwrap();
        fs::write(
            &f.log_file,
            format!("{}\n{}", lines.join("\n"), &last[..20]),
        )
        .unwrap();
        assert_eq!(f.plan().unwrap().steps.len(), 2);
        // The next entry must not be lost to the half line.
        f.run("Next", &["c.txt > c2.txt"]);
        assert_eq!(f.undo(), "Undo: Next");
        assert_eq!(f.undo(), "Undo: Move");
        assert!(f.has("a.txt") && f.has("b.txt") && f.has("c.txt"));
    }

    #[test]
    fn a_changed_log_cannot_reach_outside_the_chosen_folders() {
        let f = fixture(&["a.txt"]);
        f.run("Move", &["a.txt > b.txt"]);
        let secret = f.docs.parent().unwrap().join("secret.txt");
        fs::write(&secret, "secret").unwrap();
        for (from, to) in [
            ("Docs\\\\\\\\a.txt", "a.txt"),
            ("Docs\\\\\\\\b.txt", "secret.txt"),
        ] {
            let real = fs::read_to_string(&f.log_file).unwrap();
            let changed = real.replace(&from.replace("\\\\\\\\", "\\\\"), to);
            assert_ne!(real, changed);
            fs::write(&f.log_file, changed).unwrap();
            assert!(f.plan().is_err());
            fs::write(&f.log_file, real).unwrap();
        }
        // Nor can a folder that's no longer chosen be changed.
        assert!(plan_undo(&f.log.read().unwrap(), &[]).is_err());
    }

    #[test]
    fn changing_only_capital_letters_works_both_ways() {
        let f = fixture(&["notes.txt"]);
        f.run("Rename", &["notes.txt > NOTES.txt"]);
        assert!(f.has("NOTES.txt"));
        f.undo();
        assert!(f.has("notes.txt") && !f.has("NOTES.txt"));
    }
}
