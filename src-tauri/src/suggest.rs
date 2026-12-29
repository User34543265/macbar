//! Offers the closest thing macbar can do when a request can't be done as asked.
//!
//! These are fixed rules, not the model's ideas. A suggestion is only text for
//! the bar, so choosing one goes through the same checks, preview and approval
//! as typing it.

use crate::loose::{nearly_same, words_of};
use crate::plan::{NO_MATCH, Planner};
use crate::requests;
use crate::search::find_files;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// More files than this aren't read for spelling suggestions.
const MAX_NAMES: usize = 20_000;
const MAX_TYPES: usize = 3;
const DELETE_FOLDER: &str = "To delete";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    pub label: String,
    /// What goes in the bar.
    pub request: String,
    /// False if the user still has to finish typing it.
    pub complete: bool,
}

/// Why a request can't be done, and what to try instead.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Stuck {
    pub title: &'static str,
    pub message: String,
    pub suggestions: Vec<Suggestion>,
}

impl From<String> for Stuck {
    fn from(message: String) -> Self {
        Self::new("That didn't work", message)
    }
}

impl Stuck {
    fn new(title: &'static str, message: impl Into<String>) -> Self {
        Self {
            title,
            message: message.into(),
            suggestions: Vec::new(),
        }
    }

    fn cannot(message: impl Into<String>) -> Self {
        Self::new("macbar can't do that", message)
    }

    /// Adds a request that can run as it is. The label is the request itself,
    /// so what you see is what runs.
    fn or(mut self, request: String) -> Self {
        let mut letters = request.chars();
        let label = letters
            .next()
            .map(|c| c.to_uppercase().chain(letters).collect())
            .unwrap_or_default();
        self.suggestions.push(Suggestion {
            label,
            request,
            complete: true,
        });
        self
    }

    fn finish_typing(mut self, label: &str, start: String) -> Self {
        self.suggestions.push(Suggestion {
            label: label.to_string(),
            request: start,
            complete: false,
        });
        self
    }
}

const POLITE: &[&str] = &["please", "can", "could", "would", "you", "macbar", "just"];
const DELETE: &[&str] = &["delete", "erase", "remove", "trash", "bin"];
/// Things people ask for that macbar has no tool for.
const OTHER_VERBS: &[&str] = &[
    "open",
    "copy",
    "duplicate",
    "edit",
    "send",
    "share",
    "upload",
    "compress",
    "convert",
    "summarize",
    "summarise",
];
const SORT: &[&str] = &[
    "sort", "organize", "organise", "tidy", "group", "arrange", "clean",
];

fn plain(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// Answers requests that need no model, because macbar can't do them.
pub fn refuse(request: &str, planner: &Planner) -> Option<Stuck> {
    // The folder that macbar itself suggests is not a request to delete.
    let checked = request.replace(&format!("\"{DELETE_FOLDER}\""), "");
    let words: Vec<&str> = checked.split_whitespace().collect();
    let first = words.iter().position(|w| !POLITE.contains(&&*plain(w)))?;
    let verb = plain(words[first]);
    let rest = &words[first + 1..];

    if DELETE.contains(&&*verb) {
        return Some(no_deleting(rest));
    }
    let next = rest.first().map(|w| plain(w)).unwrap_or_default();
    if (verb == "get" && next == "rid") || (verb == "throw" && ["away", "out"].contains(&&*next)) {
        return Some(no_deleting(&rest[1..]));
    }
    if OTHER_VERBS.contains(&&*verb) {
        return Some(no_tool(&verb, rest));
    }
    // "group photo" and "clean copy" describe a file.
    let is_noun =
        (verb == "group" && !checked.contains(" by ")) || (verb == "clean" && next != "up");
    if SORT.contains(&&*verb) && !is_noun {
        let text = checked.to_lowercase();
        let one_folder = text.contains(" into ") || text.contains(" in the ");
        let several = [" by ", " folders", " subfolders"]
            .iter()
            .any(|t| text.contains(t));
        if several || !one_folder {
            return Some(sorting(planner));
        }
    }
    None
}

/// The answer when "delete" turns up later in a request.
pub fn no_deleting_here() -> Stuck {
    Stuck::cannot(
        "macbar can't delete files, so it hasn't done any of that. Ask for the other part on its own.",
    )
}

/// The words for the files, without "all of the" and similar.
fn files_in(words: &[&str]) -> String {
    let start = words
        .iter()
        .position(|w| {
            ![
                "all", "of", "the", "my", "any", "every", "to", "up", "this", "that",
            ]
            .contains(&&*plain(w))
        })
        .unwrap_or(words.len());
    let mut words = &words[start..];
    while words.last().is_some_and(|w| plain(w) == "please") {
        words = &words[..words.len() - 1];
    }
    words
        .join(" ")
        .trim_end_matches(['.', '!', '?', ','])
        .to_string()
}

fn no_deleting(rest: &[&str]) -> Stuck {
    let stuck = Stuck::cannot(
        "macbar can't delete files. It can find them, or gather them in one folder for you to check.",
    );
    let files = files_in(rest);
    if files.is_empty() {
        return stuck;
    }
    // Moving needs exact words, so leave out ones such as "old".
    let exact: Vec<&str> = files
        .split_whitespace()
        .take_while(|w| plain(w) != "and")
        .filter(|w| !requests::is_vague(&plain(w)))
        .collect();
    let stuck = stuck.or(format!("find {files}"));
    if exact.iter().any(|w| !requests::is_small_word(&plain(w))) {
        stuck.or(format!("move {} into \"{DELETE_FOLDER}\"", exact.join(" ")))
    } else {
        stuck
    }
}

fn no_tool(verb: &str, rest: &[&str]) -> Stuck {
    // "copy the lease to my USB stick" is about the lease.
    let end = rest
        .iter()
        .skip(1)
        .position(|w| ["to", "into", "onto", "with", "as"].contains(&&*plain(w)))
        .map_or(rest.len(), |i| i + 1);
    let files = files_in(&rest[..end]);
    let stuck = Stuck::cannot(format!(
        "macbar can't {verb} files, but it can show you where they are."
    ));
    if files.is_empty() {
        stuck
    } else {
        stuck.or(format!("find {files}"))
    }
}

/// One type at a time, and only types that are really there.
fn sorting(planner: &Planner) -> Stuck {
    const TYPES: &[(&str, &str, &str)] = &[
        ("pdf", "PDFs", "Documents"),
        ("photo", "photos", "Photos"),
        ("spreadsheet", "spreadsheets", "Spreadsheets"),
        ("word", "Word documents", "Word"),
        ("video", "videos", "Videos"),
        ("audio", "music", "Music"),
        ("presentation", "presentations", "Presentations"),
    ];
    let stuck = Stuck::cannot(
        "macbar moves files into one folder at a time. You could start with one of these.",
    );
    let mut counts = [0usize; TYPES.len()];
    let extension = |name: &str| {
        let extension = Path::new(name).extension().unwrap_or_default();
        extension.to_string_lossy().to_lowercase()
    };
    let names = file_names(planner);
    for name in &names {
        let extension = extension(name);
        if let Some(i) = TYPES
            .iter()
            .position(|(kind, ..)| requests::describes_type(kind, &extension))
        {
            counts[i] += 1;
        }
    }
    let mut order: Vec<usize> = (0..TYPES.len())
        .filter(|i| (1..=planner.limits.max_results).contains(&counts[*i]))
        .collect();
    order.sort_by_key(|i| std::cmp::Reverse(counts[*i]));
    order.into_iter().take(MAX_TYPES).fold(stuck, |stuck, i| {
        let (_, files, folder) = TYPES[i];
        stuck.or(format!("move {files} into {folder}"))
    })
}

fn file_names(planner: &Planner) -> Vec<String> {
    names_where(planner, |_| true)
}

fn names_where(planner: &Planner, wanted: impl Fn(Option<SystemTime>) -> bool) -> Vec<String> {
    let limits = crate::search::Limits {
        max_results: MAX_NAMES,
        ..*planner.limits
    };
    find_files(planner.roots, &limits, |_, modified, _| wanted(modified))
        .paths
        .iter()
        .filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .collect()
}

/// The model saw a request macbar has no tool for.
pub fn not_possible(request: &str, planner: &Planner) -> Stuck {
    let words: Vec<&str> = request.split_whitespace().collect();
    if words.iter().any(|w| SORT.contains(&&*plain(w))) {
        return sorting(planner);
    }
    // For "make a backup copy of notes.txt", that's after "copy of".
    let copy_of = words
        .windows(2)
        .position(|w| plain(w[0]) == "copy" && plain(w[1]) == "of")
        .map(|i| i + 2);
    let after_verb = words.iter().position(|w| !POLITE.contains(&&*plain(w)));
    let start = copy_of.or(after_verb.map(|i| i + 1)).unwrap_or(words.len());
    let stuck = Stuck::cannot("macbar can find, move and rename files, and create folders.");
    // "make this PDF smaller" is about the PDF.
    let mut rest = &words[start.min(words.len())..];
    while let Some((last, others)) = rest.split_last()
        && ["smaller", "bigger", "larger"].contains(&&*plain(last))
    {
        rest = others;
    }
    match files_in(rest) {
        files if files.is_empty() => stuck,
        files => stuck.or(format!("find {files}")),
    }
}

const DETAIL: &str = "One more detail";

pub fn needs_folder(request: &str) -> Stuck {
    let start = request.trim().trim_end_matches(['.', '!', '?']);
    let ending = [" into", " in", " to"].iter().any(|w| start.ends_with(w));
    let start = if ending {
        format!("{start} ")
    } else {
        format!("{start} into ")
    };
    Stuck::new(DETAIL, "Which folder should they go into?")
        .finish_typing("Add the folder's name", start)
}

pub fn needs_folder_name() -> Stuck {
    Stuck::new(DETAIL, "What should the new folder be called?").finish_typing(
        "Add the folder's name",
        "create a folder called ".to_string(),
    )
}

pub fn needs_new_name(request: &str) -> Stuck {
    let start = request.trim().trim_end_matches(['.', '!', '?']);
    let start = start.strip_suffix(" to").unwrap_or(start);
    Stuck::new(DETAIL, "What should the new name be?")
        .finish_typing("Add the new name", format!("{start} to "))
}

pub fn needs_files(request: &str) -> Stuck {
    Stuck::new(
        DETAIL,
        "Which files do you mean? A word from their names is enough.",
    )
    .finish_typing("Edit the request", request.trim().to_string())
}

/// Called when a move or rename couldn't settle on any files. `rebuild` puts
/// other words for the files into the same request.
pub fn other_files(
    error: String,
    files: &str,
    planner: &Planner,
    rebuild: impl Fn(&str) -> String,
) -> Stuck {
    if !error.starts_with(NO_MATCH) && !error.starts_with(requests::UNCLEAR) {
        return error.into();
    }
    let stuck = Stuck::new("No exact match", error);
    let recently = SystemTime::now() - Duration::from_secs(29 * 24 * 60 * 60);
    let recent = names_where(planner, |m| m.is_some_and(|m| m > recently));
    let stuck = match better_words(files, &file_names(planner), &recent) {
        Some(better) => stuck.or(rebuild(&better)),
        None => stuck,
    };
    stuck.or(format!("find {files}"))
}

/// Corrects words that aren't in any file name, and drops those with nothing
/// close. None if that doesn't lead to a file.
fn better_words(files: &str, names: &[String], recent_names: &[String]) -> Option<String> {
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    let mut spellings: BTreeMap<String, usize> = BTreeMap::new();
    for name in names {
        let mut words: HashSet<String> = words_of(name).into_iter().collect();
        words.extend(name.split_whitespace().map(str::to_lowercase));
        for word in words {
            *spellings.entry(word).or_default() += 1;
        }
    }

    let (mut kept, mut topics) = (Vec::new(), Vec::new());
    let (mut changed, mut recent) = (false, false);
    for word in files.split_whitespace() {
        let core = plain(word);
        let single = requests::singular(&core).to_string();
        if ["recent", "latest", "newest"].contains(&&*core) {
            (changed, recent) = (true, true);
        } else if requests::is_small_word(&core) {
            kept.push(word.to_string());
        } else if lower.iter().any(|n| n.contains(&single)) {
            kept.push(word.to_string());
            topics.push(single);
        } else {
            changed = true;
            // The most common spelling that's close.
            let close = spellings
                .iter()
                .filter(|(w, _)| nearly_same(&single, w))
                .max_by_key(|(_, count)| **count);
            if let Some((better, _)) = close {
                kept.push(better.clone());
                topics.push(better.clone());
            }
        }
    }
    let types: Vec<String> = kept
        .iter()
        .map(|w| requests::singular(&plain(w)).to_string())
        .filter(|w| requests::is_type_word(w))
        .collect();
    let fits = |name: &String| {
        let name = name.to_lowercase();
        let extension = Path::new(&name).extension().unwrap_or_default();
        let extension = extension.to_string_lossy();
        topics.iter().all(|t| name.contains(t))
            && (types.is_empty()
                || types
                    .iter()
                    .any(|t| requests::describes_type(t, &extension)))
    };
    let candidates = if recent { recent_names } else { names };
    let leads_somewhere = !(topics.is_empty() && types.is_empty()) && candidates.iter().any(fits);
    if !changed || !leads_somewhere {
        return None;
    }
    if recent {
        kept.push("from the last 30 days".to_string());
    }
    Some(kept.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Limits;
    use std::fs;
    use std::path::PathBuf;

    const LIMITS: Limits = Limits {
        max_results: 5,
        max_time: Duration::from_secs(30),
    };

    fn with_files<T>(files: &[&str], check: impl Fn(&Planner) -> T) -> T {
        let temp = tempfile::tempdir().unwrap();
        let root: PathBuf = fs::canonicalize(temp.path()).unwrap();
        for file in files {
            fs::write(root.join(file), "x").unwrap();
        }
        check(&Planner {
            roots: &[root],
            limits: &LIMITS,
        })
    }

    fn requests(stuck: &Stuck) -> Vec<&str> {
        stuck.suggestions.iter().map(|s| &*s.request).collect()
    }

    #[test]
    fn impossible_requests_lead_to_possible_ones() {
        for (request, expected) in [
            (
                "delete old invoices",
                &["find old invoices", "move invoices into \"To delete\""][..],
            ),
            (
                "please delete all my tax PDFs.",
                &["find tax PDFs", "move tax PDFs into \"To delete\""],
            ),
            ("delete old files", &["find old files"]),
            (
                "get rid of the screenshots",
                &["find screenshots", "move screenshots into \"To delete\""],
            ),
            ("delete", &[]),
            ("open my resume", &["find resume"]),
            ("copy the lease to my USB stick", &["find lease"]),
        ] {
            let stuck = with_files(&[], |p| refuse(request, p)).expect(request);
            assert_eq!(requests(&stuck), expected, "{request}");
        }
        for fine in [
            "move invoices into Billing",
            "move old invoices into \"To delete\"",
            "tax PDFs",
            "sort the invoices into Billing",
            "group photo from June",
            "",
        ] {
            assert_eq!(with_files(&[], |p| refuse(fine, p)), None, "{fine}");
        }
    }

    #[test]
    fn sorting_offers_only_types_that_are_there() {
        let files = ["a.pdf", "b.pdf", "c.jpg", "d.xyz"];
        for request in ["sort my downloads by type", "organize my files", "tidy up"] {
            let stuck = with_files(&files, |p| refuse(request, p)).expect(request);
            assert_eq!(
                requests(&stuck),
                ["move PDFs into Documents", "move photos into Photos"]
            );
        }
        // More than one plan can change, so it isn't offered.
        let many = ["1.pdf", "2.pdf", "3.pdf", "4.pdf", "5.pdf", "6.pdf"];
        let stuck = with_files(&many, |p| refuse("sort by type", p)).unwrap();
        assert!(stuck.suggestions.is_empty());
    }

    #[test]
    fn typing_mistakes_are_corrected_from_real_names() {
        let names = [
            "invoice 1001.pdf",
            "Invoice 1002.pdf",
            "notes.txt",
            "beach.jpg",
        ]
        .map(str::to_string);
        for (files, expected) in [
            ("invoces", Some("invoice")),
            ("old invoices", Some("invoices")),
            ("invoce PDFs", Some("invoice PDFs")),
            ("ntoes.txt", Some("notes.txt")),
            ("my recent photos", Some("my photos from the last 30 days")),
            ("zebra", None),
            ("invoices", None),
            // No single file has both words.
            ("beach invoces", None),
        ] {
            assert_eq!(
                better_words(files, &names, &names).as_deref(),
                expected,
                "{files}"
            );
        }
    }

    #[test]
    fn recent_files_are_only_offered_if_there_are_some() {
        let names = ["beach.jpg".to_string()];
        assert_eq!(better_words("recent photos", &names, &[]), None);
        let better = better_words("recent photos", &names, &names);
        assert_eq!(better.as_deref(), Some("photos from the last 30 days"));
    }

    #[test]
    fn missing_details_are_left_to_type() {
        let start = |stuck: Stuck| {
            assert!(!stuck.suggestions[0].complete);
            stuck.suggestions[0].request.clone()
        };
        assert_eq!(start(needs_folder("move invoices")), "move invoices into ");
        assert_eq!(start(needs_folder("move invoices to")), "move invoices to ");
        assert_eq!(
            start(needs_new_name("rename notes.txt")),
            "rename notes.txt to "
        );
    }
}
