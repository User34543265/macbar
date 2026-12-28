//! A record of every change macbar makes, so it can be checked and undone.
//!
//! It is a text file with one JSON entry per line, and it is only ever added
//! to. It stays on this PC, in macbar's settings folder.

use crate::plan::Step;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use time::OffsetDateTime;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Started,
    Done,
    Failed { why: String },
}

#[derive(Serialize)]
struct Entry<'a> {
    /// The same for every step of one approved plan.
    batch: i64,
    /// Local time, for people reading the log.
    time: String,
    title: &'a str,
    /// For an undo, the batch it reverses.
    #[serde(skip_serializing_if = "Option::is_none")]
    undoes: Option<i64>,
    #[serde(flatten)]
    event: Event,
    step: &'a Step,
}

/// An entry read back from the log.
#[derive(Debug, Deserialize)]
pub struct Record {
    pub batch: i64,
    pub title: String,
    pub undoes: Option<i64>,
    #[serde(flatten)]
    pub event: Event,
    pub step: Step,
}

pub struct ActionLog {
    path: PathBuf,
    /// Held for a whole plan, so two can't run at once. It remembers the last
    /// batch number.
    last_batch: Mutex<i64>,
}

/// One approved plan being written to the log.
pub struct Batch<'a> {
    file: File,
    id: MutexGuard<'a, i64>,
    title: &'a str,
    undoes: Option<i64>,
}

impl ActionLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_batch: Mutex::new(0),
        }
    }

    /// Every entry, oldest first. A line cut short by a crash is skipped.
    pub fn read(&self) -> Result<Vec<Record>, String> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(bytes
                .split(|b| *b == b'\n')
                .filter_map(|line| serde_json::from_slice(line).ok())
                .collect()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("The action log can't be read: {e}")),
        }
    }

    pub fn begin<'a>(&'a self, title: &'a str, undoes: Option<i64>) -> Result<Batch<'a>, String> {
        let mut id = self
            .last_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
        // Higher than any earlier number, even if the PC's clock went back.
        let used = self
            .read()
            .map_err(|e| format!("Nothing was changed. {e}"))?;
        let highest = used.iter().map(|r| r.batch).max().unwrap_or(0).max(*id);
        *id = highest
            .saturating_add(1)
            .max(i64::try_from(now).unwrap_or(0));
        let error =
            |e: std::io::Error| format!("Nothing was changed: the action log can't be opened: {e}");
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder).map_err(error)?;
        }
        let cut_short = fs::read(&self.path).is_ok_and(|b| b.last().is_some_and(|c| *c != b'\n'));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(error)?;
        if cut_short {
            file.write_all(b"\n").map_err(error)?;
        }
        Ok(Batch {
            file,
            id,
            title,
            undoes,
        })
    }
}

impl Batch<'_> {
    /// Adds an entry and waits until it is really on the disk.
    pub fn write(&mut self, step: &Step, event: Event) -> Result<(), String> {
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let entry = Entry {
            batch: *self.id,
            time: format!(
                "{} {:02}:{:02}:{:02}",
                now.date(),
                now.hour(),
                now.minute(),
                now.second()
            ),
            title: self.title,
            undoes: self.undoes,
            event,
            step,
        };
        let mut line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.sync_data())
            .map_err(|e| e.to_string())
    }
}
