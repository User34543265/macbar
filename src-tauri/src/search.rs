//! Read-only file search. It looks at names, dates and sizes, never contents,
//! and only inside the folders it is given.

use crate::folders::display_path;
use crate::loose::{Loose, MAX_EXTRA_WORDS, NameWords, Order};
use crate::requests::describes_type;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use time::{Date, Month, UtcOffset};

const MAX_WORDS: usize = 10;
const MAX_WORD_CHARS: usize = 100;
const MAX_EXTENSIONS: usize = 20;
const MAX_EXTENSION_CHARS: usize = 15;
/// Close matches fill in for loose wording, so a few are enough.
const MAX_CLOSE: usize = 30;
const MAX_PARTIAL: usize = 10;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// People often remember the wrong one of these.
const DOCUMENTS: &[&str] = &["pdf", "docx", "doc", "odt", "rtf", "txt", "md"];

/// Filters as they arrive from outside. Unknown fields are refused, and there
/// is deliberately no way to name a folder here.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Filters {
    pub name_words: Vec<String>,
    pub extensions: Vec<String>,
    pub modified_after: Option<String>,
    pub modified_before: Option<String>,
    pub min_size_bytes: Option<u64>,
    pub max_size_bytes: Option<u64>,
    /// Without this, every filter must match exactly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loose: Option<Loose>,
}

/// Filters that have been checked and are ready to use.
#[derive(Debug)]
pub struct Query {
    name_words: Vec<String>,
    extensions: Vec<String>,
    /// Start of the first day, in local time.
    from: Option<SystemTime>,
    /// Start of the day after the last one, so the last day is included.
    until: Option<SystemTime>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    loose: Option<Loose>,
}

/// How well a file fits a loose search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fit {
    kind: FitKind,
    score: u32,
    /// The name has a word from the request that the model left out.
    hinted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FitKind {
    Exact,
    /// Something had to be stretched, such as the date or a similar word.
    Close,
    /// Only part of the description fits. Shown if there is nothing better.
    Partial,
}

pub struct Limits {
    pub max_results: usize,
    pub max_time: Duration,
}

#[derive(Debug, Serialize)]
pub struct FileHit {
    name: String,
    folder: String,
    /// Milliseconds since 1970, the form JavaScript dates use.
    modified_ms: Option<u64>,
    size_bytes: u64,
    close: bool,
}

#[derive(Debug, Serialize)]
pub struct SearchResults {
    /// In the order asked for, normally newest first, then close matches.
    files: Vec<FileHit>,
    /// How many files matched, including any beyond the result limit. Close
    /// matches aren't counted.
    total: usize,
    timed_out: bool,
    /// Folders Windows wouldn't let us read.
    unreadable_folders: usize,
    /// Chosen folders that are missing or now lead somewhere else.
    unavailable: Vec<String>,
}

struct Candidate {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
    fit: Fit,
}

impl Filters {
    pub fn validate(self) -> Result<Query, String> {
        let name_words = clean(self.name_words, |w| w.to_lowercase());
        if name_words.len() > MAX_WORDS {
            return Err(format!("Use at most {MAX_WORDS} words."));
        }
        if name_words
            .iter()
            .any(|w| w.chars().count() > MAX_WORD_CHARS || w.chars().any(char::is_control))
        {
            return Err("One of the words is too long or has invalid characters.".to_string());
        }

        let extensions = clean(self.extensions, |e| {
            e.trim_start_matches('.').to_ascii_lowercase()
        });
        if extensions.len() > MAX_EXTENSIONS {
            return Err(format!("Use at most {MAX_EXTENSIONS} file types."));
        }
        if let Some(bad) = extensions.iter().find(|e| {
            e.len() > MAX_EXTENSION_CHARS || !e.chars().all(|c| c.is_ascii_alphanumeric())
        }) {
            return Err(format!(
                "\"{bad}\" isn't a file type. Try something like pdf."
            ));
        }

        let after = self.modified_after.as_deref().map(parse_date).transpose()?;
        let before = self
            .modified_before
            .as_deref()
            .map(parse_date)
            .transpose()?;
        if let (Some(after), Some(before)) = (after, before)
            && after > before
        {
            return Err("The first date is after the last date.".to_string());
        }
        if let (Some(min), Some(max)) = (self.min_size_bytes, self.max_size_bytes)
            && min > max
        {
            return Err("The smallest size is bigger than the largest size.".to_string());
        }

        if let Some(loose) = &self.loose {
            let mut words = loose.similar.iter().chain(&loose.hints);
            if loose.similar.len() > MAX_EXTRA_WORDS
                || loose.hints.len() > MAX_EXTRA_WORDS
                || words.any(|w| {
                    w.is_empty()
                        || w.chars().count() > MAX_WORD_CHARS
                        || !w.chars().all(char::is_alphanumeric)
                })
            {
                return Err("That description can't be used. Try rewording it.".to_string());
            }
        }

        let query = Query {
            name_words,
            extensions,
            from: after.map(local_midnight).transpose()?,
            until: before
                .map(|day| local_midnight(day.next_day().ok_or("That date is too late.")?))
                .transpose()?,
            min_size: self.min_size_bytes,
            max_size: self.max_size_bytes,
            loose: self.loose,
        };
        if query.is_empty() {
            return Err("Add at least one filter.".to_string());
        }
        Ok(query)
    }
}

impl Query {
    fn is_empty(&self) -> bool {
        self.name_words.is_empty()
            && self.extensions.is_empty()
            && self.from.is_none()
            && self.until.is_none()
            && self.min_size.is_none()
            && self.max_size.is_none()
            // "my newest files" has only an order.
            && self.loose.is_none()
    }

    /// Every filter that is set has to match.
    pub fn matches(&self, name: &str, modified: Option<SystemTime>, size: u64) -> bool {
        let name = name.to_lowercase();
        let extension = Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();

        self.name_words.iter().all(|word| name.contains(word))
            && (self.extensions.is_empty() || self.extensions.contains(&extension))
            && self
                .from
                .is_none_or(|from| modified.is_some_and(|m| m >= from))
            && self
                .until
                .is_none_or(|until| modified.is_some_and(|m| m < until))
            && self.min_size.is_none_or(|min| size >= min)
            && self.max_size.is_none_or(|max| size <= max)
    }

    fn order(&self) -> Order {
        self.loose.as_ref().map_or(Order::Newest, |l| l.order)
    }

    /// Like `matches`, but a loose search also accepts files that nearly fit.
    /// `folders` is the part of the path below the chosen folder.
    fn fit(
        &self,
        name: &str,
        folders: &str,
        modified: Option<SystemTime>,
        size: u64,
    ) -> Option<Fit> {
        let Some(loose) = &self.loose else {
            let exact = Fit {
                kind: FitKind::Exact,
                score: 0,
                hinted: false,
            };
            return self.matches(name, modified, size).then_some(exact);
        };
        let path = Path::new(name);
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let (words, folders) = (NameWords::new(&stem), NameWords::new(folders));

        let strengths: Vec<u32> = self
            .name_words
            .iter()
            .map(|word| {
                if words.has(word) {
                    10
                } else if folders.has(word) {
                    7
                } else if words.nearly_has(word) {
                    8
                } else if describes_type(word, &extension) {
                    // "budget sheet" fits budget.xlsx.
                    7
                } else {
                    0
                }
            })
            .collect();
        let wanted = strengths.len();
        let direct = strengths.iter().filter(|s| **s > 0).count();
        let similar = loose.similar.iter().filter(|w| words.has(w)).count();
        let stand_ins = similar.min(wanted - direct);
        // Half the words are enough, because descriptions include words that
        // aren't in the name.
        let enough_words = direct + stand_ins >= wanted.div_ceil(2);
        let hints = loose.hints.iter().filter(|w| words.has(w)).count();
        if !enough_words && direct + stand_ins + hints == 0 {
            return None;
        }
        let all_words = wanted > 0 && direct + stand_ins == wanted;

        let year_in_name = loose.year.is_some_and(|y| words.has(&y.to_string()));
        let off_by = if year_in_name {
            Some(Duration::ZERO)
        } else {
            self.days_off(modified)
        };
        let size_fits = self.min_size.is_none_or(|min| size >= min)
            && self.max_size.is_none_or(|max| size <= max);
        let size_nearly = self.min_size.is_none_or(|min| size >= min / 5 * 4)
            && self
                .max_size
                .is_none_or(|max| size <= max.saturating_add(max / 4));
        let type_fits = self.extensions.is_empty() || self.extensions.contains(&extension);
        let is_document = |e: &str| DOCUMENTS.contains(&e);
        let type_nearly = is_document(&extension) && self.extensions.iter().any(|e| is_document(e));

        // Getting one detail wrong is fine if the words all fit.
        let mut wrong = 0;
        let mut penalty = 0;
        match off_by {
            Some(Duration::ZERO) => {}
            Some(off) if off <= self.date_slack() => penalty += 4,
            _ => {
                wrong += 1;
                penalty += 12;
            }
        }
        if !type_fits {
            wrong += if type_nearly { 1 } else { 2 };
            penalty += 8;
        }
        if !size_fits {
            wrong += u32::from(!size_nearly);
            penalty += 4;
        }
        let kind = if enough_words && wrong <= u32::from(all_words) {
            if penalty > 0 || strengths.iter().any(|s| *s < 10) {
                FitKind::Close
            } else {
                FitKind::Exact
            }
        } else if wanted > 0 && wrong <= 1 {
            FitKind::Partial
        } else {
            return None;
        };

        // Screenshots are pictures too, but rarely the ones people mean.
        let unlikely = u32::from(words.has("screenshot"));
        let points = strengths.iter().sum::<u32>() + 6 * stand_ins as u32 + 3 * hints as u32;
        Some(Fit {
            kind,
            score: (100 + points).saturating_sub(penalty + unlikely),
            hinted: hints > 0,
        })
    }

    /// How far a file's date is outside the range, or None if it has no date.
    fn days_off(&self, modified: Option<SystemTime>) -> Option<Duration> {
        if self.from.is_none() && self.until.is_none() {
            return Some(Duration::ZERO);
        }
        let modified = modified?;
        let early = self
            .from
            .and_then(|from| from.duration_since(modified).ok())
            .unwrap_or_default();
        let late = match self.until {
            Some(until) if modified >= until => {
                modified.duration_since(until).unwrap_or_default() + Duration::from_secs(1)
            }
            _ => Duration::ZERO,
        };
        Some(early.max(late))
    }

    /// Dates people give are rougher the longer they are: a few days for a
    /// week, a month or two for a year.
    fn date_slack(&self) -> Duration {
        match (self.from, self.until) {
            (Some(from), Some(until)) => {
                (until.duration_since(from).unwrap_or_default() / 2).clamp(3 * DAY, 60 * DAY)
            }
            _ => 14 * DAY,
        }
    }
}

/// Collects the files that fit, keeping only the best ones.
struct Found<'a> {
    query: &'a Query,
    max_results: usize,
    exact: Vec<Candidate>,
    close: Vec<Candidate>,
    partial: Vec<Candidate>,
    /// How many fit exactly, including any not kept.
    total: usize,
    /// How many of those are hinted.
    hinted: usize,
}

impl<'a> Found<'a> {
    fn new(query: &'a Query, max_results: usize) -> Self {
        Self {
            query,
            max_results,
            exact: Vec::new(),
            close: Vec::new(),
            partial: Vec::new(),
            total: 0,
            hinted: 0,
        }
    }

    fn consider(
        &mut self,
        roots: &[PathBuf],
        path: PathBuf,
        modified: Option<SystemTime>,
        size: u64,
    ) {
        let text = |part: Option<&OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
        let folders = path
            .parent()
            .and_then(|p| roots.iter().find_map(|root| p.strip_prefix(root).ok()));
        let folders = text(folders.map(Path::as_os_str));
        let Some(fit) = self
            .query
            .fit(&text(path.file_name()), &folders, modified, size)
        else {
            return;
        };
        let (list, limit) = match fit.kind {
            FitKind::Exact => {
                self.total += 1;
                self.hinted += usize::from(fit.hinted);
                (&mut self.exact, self.max_results)
            }
            FitKind::Close => (&mut self.close, MAX_CLOSE),
            FitKind::Partial => (&mut self.partial, MAX_PARTIAL),
        };
        list.push(Candidate {
            path,
            modified,
            size,
            fit,
        });
        // Keep memory use small when a huge number of files match.
        if list.len() >= limit.saturating_mul(4).max(64) {
            keep_best(list, self.query.order(), limit);
        }
    }

    /// Returns the files to show, and the number of exact matches.
    fn finish(mut self) -> (Vec<Candidate>, usize) {
        let order = self.query.order();
        keep_best(&mut self.exact, order, self.max_results);
        keep_best(&mut self.close, order, MAX_CLOSE);
        // Without a topic, close matches only help when nothing else fits.
        let has_topic = !self.query.name_words.is_empty();
        if self.total > self.exact.len() || (self.total > 0 && !has_topic) {
            self.close.clear();
        }
        // The model can miss the topic of a short request, such as "that tax
        // PDF". Then the files with that word are the ones that were meant.
        if !has_topic && self.hinted > 0 {
            let (named, mut others): (Vec<_>, Vec<_>) =
                self.exact.into_iter().partition(|f| f.fit.hinted);
            others.truncate(MAX_CLOSE);
            for file in &mut others {
                file.fit.kind = FitKind::Close;
            }
            (self.exact, self.close, self.total) = (named, others, self.hinted);
        }
        self.exact.append(&mut self.close);
        if self.exact.is_empty() {
            keep_best(&mut self.partial, order, MAX_PARTIAL);
            self.exact.append(&mut self.partial);
        }
        (self.exact, self.total)
    }
}

/// Searches the given folders, which must be real (canonical) paths.
pub fn search(roots: &[PathBuf], query: &Query, limits: &Limits) -> SearchResults {
    let mut found = Found::new(query, limits.max_results);
    let walk = walk(roots, limits, |entry, details| {
        if !details.is_dir() {
            found.consider(roots, entry.path(), details.modified().ok(), details.len());
        }
    });
    let (files, total) = found.finish();

    let mut results = SearchResults {
        files: Vec::new(),
        total,
        timed_out: walk.timed_out,
        unreadable_folders: walk.unreadable_folders,
        unavailable: walk.unavailable,
    };
    for file in files {
        // Last check before anything is shown: where does this file really live?
        if is_really_inside(&file.path, &walk.usable_roots) {
            results.files.push(file.into_hit());
        } else if file.fit.kind == FitKind::Exact {
            results.total -= 1;
        }
    }
    results
}

/// Real paths, for planning changes. These never leave Rust.
pub struct FoundFiles {
    pub paths: Vec<PathBuf>,
    /// How many matched, including any beyond the limit.
    pub total: usize,
    pub timed_out: bool,
}

/// Finds files in any order, with the same rules as `search`.
pub fn find_files(
    roots: &[PathBuf],
    limits: &Limits,
    wanted: impl Fn(&str, Option<SystemTime>, u64) -> bool,
) -> FoundFiles {
    let mut paths = Vec::new();
    let mut total = 0;
    let walk = walk(roots, limits, |entry, details| {
        let name = entry.file_name();
        if !details.is_dir()
            && wanted(
                &name.to_string_lossy(),
                details.modified().ok(),
                details.len(),
            )
        {
            total += 1;
            if paths.len() < limits.max_results {
                paths.push(entry.path());
            }
        }
    });
    let before = paths.len();
    paths.retain(|path| is_really_inside(path, &walk.usable_roots));
    FoundFiles {
        total: total - (before - paths.len()),
        paths,
        timed_out: walk.timed_out,
    }
}

/// Finds folders by name, including the chosen folders themselves. Returns
/// None if it ran out of time.
pub fn find_folders(roots: &[PathBuf], limits: &Limits, name: &str) -> Option<Vec<PathBuf>> {
    let name = name.to_lowercase();
    let mut found = Vec::new();
    let walk = walk(roots, limits, |entry, details| {
        if details.is_dir() && entry.file_name().to_string_lossy().to_lowercase() == name {
            found.push(entry.path());
        }
    });
    if walk.timed_out {
        return None;
    }
    found.retain(|path| is_really_inside(path, &walk.usable_roots));
    let is_named = |r: &&&PathBuf| {
        r.file_name()
            .is_some_and(|n| n.to_string_lossy().to_lowercase() == name)
    };
    found.extend(
        walk.usable_roots
            .iter()
            .filter(is_named)
            .map(|r| r.to_path_buf()),
    );
    found.sort();
    Some(found)
}

struct Walk<'a> {
    usable_roots: Vec<&'a PathBuf>,
    timed_out: bool,
    unreadable_folders: usize,
    unavailable: Vec<String>,
}

/// Visits every file and folder inside the roots, without following links.
fn walk<'a>(
    roots: &'a [PathBuf],
    limits: &Limits,
    mut visit: impl FnMut(&fs::DirEntry, &fs::Metadata),
) -> Walk<'a> {
    let started = Instant::now();
    let mut walk = Walk {
        usable_roots: Vec::new(),
        timed_out: false,
        unreadable_folders: 0,
        unavailable: Vec::new(),
    };
    for root in roots {
        // If a chosen folder was swapped for a link, it now resolves to a
        // different place, which the user never chose.
        if fs::canonicalize(root).is_ok_and(|real| real == *root) {
            walk.usable_roots.push(root);
        } else {
            walk.unavailable.push(display_path(root));
        }
    }

    let mut pending: Vec<PathBuf> = walk.usable_roots.iter().map(|r| r.to_path_buf()).collect();
    while let Some(folder) = pending.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            walk.unreadable_folders += 1;
            continue;
        };
        for entry in entries.flatten() {
            if started.elapsed() >= limits.max_time {
                walk.timed_out = true;
                return walk;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            // Never follow links. On Windows this also covers junctions.
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push(entry.path());
            }
            if let Ok(details) = entry.metadata() {
                visit(&entry, &details);
            }
        }
    }
    walk
}

fn is_really_inside(path: &Path, roots: &[&PathBuf]) -> bool {
    fs::canonicalize(path).is_ok_and(|real| roots.iter().any(|root| real.starts_with(root)))
}

/// The best fit first, then the order asked for. In an exact search every file
/// fits equally well.
fn keep_best(found: &mut Vec<Candidate>, order: Order, count: usize) {
    found.sort_by(|a, b| {
        let by_order = match order {
            Order::Newest => Reverse(a.modified).cmp(&Reverse(b.modified)),
            Order::Oldest => a.modified.cmp(&b.modified),
            Order::Largest => Reverse(a.size).cmp(&Reverse(b.size)),
            Order::Smallest => a.size.cmp(&b.size),
        };
        Reverse(a.fit.score)
            .cmp(&Reverse(b.fit.score))
            .then(by_order)
            .then_with(|| a.path.cmp(&b.path))
    });
    found.truncate(count);
}

impl Candidate {
    fn into_hit(self) -> FileHit {
        FileHit {
            name: self
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folder: self.path.parent().map(display_path).unwrap_or_default(),
            modified_ms: self
                .modified
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| u64::try_from(d.as_millis()).ok()),
            size_bytes: self.size,
            close: self.fit.kind != FitKind::Exact,
        }
    }
}

fn clean(values: Vec<String>, normalize: impl Fn(&str) -> String) -> Vec<String> {
    values
        .iter()
        .map(|v| normalize(v.trim()))
        .filter(|v| !v.is_empty())
        .collect()
}

/// Reads a date written as YYYY-MM-DD.
pub fn parse_date(text: &str) -> Result<Date, String> {
    let error = || format!("\"{text}\" isn't a valid date. Use year-month-day, like 2026-11-30.");
    let parts: Vec<&str> = text.trim().split('-').collect();
    let [year, month, day] = parts[..] else {
        return Err(error());
    };
    let well_formed = [(year, 4), (month, 2), (day, 2)]
        .iter()
        .all(|(part, len)| part.len() == *len && part.chars().all(|c| c.is_ascii_digit()));
    if !well_formed {
        return Err(error());
    }
    let year: i32 = year.parse().map_err(|_| error())?;
    let month: u8 = month.parse().map_err(|_| error())?;
    let day: u8 = day.parse().map_err(|_| error())?;
    if !(1970..=2999).contains(&year) {
        return Err("Use a year between 1970 and 2999.".to_string());
    }
    let month = Month::try_from(month).map_err(|_| error())?;
    Date::from_calendar_date(year, month, day).map_err(|_| error())
}

/// Midnight at the start of `day` on this PC's clock.
fn local_midnight(day: Date) -> Result<SystemTime, String> {
    let error = |_| "Your PC's time zone couldn't be read.".to_string();
    let midnight = day.midnight();
    // The offset depends on the moment (daylight saving), and the moment
    // depends on the offset, so work it out twice.
    let guess = UtcOffset::local_offset_at(midnight.assume_utc()).map_err(error)?;
    let offset = UtcOffset::local_offset_at(midnight.assume_offset(guess)).map_err(error)?;
    Ok(midnight.assume_offset(offset).into())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    const LIMITS: Limits = Limits {
        max_results: 100,
        max_time: Duration::from_secs(30),
    };

    /// Two sibling folders: `chosen`, which is searched, and `private`.
    struct Fixture {
        _temp: TempDir,
        chosen: PathBuf,
        private: PathBuf,
    }

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let (chosen, private) = (base.join("Docs"), base.join("Docs2"));
        fs::create_dir_all(chosen.join("Taxes")).unwrap();
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("tax secret.pdf"), "secret").unwrap();
        Fixture {
            _temp: temp,
            chosen,
            private,
        }
    }

    fn filters(json: &str) -> Filters {
        serde_json::from_str(json).unwrap()
    }

    fn run(root: &Path, json: &str) -> SearchResults {
        search(
            &[root.to_path_buf()],
            &filters(json).validate().unwrap(),
            &LIMITS,
        )
    }

    fn names(results: &SearchResults) -> Vec<&str> {
        let mut names: Vec<&str> = results.files.iter().map(|f| f.name.as_str()).collect();
        names.sort();
        names
    }

    /// A made-up list of files, for scoring loose requests.
    pub struct MadeUpFiles(Vec<(PathBuf, SystemTime, u64)>);

    pub fn made_up_files() -> MadeUpFiles {
        #[derive(Deserialize)]
        struct MadeUp {
            path: PathBuf,
            changed: String,
            size: String,
        }
        let files: Vec<MadeUp> =
            serde_json::from_str(include_str!("../eval/loose-files.json")).unwrap();
        let read = |file: MadeUp| {
            let noon = local_midnight(parse_date(&file.changed).unwrap()).unwrap() + DAY / 2;
            let (number, unit) = file.size.split_once(' ').unwrap();
            let unit: u64 = match unit {
                "KB" => 1 << 10,
                "MB" => 1 << 20,
                _ => 1 << 30,
            };
            let path = Path::new("chosen").join(file.path);
            (path, noon, number.parse::<u64>().unwrap() * unit)
        };
        MadeUpFiles(files.into_iter().map(read).collect())
    }

    impl MadeUpFiles {
        /// The names found, in the order they would be shown.
        pub fn search(&self, filters: Filters) -> Vec<String> {
            let query = filters.validate().unwrap();
            let mut found = Found::new(&query, 100);
            for (path, modified, size) in &self.0 {
                found.consider(&["chosen".into()], path.clone(), Some(*modified), *size);
            }
            let (files, _) = found.finish();
            files.into_iter().map(|f| f.into_hit().name).collect()
        }
    }

    #[test]
    fn a_loose_search_still_cannot_leave_the_chosen_folder() {
        let f = fixture();
        let inside = f.chosen.join("tax note.txt");
        fs::write(&inside, "x").unwrap();
        make_junction(&f.chosen.join("link"), &f.private);
        let results = run(
            &f.chosen,
            r#"{"name_words":["tax"],"loose":{"similar":["secret"],"hints":["secret"]}}"#,
        );
        assert_eq!(names(&results), ["tax note.txt"]);
        // Nothing in the loose part can name a place.
        for word in ["../Docs2", "C:\\\\Windows", "a*", ""] {
            let json = format!(r#"{{"loose":{{"similar":["{word}"]}}}}"#);
            assert!(filters(&json).validate().is_err(), "{word}");
        }
        let extra = r#"{"loose":{"folder":"private"}}"#;
        assert!(serde_json::from_str::<Filters>(extra).is_err());
    }

    #[test]
    fn close_matches_come_after_exact_ones() {
        let find = |json: &str| made_up_files().search(filters(json));
        let found = find(r#"{"name_words":["tax"],"loose":{}}"#);
        assert_eq!(found, ["tax receipt charity.pdf", "tax return 2025.pdf"]);
        // The wrong type is still shown if the name fits.
        let found = find(r#"{"name_words":["lasagna"],"extensions":["pdf"],"loose":{}}"#);
        assert_eq!(found, ["lasagna recipe.docx"]);
        // One wrong word doesn't hide the file.
        let found = find(r#"{"name_words":["meeting","agenda"],"loose":{}}"#);
        assert_eq!(found, ["meeting notes.txt"]);
        // Part of a description is enough if nothing fits better.
        let found = find(r#"{"name_words":["job","application","letter"],"loose":{}}"#);
        assert_eq!(found, ["cover letter acme.docx"]);
        // The folder's name counts too.
        let found = find(r#"{"name_words":["beach"],"extensions":["jpg"],"loose":{}}"#);
        assert_eq!(found, ["beach sunset.jpg", "IMG_2210.jpg"]);
        let found = find(r#"{"name_words":["zebra"],"loose":{"similar":["horse"]}}"#);
        assert!(found.is_empty());
        // A topic the model missed still separates the files.
        let query = filters(r#"{"extensions":["pdf"],"loose":{"hints":["tax"]}}"#);
        let query = query.validate().unwrap();
        let mut hinted = Found::new(&query, 100);
        for name in ["tax.pdf", "bill.pdf"] {
            hinted.consider(&[], name.into(), None, 1);
        }
        let (files, total) = hinted.finish();
        assert_eq!((files.len(), total), (2, 1));
        assert!(files[0].path.ends_with("tax.pdf") && files[1].fit.kind == FitKind::Close);
        let found = find(r#"{"loose":{"order":"largest"}}"#);
        assert_eq!(found[0], "drone footage raw.mov");
    }

    #[test]
    fn organizing_never_uses_loose_matching() {
        let query = filters(r#"{"name_words":["budgt"],"loose":{"similar":["budget"]}}"#)
            .validate()
            .unwrap();
        assert!(!query.matches("budget.xlsx", None, 0));
    }

    fn write_dated(path: &Path, modified: SystemTime) {
        fs::write(path, "x").unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
    }

    /// Junctions are Windows folder links that need no special permission.
    pub fn make_junction(link: &Path, target: &Path) {
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(display_path(link))
            .arg(display_path(target))
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "could not create the test junction");
    }

    #[test]
    fn finds_by_words_and_type_in_subfolders() {
        let f = fixture();
        fs::write(f.chosen.join("Taxes/Tax Return 2026.PDF"), "x").unwrap();
        fs::write(f.chosen.join("tax notes.txt"), "x").unwrap();
        fs::write(f.chosen.join("holiday.pdf"), "x").unwrap();
        assert_eq!(
            names(&run(&f.chosen, r#"{"name_words":["TAX","2026"]}"#)),
            ["Tax Return 2026.PDF"]
        );
        assert_eq!(
            names(&run(&f.chosen, r#"{"extensions":[".pdf"]}"#)),
            ["Tax Return 2026.PDF", "holiday.pdf"]
        );
        assert_eq!(
            names(&run(
                &f.chosen,
                r#"{"name_words":["tax"],"extensions":["txt","md"]}"#
            )),
            ["tax notes.txt"]
        );
    }

    #[test]
    fn date_range_includes_all_of_both_days() {
        let f = fixture();
        let day = |text| local_midnight(parse_date(text).unwrap()).unwrap();
        let second = Duration::from_secs(1);
        write_dated(&f.chosen.join("too early.txt"), day("2026-11-01") - second);
        write_dated(&f.chosen.join("first moment.txt"), day("2026-11-01"));
        write_dated(
            &f.chosen.join("last moment.txt"),
            day("2026-12-01") - second,
        );
        write_dated(&f.chosen.join("too late.txt"), day("2026-12-01"));
        let results = run(
            &f.chosen,
            r#"{"modified_after":"2026-11-01","modified_before":"2026-11-30"}"#,
        );
        assert_eq!(names(&results), ["first moment.txt", "last moment.txt"]);
    }

    #[test]
    fn size_limits_are_inclusive() {
        let f = fixture();
        for size in [9, 10, 20, 21] {
            fs::write(f.chosen.join(format!("{size}.bin")), vec![0; size]).unwrap();
        }
        let results = run(&f.chosen, r#"{"min_size_bytes":10,"max_size_bytes":20}"#);
        assert_eq!(names(&results), ["10.bin", "20.bin"]);
    }

    #[test]
    fn newest_files_win_when_there_are_too_many() {
        let f = fixture();
        let start = local_midnight(parse_date("2026-01-01").unwrap()).unwrap();
        for i in 0..150u64 {
            write_dated(
                &f.chosen.join(format!("{i:03}.log")),
                start + Duration::from_secs(i * 60),
            );
        }
        let limits = Limits {
            max_results: 3,
            ..LIMITS
        };
        let query = filters(r#"{"extensions":["log"]}"#).validate().unwrap();
        let results = search(&[f.chosen], &query, &limits);
        let shown: Vec<&str> = results.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(shown, ["149.log", "148.log", "147.log"]);
        assert_eq!(results.total, 150);
    }

    #[test]
    fn stops_at_the_time_limit() {
        let f = fixture();
        fs::write(f.chosen.join("a.txt"), "x").unwrap();
        let limits = Limits {
            max_time: Duration::ZERO,
            ..LIMITS
        };
        let query = filters(r#"{"extensions":["txt"]}"#).validate().unwrap();
        assert!(search(&[f.chosen], &query, &limits).timed_out);
    }

    #[test]
    fn no_folders_means_no_results() {
        let query = filters(r#"{"name_words":["a"]}"#).validate().unwrap();
        let results = search(&[], &query, &LIMITS);
        assert_eq!(results.total, 0);
    }

    #[test]
    fn escape_similar_folder_name() {
        let f = fixture();
        fs::write(f.chosen.join("tax.pdf"), "x").unwrap();
        // Docs2 sits right next to Docs and must not be searched.
        assert_eq!(
            names(&run(&f.chosen, r#"{"extensions":["pdf"]}"#)),
            ["tax.pdf"]
        );
        assert!(!is_really_inside(
            &f.private.join("tax secret.pdf"),
            &[&f.chosen]
        ));
    }

    #[test]
    fn escape_dot_dot() {
        let f = fixture();
        let sneaky = f
            .chosen
            .parent()
            .unwrap()
            .join("Docs/../Docs2/tax secret.pdf");
        let sneaky = PathBuf::from(display_path(&sneaky));
        assert!(sneaky.exists(), "the test path should be real");
        assert!(!is_really_inside(&sneaky, &[&f.chosen]));
        // In a filter, it is only text to look for in names.
        assert_eq!(run(&f.chosen, r#"{"name_words":["..\\Docs2"]}"#).total, 0);
    }

    #[test]
    fn escape_junction_inside_a_chosen_folder() {
        let f = fixture();
        make_junction(&f.chosen.join("shortcut"), &f.private);
        assert!(f.chosen.join("shortcut/tax secret.pdf").exists());
        assert_eq!(run(&f.chosen, r#"{"name_words":["secret"]}"#).total, 0);
        // The final check would catch it even if the walk had followed it.
        assert!(!is_really_inside(
            &f.chosen.join("shortcut").join("tax secret.pdf"),
            &[&f.chosen]
        ));
    }

    #[test]
    fn escape_chosen_folder_swapped_for_a_junction() {
        let f = fixture();
        fs::rename(&f.chosen, f.chosen.with_file_name("Moved")).unwrap();
        make_junction(&f.chosen, &f.private);
        let results = run(&f.chosen, r#"{"name_words":["secret"]}"#);
        assert_eq!(results.total, 0);
        assert_eq!(results.unavailable, [display_path(&f.chosen)]);
    }

    #[test]
    fn a_junction_loop_does_not_hang() {
        let f = fixture();
        make_junction(&f.chosen.join("loop"), &f.chosen);
        fs::write(f.chosen.join("once.txt"), "x").unwrap();
        assert_eq!(run(&f.chosen, r#"{"name_words":["once"]}"#).total, 1);
    }

    #[test]
    fn unknown_fields_are_refused() {
        for json in [
            r#"{"name_words":["a"],"folder":"C:\\Windows"}"#,
            r#"{"name_words":["a"],"delete":true}"#,
            r#"{"name_words":"a"}"#,
            r#"{"min_size_bytes":-1}"#,
        ] {
            assert!(serde_json::from_str::<Filters>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn bad_filters_are_refused() {
        for json in [
            r#"{}"#,
            r#"{"name_words":["  "]}"#,
            r#"{"name_words":["a\u0000b"]}"#,
            r#"{"name_words":["1","2","3","4","5","6","7","8","9","10","11"]}"#,
            r#"{"extensions":["../exe"]}"#,
            r#"{"extensions":["*"]}"#,
            r#"{"modified_after":"last month"}"#,
            r#"{"modified_after":"2026-02-30"}"#,
            r#"{"modified_after":"2026-1-1"}"#,
            r#"{"modified_after":"0001-01-01"}"#,
            r#"{"modified_after":"2026-12-01","modified_before":"2026-11-01"}"#,
            r#"{"min_size_bytes":2,"max_size_bytes":1}"#,
        ] {
            assert!(filters(json).validate().is_err(), "{json}");
        }
        let long = "a".repeat(MAX_WORD_CHARS + 1);
        assert!(
            filters(&format!(r#"{{"name_words":["{long}"]}}"#))
                .validate()
                .is_err()
        );
    }
}
