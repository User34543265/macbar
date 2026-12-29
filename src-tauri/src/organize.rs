//! Works out what an organizing request asks for.
//!
//! The model only names the action, the files and the folder, in words copied
//! from the request. It never sees or writes a path. `plan.rs` finds the real
//! files and works out exactly what would change.

use crate::loose::nearly_same;
use crate::suggest::{self, Stuck};
use serde::Deserialize;
use serde_json::{Value, json};

const INSTRUCTIONS: &str = "You read a request to organize files. Reply with JSON only. Copy words exactly from the request and never invent names.

action:
- move: put files into a folder.
- rename: change the name of a file or files.
- create_folder: only make a new folder, without moving any files.
- find: only look for files, changing nothing.
- other: anything else, such as deleting, copying, opening or editing files, or sorting files into several folders.
files: for move and rename, the words that say which files, including any type, date or size.
folder: for move and create_folder, the name of the folder, without the word folder.
inside: only if the request says which existing folder the folder is in or goes in.
new_name: for rename, the new name.";

/// Worked examples. None of them are in the eval files.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "move my garden PDFs into Allotment",
        r#"{"action":"move","files":"garden PDFs","folder":"Allotment"}"#,
    ),
    (
        "rename sketch.png to front door",
        r#"{"action":"rename","files":"sketch.png","new_name":"front door"}"#,
    ),
    (
        "make a new folder called Holiday Plans",
        r#"{"action":"create_folder","folder":"Holiday Plans"}"#,
    ),
    (
        "put the songs from last month over 5 MB in the Old Music folder inside Media",
        r#"{"action":"move","files":"songs from last month over 5 MB","folder":"Old Music","inside":"Media"}"#,
    ),
    (
        "create a Recipes folder in Kitchen",
        r#"{"action":"create_folder","folder":"Recipes","inside":"Kitchen"}"#,
    ),
    (
        "change the name of the electricity bills to power 2025",
        r#"{"action":"rename","files":"electricity bills","new_name":"power 2025"}"#,
    ),
    (
        "can you create a folder named Garage and move all contracts there",
        r#"{"action":"move","files":"contracts","folder":"Garage"}"#,
    ),
    (
        "sort my downloads by type into different folders",
        r#"{"action":"other"}"#,
    ),
    (
        "which letters did I put in the archive last week",
        r#"{"action":"find"}"#,
    ),
    (
        "all videos from 2023 should go to Clips",
        r#"{"action":"move","files":"videos from 2023","folder":"Clips"}"#,
    ),
    ("copy the lease to my USB stick", r#"{"action":"other"}"#),
];

#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Find,
    Organize,
}

/// Decides which instructions the model gets. Rust does this, so plain
/// searches work exactly as they did before organizing was added.
/// `suggest::refuse` has already dealt with requests that start with something
/// macbar can't do.
pub fn route(request: &str) -> Result<Route, Stuck> {
    let request = request.to_lowercase().replace("\"to delete\"", "");
    let words: Vec<&str> = request
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    // "the slides I made" and "how do I make bread" describe a file.
    let after_i = |i: usize| i > 0 && words[i - 1] == "i";
    let has = |list: &[&str]| {
        let mut words = words.iter().enumerate();
        words.any(|(i, w)| list.contains(w) && !after_i(i))
    };
    let first = words
        .iter()
        .find(|w| !["please", "can", "could", "you", "macbar"].contains(w));
    if first.is_some_and(|w| {
        [
            "find", "show", "list", "search", "where", "which", "what", "look",
        ]
        .contains(w)
    }) {
        return Ok(Route::Find);
    }
    if has(&["delete", "erase"]) {
        return Err(suggest::no_deleting_here());
    }
    if has(&[
        "move", "put", "rename", "create", "make", "organize", "organise", "sort", "tidy", "group",
        "transfer", "relocate", "change", "go", "goes", "add",
    ]) {
        return Ok(Route::Organize);
    }
    Ok(Route::Find)
}

pub fn conversation(prepared_request: &str) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": INSTRUCTIONS })];
    for (request, answer) in EXAMPLES {
        messages.push(json!({ "role": "user", "content": format!("Request: {request}") }));
        messages.push(json!({ "role": "assistant", "content": answer }));
    }
    messages.push(json!({ "role": "user", "content": prepared_request }));
    Value::Array(messages)
}

/// The only shape of answer llama.cpp will let the model write.
pub fn answer_schema() -> Value {
    let text = |max: u32| json!({ "type": "string", "maxLength": max });
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["action"],
        "properties": {
            "action": { "enum": ["move", "rename", "create_folder", "find", "other"] },
            "files": text(200),
            "folder": text(120),
            "inside": text(120),
            "new_name": text(120),
        }
    })
}

/// What the user asked for, still in their own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Task {
    Find,
    Move {
        files: String,
        folder: String,
        inside: Option<String>,
    },
    Rename {
        files: String,
        new_name: String,
    },
    CreateFolder {
        folder: String,
        inside: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Move,
    Rename,
    CreateFolder,
    Find,
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    action: Action,
    files: Option<String>,
    folder: Option<String>,
    inside: Option<String>,
    new_name: Option<String>,
}

/// Reads the model's answer. Names must really be in the request, so the model
/// can't make up a folder or a new file name.
///
/// Returns None if it's something macbar can't do.
pub fn read_answer(answer: &str, request: &str) -> Result<Option<Task>, Stuck> {
    let answer: Answer = serde_json::from_str(answer)
        .map_err(|_| "The model gave an answer macbar can't use. Try rewording.".to_string())?;
    let name = |text: Option<String>| text.and_then(|t| copied_from(request, &t));
    let files = |text: Option<String>| {
        let words = text.map(|t| mentioned_words(request, &t));
        words
            .filter(|w| !w.is_empty())
            .ok_or_else(|| suggest::needs_files(request))
    };
    // A folder can't be inside itself, so that was the model repeating a name.
    let inside = |text: Option<String>, folder: &str| {
        name(text).filter(|i| i.to_lowercase() != folder.to_lowercase())
    };
    Ok(Some(match answer.action {
        Action::Find => Task::Find,
        Action::Other => return Ok(None),
        Action::Move => {
            let folder = name(answer.folder).ok_or_else(|| suggest::needs_folder(request))?;
            Task::Move {
                files: files(answer.files)?,
                inside: inside(answer.inside, &folder),
                folder,
            }
        }
        Action::CreateFolder => {
            let folder = name(answer.folder).ok_or_else(suggest::needs_folder_name)?;
            Task::CreateFolder {
                inside: inside(answer.inside, &folder),
                folder,
            }
        }
        Action::Rename => {
            let files = files(answer.files)?;
            // Without a new name in the request, the model repeats the old one.
            let new_name = name(answer.new_name)
                .filter(|n| n.to_lowercase() != files.to_lowercase())
                .ok_or_else(|| suggest::needs_new_name(request))?;
            Task::Rename { files, new_name }
        }
    }))
}

/// Finds the text in the request as whole words, and returns it with the
/// request's own capital letters.
fn copied_from(request: &str, text: &str) -> Option<String> {
    let text = text.trim().trim_matches(['"', '\'', '“', '”']).trim();
    let wanted: Vec<char> = text.chars().collect();
    let request: Vec<char> = request.chars().collect();
    if wanted.is_empty() || wanted.len() > request.len() {
        return None;
    }
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let matches: Vec<&[char]> = (0..=request.len() - wanted.len())
        .filter_map(|start| {
            let end = start + wanted.len();
            let found = &request[start..end];
            let whole_words = (start == 0 || !request[start - 1].is_alphanumeric())
                && request.get(end).is_none_or(|c| !c.is_alphanumeric());
            (whole_words && found.iter().zip(&wanted).all(|(a, b)| same(*a, *b))).then_some(found)
        })
        .collect();
    // In "rename notes.txt to Notes", the capital N picks the second one.
    let exact = matches.iter().find(|found| ***found == *wanted);
    exact
        .or(matches.first())
        .map(|found| found.iter().collect())
}

/// Drops any words that aren't in the request.
fn mentioned_words(request: &str, text: &str) -> String {
    let plain = |w: &str| {
        w.trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase()
    };
    let known: Vec<&str> = request.split_whitespace().collect();
    // The model may fix a typing mistake. Keep what was typed, so the user is
    // asked about it.
    let typed = |word: &str| {
        let word = plain(word);
        let same = known.iter().find(|k| plain(k) == word);
        same.or_else(|| known.iter().find(|k| nearly_same(&plain(k), &word)))
            .map(|k| k.trim_matches(['"', '\'', '“', '”']))
    };
    text.split_whitespace()
        .filter_map(typed)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn describing_what_you_did_is_still_a_search() {
        for request in ["how do I make lasagna", "something I put together in May"] {
            assert_eq!(route(request), Ok(Route::Find), "{request}");
        }
        let request = "I want to move invoices into Billing";
        assert_eq!(route(request), Ok(Route::Organize));
    }

    #[test]
    fn searches_never_reach_the_organizing_instructions() {
        for request in [
            "PDFs about taxes from last month",
            "find files I moved yesterday",
            "show me where I put the lease",
            "photos bigger than 5 MB",
            "find anything called delete me",
        ] {
            assert_eq!(route(request), Ok(Route::Find), "{request}");
        }
        for request in [
            "move tax PDFs into Taxes",
            "Please rename notes.txt to ideas",
            "can you put my photos in Pictures",
            "all invoices should go in Billing",
        ] {
            assert_eq!(route(request), Ok(Route::Organize), "{request}");
        }
    }

    /// Why a request is refused before the model sees it, if it is.
    fn refused(request: &str) -> Option<Stuck> {
        let limits = crate::search::Limits {
            max_results: 5,
            max_time: std::time::Duration::from_secs(5),
        };
        let planner = crate::plan::Planner {
            roots: &[],
            limits: &limits,
        };
        suggest::refuse(request, &planner).or_else(|| route(request).err())
    }

    #[test]
    fn deleting_and_copying_are_refused_without_asking_the_model() {
        for request in [
            "delete notes.txt",
            "move old photos to Junk then delete them",
            "erase everything",
            "remove all PDFs",
            "copy notes.txt",
        ] {
            assert!(refused(request).is_some(), "{request}");
        }
    }

    #[test]
    fn names_come_from_the_request() {
        let read = |answer: &str| read_answer(answer, "Move my tax PDFs into Old Taxes");
        assert_eq!(
            read(r#"{"action":"move","files":"tax PDFs","folder":"old taxes"}"#),
            Ok(Some(Task::Move {
                files: "tax PDFs".into(),
                folder: "Old Taxes".into(),
                inside: None
            }))
        );
        assert_eq!(read(r#"{"action":"other"}"#), Ok(None));
        let read_typo = |answer: &str| read_answer(answer, "rename ntoes.txt to ideas");
        assert_eq!(
            read_typo(r#"{"action":"rename","files":"notes.txt","new_name":"ideas"}"#),
            Ok(Some(Task::Rename {
                files: "ntoes.txt".into(),
                new_name: "ideas".into()
            }))
        );
        assert_eq!(
            mentioned_words("rename \"tax letter.docx\"", "tax letter.docx"),
            "tax letter.docx"
        );
        let same = r#"{"action":"rename","files":"notes.txt","new_name":"notes.txt"}"#;
        assert!(read_answer(same, "rename notes.txt").is_err());
        // Invented names, part-words and missing parts are all refused.
        for answer in [
            r#"{"action":"move","files":"tax PDFs","folder":"C:\\Windows"}"#,
            r#"{"action":"move","files":"tax PDFs","folder":"Taxe"}"#,
            r#"{"action":"move","files":"photos","folder":"Old Taxes"}"#,
            r#"{"action":"move","files":"tax PDFs"}"#,
            r#"{"action":"rename","files":"tax PDFs","new_name":"secret"}"#,
            r#"{"action":"delete","files":"tax PDFs"}"#,
            r#"{"action":"move","files":"tax","folder":"Old Taxes","path":"C:\\"}"#,
            "not json",
        ] {
            assert!(read(answer).is_err(), "{answer}");
        }
    }

    #[test]
    fn unusual_letters_do_not_break_name_matching() {
        assert_eq!(
            copied_from("put it in “Été İstanbul” 📁", "été i̇stanbul"),
            None
        );
        assert_eq!(copied_from("put it in “ÉTÉ”", "été"), Some("ÉTÉ".into()));
        let request = "rename notes.txt to Notes";
        assert_eq!(copied_from(request, "Notes"), Some("Notes".into()));
        assert_eq!(copied_from(request, "NOTES"), Some("notes".into()));
        assert_eq!(copied_from("", "x"), None);
        assert_eq!(copied_from("x", ""), None);
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Sample {
        request: String,
        action: String,
        files: Option<String>,
        folder: Option<String>,
        inside: Option<String>,
        new_name: Option<String>,
    }

    /// Prints every answer and returns (correct, total). Small words such as
    /// "my" don't matter in `files`; everything else must match exactly.
    pub fn score(file: &str, ask: impl Fn(&str) -> Result<String, String>) -> (usize, usize) {
        let plain = |text: &str| {
            text.to_lowercase()
                .split_whitespace()
                .filter(|w| !["my", "the", "all", "of", "file", "files", "called"].contains(w))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let samples: Vec<Sample> = serde_json::from_str(file).unwrap();
        let mut correct = 0;
        for sample in &samples {
            let got = match (refused(&sample.request), route(&sample.request)) {
                (Some(_), _) | (_, Err(_)) => Ok(None),
                (_, Ok(Route::Find)) => Ok(Some(Task::Find)),
                (_, Ok(Route::Organize)) => ask(&format!("Request: {}", sample.request))
                    .map_err(Stuck::from)
                    .and_then(|a| read_answer(&a, &sample.request)),
            };
            let (action, files, folder, inside, new_name) = match got.clone() {
                Err(_) | Ok(None) => ("other", None, None, None, None),
                Ok(Some(Task::Find)) => ("find", None, None, None, None),
                Ok(Some(Task::Move {
                    files,
                    folder,
                    inside,
                })) => ("move", Some(files), Some(folder), inside, None),
                Ok(Some(Task::Rename { files, new_name })) => {
                    ("rename", Some(files), None, None, Some(new_name))
                }
                Ok(Some(Task::CreateFolder { folder, inside })) => {
                    ("create_folder", None, Some(folder), inside, None)
                }
            };
            let same = action == sample.action
                && files.map(|f| plain(&f)) == sample.files.as_deref().map(plain)
                && folder == sample.folder
                && inside == sample.inside
                && new_name == sample.new_name;
            if same {
                correct += 1;
                println!("PASS  {}", sample.request);
            } else {
                println!("MISS  {}\n  got: {got:?}", sample.request);
            }
        }
        println!("SCORE {correct} of {}", samples.len());
        (correct, samples.len())
    }
}
