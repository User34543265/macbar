//! A record of every change macbar makes, so it can be checked and undone.
//!
//! It is a text file with one JSON entry per line, and it is only ever added
//! to. It stays on this PC, in macbar's settings folder.

use crate::plan::Step;
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use time::OffsetDateTime;

#[derive(Clone, Debug, Serialize)]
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
    #[serde(flatten)]
    event: Event,
    step: &'a Step,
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
}

impl ActionLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_batch: Mutex::new(0),
        }
    }

    pub fn begin<'a>(&'a self, title: &'a str) -> Result<Batch<'a>, String> {
        let mut id = self
            .last_batch
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let now = OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
        *id = (*id + 1).max(i64::try_from(now).unwrap_or(0));
        let error =
            |e: std::io::Error| format!("Nothing was changed: the action log can't be opened: {e}");
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder).map_err(error)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(error)?;
        Ok(Batch { file, id, title })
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
