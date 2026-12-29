//! Turns a plain-English request into search filters.
//!
//! The model picks from simple choices, such as `last_month`. Rust then works
//! out the exact dates, sizes and file types, and drops anything the request
//! didn't mention. The model can do nothing except fill in these filters.

use crate::loose;
use crate::search::{Filters, parse_date};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use time::{Date, Duration, Month, OffsetDateTime};

const MAX_REQUEST_CHARS: usize = 500;

/// Words that describe the search itself, not a file's name.
const FILLER_WORDS: &[&str] = &[
    "a",
    "about",
    "all",
    "an",
    "and",
    "any",
    "anything",
    "called",
    "document",
    "documents",
    "file",
    "files",
    "find",
    "folder",
    "for",
    "from",
    "in",
    "me",
    "my",
    "name",
    "named",
    "of",
    "on",
    "show",
    "that",
    "the",
    "to",
    "with",
];

const INSTRUCTIONS: &str = "You turn a request to find files into search filters. Reply with JSON only.

name_words: topic words from the request that should be in the file name. Copy them from the request. Leave out words about type, date or size, and filler such as my, find, files. Keep every topic word, even in a short request: in \"garden PDFs\" the topic is garden.
types: the file types the request says: pdf, word, text, spreadsheet, presentation, photo, video or audio. For any other type give its file ending, such as zip. Never guess a type from the topic. Empty if no type was mentioned.
when: when the file was changed. Use any_time unless the request mentions a time.
- last_week is the previous calendar week. last_n_days is for a number of days, and also needs days.
- month also needs month (1 to 12), and year only if the request gives one.
- year also needs year. Use it whenever the request gives a year and no month.
- between also needs from, to, or both, as YYYY-MM-DD. For since or after, give only from. For before or older than, give only to.
min_size: only for bigger than, larger than or over a size.
max_size: only for smaller than, less than or under a size.
For a size range, give min_size and max_size. That is a size, not a time, so when stays any_time.
similar: up to 5 other single words that the file's name might use instead of the topic words, such as cv for resume. Leave it out if there is no topic, or no such words.";

/// Worked examples, shown to the model as earlier turns of the conversation.
/// None of them are in the eval files.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "my holiday pictures from last month",
        r#"{"name_words":["holiday"],"types":["photo"],"when":"last_month","similar":["vacation","trip","travel"]}"#,
    ),
    (
        "electricity bill",
        r#"{"name_words":["electricity","bill"],"types":[],"when":"any_time","similar":["energy","power","statement"]}"#,
    ),
    (
        "garden PDFs",
        r#"{"name_words":["garden"],"types":["pdf"],"when":"any_time","similar":["plant","yard"]}"#,
    ),
    (
        "old map photocopy",
        r#"{"name_words":["map","photocopy"],"types":[],"when":"any_time"}"#,
    ),
    (
        "reference letter in PDF",
        r#"{"name_words":["reference","letter"],"types":["pdf"],"when":"any_time"}"#,
    ),
    (
        "songs between 3 MB and 8 MB",
        r#"{"name_words":[],"types":["audio"],"when":"any_time","min_size":"3 MB","max_size":"8 MB"}"#,
    ),
    (
        "sketches from last week",
        r#"{"name_words":["sketches"],"types":[],"when":"last_week","similar":["drawing","draft"]}"#,
    ),
    (
        "contract for the garage from 2021",
        r#"{"name_words":["contract","garage"],"types":[],"when":"year","year":2021}"#,
    ),
    (
        "rust files",
        r#"{"name_words":[],"types":["rs"],"when":"any_time"}"#,
    ),
    (
        "html files less than 30 KB",
        r#"{"name_words":[],"types":["html"],"when":"any_time","max_size":"30 KB"}"#,
    ),
    (
        "songs from the last 3 days over 20 MB",
        r#"{"name_words":[],"types":["audio"],"when":"last_n_days","days":3,"min_size":"20 MB"}"#,
    ),
    (
        "history essay slideshow",
        r#"{"name_words":["history","essay"],"types":["presentation"],"when":"any_time","similar":["paper","assignment"]}"#,
    ),
    (
        "text files I edited yesterday",
        r#"{"name_words":[],"types":["text"],"when":"yesterday"}"#,
    ),
    (
        "images from February",
        r#"{"name_words":[],"types":["photo"],"when":"month","month":2}"#,
    ),
    (
        "spreadsheets from August 2022",
        r#"{"name_words":[],"types":["spreadsheet"],"when":"month","month":8,"year":2022}"#,
    ),
    (
        "recipes since April 9",
        r#"{"name_words":["recipes"],"types":[],"when":"between","from":"2026-04-09","similar":["cooking","meal"]}"#,
    ),
    (
        "anything I edited before 2018",
        r#"{"name_words":[],"types":[],"when":"between","to":"2017-12-31"}"#,
    ),
];
const EXAMPLE_DATE: &str = "Wednesday 2026-07-15";

/// Words that only describe a type of file, once a type has been picked.
const TYPE_WORDS: &[&str] = &[
    "audio",
    "excel",
    "image",
    "javascript",
    "music",
    "photo",
    "picture",
    "powerpoint",
    "presentation",
    "python",
    "sheet",
    "slide",
    "slideshow",
    "song",
    "spreadsheet",
    "text",
    "video",
    "word",
];

/// More words like that, used only by loose searches.
const LOOSE_TYPE_WORDS: &[&str] = &[
    "clip",
    "deck",
    "excel",
    "footage",
    "jpg",
    "movie",
    "pdf",
    "pic",
    "png",
    "recording",
    "zip",
];

/// Whether a word such as "sheet" or "clip" describes this kind of file.
pub fn describes_type(word: &str, extension: &str) -> bool {
    let kind = match word {
        "sheet" => "spreadsheet",
        "slide" | "slideshow" | "deck" => "presentation",
        "pic" | "selfie" | "scan" => "photo",
        "clip" | "movie" | "film" | "footage" => "video",
        "song" | "recording" | "track" => "audio",
        other => other,
    };
    endings(kind, "").is_some_and(|list| list.iter().any(|e| e == extension))
}

/// The whole conversation to send: instructions, examples, then the request.
pub fn conversation(prepared_request: &str) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": INSTRUCTIONS })];
    for (request, answer) in EXAMPLES {
        let request = format!("Request: {request}\n(Date: {EXAMPLE_DATE})");
        messages.push(json!({ "role": "user", "content": request }));
        messages.push(json!({ "role": "assistant", "content": answer }));
    }
    messages.push(json!({ "role": "user", "content": prepared_request }));
    Value::Array(messages)
}

/// The only shape of answer llama.cpp will let the model write.
pub fn answer_schema() -> Value {
    let date = json!({ "type": "string", "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$" });
    let size = json!({ "type": "string", "pattern": "^[0-9]{1,6}(\\.[0-9]{1,3})? (KB|MB|GB)$" });
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["name_words", "types", "when"],
        "properties": {
            "name_words": { "type": "array", "maxItems": 6, "items": { "type": "string", "maxLength": 40 } },
            "types": { "type": "array", "maxItems": 5, "items": { "type": "string", "maxLength": 15 } },
            "when": { "enum": [
                "any_time", "today", "yesterday", "this_week", "last_week", "this_month", "last_month",
                "this_year", "last_year", "last_n_days", "month", "year", "between"
            ] },
            "days": { "type": "integer", "minimum": 1, "maximum": 3660 },
            "month": { "type": "integer", "minimum": 1, "maximum": 12 },
            "year": { "type": "integer", "minimum": 1970, "maximum": 2999 },
            "from": date,
            "to": date,
            "min_size": size,
            "max_size": size,
            "similar": { "type": "array", "maxItems": 5, "items": { "type": "string", "maxLength": 25 } },
        }
    })
}

/// Checks a request before it is sent.
pub fn check(request: &str) -> Result<String, String> {
    let request = request.trim();
    if request.is_empty() {
        return Err("Type what you're looking for.".to_string());
    }
    if request.chars().count() > MAX_REQUEST_CHARS {
        return Err(format!(
            "Keep your request under {MAX_REQUEST_CHARS} characters."
        ));
    }
    let request = request
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    Ok(request)
}

/// Checks a request, and adds today's date for the model.
pub fn prepare(request: &str, today: Date) -> Result<String, String> {
    let request = check(request)?;
    Ok(format!(
        "Request: {request}\n(Date: {} {today})",
        today.weekday()
    ))
}

pub fn today() -> Result<Date, String> {
    OffsetDateTime::now_local()
        .map(OffsetDateTime::date)
        .map_err(|_| "Your PC's date couldn't be read.".to_string())
}

/// File endings that can be asked for by name, besides those in `endings`.
const OTHER_ENDINGS: &[&str] = &[
    "7z", "ai", "apk", "bat", "bmp", "c", "cpp", "cs", "css", "db", "dll", "epub", "exe", "go",
    "gguf", "html", "ico", "ini", "ipynb", "iso", "java", "js", "json", "log", "msi", "odt", "ogg",
    "otf", "ps1", "psd", "py", "rar", "raw", "rs", "rtf", "sh", "sql", "srt", "svg", "tar", "tif",
    "tiff", "toml", "ts", "ttf", "webm", "xml", "yaml", "yml", "zip",
];

/// Words that nearly always mean a type of file, even if the model picks none.
const CLEAR_TYPE_WORDS: &[&str] = &[
    "image",
    "music",
    "pdf",
    "photo",
    "picture",
    "powerpoint",
    "spreadsheet",
    "video",
];

const MONTH_NAMES: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// File endings for a type of file, or None if it isn't a type we know.
fn endings(file_type: &str, request: &str) -> Option<Vec<String>> {
    let endings: &[&str] = match file_type {
        "word" => &["docx", "doc"],
        "text" => &["txt", "md"],
        "spreadsheet" | "excel" => &["xlsx", "xls", "csv"],
        "presentation" | "powerpoint" => &["pptx", "ppt"],
        "photo" | "image" | "picture" => &["jpg", "jpeg", "png", "heic", "gif", "webp"],
        "video" => &["mp4", "mov", "mkv", "avi", "wmv"],
        "audio" | "music" => &["mp3", "wav", "m4a", "flac", "wma"],
        "python" => &["py"],
        "javascript" => &["js"],
        other => {
            let ending = other.trim_start_matches('.');
            let known = OTHER_ENDINGS.contains(&ending)
                || ["word", "text", "spreadsheet", "presentation", "photo", "video", "audio"]
                    .iter()
                    .filter_map(|t| endings(t, request))
                    .any(|list| list.iter().any(|e| e == ending))
                || ending == "pdf"
                // Unusual endings count if the request writes them with a dot.
                || request.contains(&format!(".{ending}"));
            return known.then(|| vec![ending.to_string()]);
        }
    };
    Some(endings.iter().map(|e| e.to_string()).collect())
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum When {
    AnyTime,
    Today,
    Yesterday,
    ThisWeek,
    LastWeek,
    ThisMonth,
    LastMonth,
    ThisYear,
    LastYear,
    LastNDays,
    Month,
    Year,
    Between,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    name_words: Vec<String>,
    types: Vec<String>,
    when: When,
    days: Option<u16>,
    month: Option<u8>,
    year: Option<i32>,
    from: Option<String>,
    to: Option<String>,
    min_size: Option<String>,
    max_size: Option<String>,
    /// Only used by loose searches.
    #[serde(default)]
    similar: Vec<String>,
}

/// Converts the model's answer into filters, which are checked again by
/// `Filters::validate` before any search.
pub fn to_filters(answer: &str, request: &str, today: Date) -> Result<Filters, String> {
    let answer = serde_json::from_str(answer)
        .map_err(|_| "The model gave an answer macbar can't use. Try rewording.".to_string())?;
    build(answer, request, today)
}

/// Like `to_filters`, but for searching only. It fills in or ignores whatever
/// isn't clear instead of asking for more details.
pub fn to_loose_filters(answer: &str, request: &str, today: Date) -> Filters {
    let answer: Option<Answer> = serde_json::from_str(answer).ok();
    let mut similar = Vec::new();
    let mut filters = Filters::default();
    if let Some(mut answer) = answer {
        similar = std::mem::take(&mut answer.similar);
        // The model may have corrected a typing mistake, which `build` drops
        // because that word isn't in the request.
        let typed = request.to_lowercase();
        let corrected = answer.name_words.iter().map(|w| w.to_lowercase());
        similar.extend(corrected.filter(|w| !typed.contains(w)));
        if !loose::mentions_time(request) || date_range(&answer, today).is_err() {
            answer.when = When::AnyTime;
        }
        filters = build(answer, request, today).unwrap_or_default();
    }
    let has_type = !filters.extensions.is_empty();
    let plain = |word: &str| {
        let short = singular(word);
        let is_type =
            has_type && (TYPE_WORDS.contains(&short) || LOOSE_TYPE_WORDS.contains(&short));
        let skip = FILLER_WORDS.contains(&word) || FILLER_WORDS.contains(&short) || is_type;
        (!skip).then(|| short.to_string())
    };
    let mut filters = loose::loosen(filters, &similar, request, today, plain);
    let backwards =
        |from: &Option<String>, to: &Option<String>| from.is_some() && to.is_some() && from > to;
    if backwards(&filters.modified_after, &filters.modified_before) {
        std::mem::swap(&mut filters.modified_after, &mut filters.modified_before);
    }
    if filters.min_size_bytes > filters.max_size_bytes && filters.max_size_bytes.is_some() {
        std::mem::swap(&mut filters.min_size_bytes, &mut filters.max_size_bytes);
    }
    filters
}

fn build(mut answer: Answer, request: &str, today: Date) -> Result<Filters, String> {
    let request = request.to_lowercase();
    if let Some(when) = stated_time(&request) {
        answer.when = when;
    }
    let (from, to) = date_range(&answer, today)?;
    let (min_size, max_size) =
        stated_sizes(answer.min_size.take(), answer.max_size.take(), &request);

    let mut extensions: Vec<String> = Vec::new();
    let mut possible_words: Vec<String> = answer.name_words.clone();
    for file_type in &answer.types {
        let file_type = file_type.trim().to_lowercase();
        match endings(&file_type, &request) {
            Some(endings) => extensions.extend(endings),
            // Not a type, so it is probably part of the topic, as in "passport scan".
            None => possible_words.push(file_type),
        }
    }
    if extensions.is_empty() {
        // The model sometimes lists "photos" as a topic and picks no type.
        for word in answer.name_words.iter().map(|w| w.to_lowercase()) {
            let word = singular(&word);
            if CLEAR_TYPE_WORDS.contains(&word) && request.contains(word) {
                extensions.extend(endings(word, &request).unwrap_or_default());
            }
        }
    }
    let mut seen = HashSet::new();
    extensions.retain(|e| seen.insert(e.clone()));

    let mut name_words: Vec<String> = Vec::new();
    for word in possible_words.iter().flat_map(|w| w.split_whitespace()) {
        let word = word.to_lowercase();
        // Skip filler, and words the model made up.
        if FILLER_WORDS.contains(&word.as_str()) || !request.contains(&word) {
            continue;
        }
        // "November" in "taxes from November" is the date, not part of a name.
        if matches!(answer.when, When::Month) && MONTH_NAMES.contains(&word.as_str()) {
            continue;
        }
        let word = singular(&word).to_string();
        // "photos" in "photos over 5 MB" is the type, not part of a name.
        let is_type = !extensions.is_empty()
            && (TYPE_WORDS.contains(&word.as_str()) || extensions.contains(&word));
        if !is_type && !name_words.contains(&word) {
            name_words.push(word);
        }
    }

    Ok(Filters {
        name_words,
        extensions,
        modified_after: from.map(|d| d.to_string()),
        modified_before: to.map(|d| d.to_string()),
        min_size_bytes: mentioned_size(min_size.as_deref(), &request)?,
        max_size_bytes: mentioned_size(max_size.as_deref(), &request)?,
        loose: None,
    })
}

/// Words about time, about size, and small words that describe nothing.
const TIME: &[&str] = &[
    "today",
    "yesterday",
    "day",
    "days",
    "week",
    "weeks",
    "month",
    "months",
    "year",
    "years",
    "since",
    "before",
    "after",
    "until",
    "older",
    "newer",
    "recent",
];
const SIZE: &[&str] = &["kb", "mb", "gb", "bigger", "larger", "smaller", "size"];
const SMALL: &[&str] = &[
    "i",
    "ve",
    "is",
    "are",
    "was",
    "were",
    "than",
    "this",
    "last",
    "past",
    "over",
    "under",
    "above",
    "below",
    "between",
    "more",
    "less",
    "most",
    "least",
    "at",
    "by",
    "or",
    "changed",
    "edited",
    "modified",
    "created",
    "made",
    "those",
    "these",
    "every",
    "everything",
];

/// Whether a word says nothing about a file's name: filler, or words about
/// type, date or size.
pub fn is_small_word(word: &str) -> bool {
    let single = singular(word);
    [FILLER_WORDS, SMALL, TIME, SIZE, MONTH_NAMES]
        .iter()
        .any(|list| list.contains(&word) || list.contains(&single))
        || word.is_empty()
        || word.starts_with(|c: char| c.is_ascii_digit())
        || is_type_word(word)
}

pub fn is_type_word(word: &str) -> bool {
    let single = singular(word);
    TYPE_WORDS.contains(&single) || endings(single, "").is_some()
}

/// Words that a search understands, but that are too vague to move files by.
pub fn is_vague(word: &str) -> bool {
    loose::is_order_word(word) || ["recent", "older", "newer"].contains(&word)
}

/// How a message starts if part of a request wasn't understood.
pub const UNCLEAR: &str = "I couldn't tell which";

/// Makes sure no word was ignored before files are changed. The model can drop
/// a topic word, which would match more files than the user described. A word
/// that nothing accounts for must then be in the file name.
pub fn use_every_word(mut filters: Filters, words: &str) -> Result<Filters, String> {
    let has_dates = filters.modified_after.is_some() || filters.modified_before.is_some();
    let has_sizes = filters.min_size_bytes.is_some() || filters.max_size_bytes.is_some();
    let words = words.to_lowercase();
    let mut types = Vec::new();
    for word in words
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let single = singular(word);
        let is = |list: &[&str]| list.contains(&word) || list.contains(&single);
        if is(TIME) {
            if !has_dates {
                return Err("I couldn't tell which dates you mean. Try rewording them.".to_string());
            }
        } else if is(SIZE) {
            if !has_sizes {
                return Err("I couldn't tell which size you mean. Try rewording it.".to_string());
            }
        } else if filters.name_words.iter().any(|w| w.contains(single))
            || is(FILLER_WORDS)
            || is(SMALL)
            || (has_dates && is(MONTH_NAMES))
            || ((has_dates || has_sizes) && word.starts_with(|c: char| c.is_ascii_digit()))
        {
            // Already used, or not about the files.
        } else if let Some(endings) = endings(single, "") {
            types.extend(endings);
        } else if !is(TYPE_WORDS) {
            filters.name_words.push(single.to_string());
        }
    }
    if filters.extensions.is_empty() {
        let mut seen = HashSet::new();
        types.retain(|e| seen.insert(e.clone()));
        filters.extensions = types;
    }
    Ok(filters)
}

/// "taxes" should also find "Tax Return". Search looks for the text anywhere in
/// a name, so a shorter word still finds the longer one.
pub fn singular(word: &str) -> &str {
    let stem = if ["xes", "ches", "shes", "sses"]
        .iter()
        .any(|end| word.ends_with(end))
    {
        &word[..word.len() - 2]
    } else if word.ends_with('s') && !["ss", "us", "is"].iter().any(|end| word.ends_with(end)) {
        &word[..word.len() - 1]
    } else {
        word
    };
    if stem.chars().count() >= 3 {
        stem
    } else {
        word
    }
}

/// Times that are written out plainly don't need the model's opinion.
fn stated_time(request: &str) -> Option<When> {
    let words: Vec<&str> = request
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    // "since last week" and similar are ranges, so leave those to the model.
    if [
        "since", "before", "after", "until", "older", "newer", "between",
    ]
    .iter()
    .any(|w| words.contains(w))
    {
        return None;
    }
    let text = format!(" {} ", words.join(" "));
    let mut found = [
        (" today ", When::Today),
        (" yesterday ", When::Yesterday),
        (" this week ", When::ThisWeek),
        (" last week ", When::LastWeek),
        (" this month ", When::ThisMonth),
        (" last month ", When::LastMonth),
        (" this year ", When::ThisYear),
        (" last year ", When::LastYear),
    ]
    .into_iter()
    .filter(|(phrase, _)| text.contains(phrase));
    let first = found.next()?.1;
    // With two different times, let the model decide.
    found.next().is_none().then_some(first)
}

/// Puts a single size on the right side, since "over" and "under" are clear.
fn stated_sizes(
    min: Option<String>,
    max: Option<String>,
    request: &str,
) -> (Option<String>, Option<String>) {
    let has = |list: &[&str]| {
        request
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| list.contains(&w))
    };
    let over = has(&["over", "above", "bigger", "larger", "more", "least"]);
    let under = has(&["under", "below", "smaller", "less", "most"]);
    match (min, max) {
        (None, Some(size)) if over && !under => (Some(size), None),
        (Some(size), None) if under && !over => (None, Some(size)),
        unchanged => unchanged,
    }
}

fn date_range(answer: &Answer, today: Date) -> Result<(Option<Date>, Option<Date>), String> {
    let unclear = || "The dates in that request weren't clear. Try rewording them.".to_string();
    let back = |days: i64| today.checked_sub(Duration::days(days)).ok_or_else(unclear);
    let this_monday = back(today.weekday().number_days_from_monday().into())?;
    let (this_year, this_month) = (today.year(), today.month());

    let (from, to) = match answer.when {
        When::AnyTime => return Ok((None, None)),
        When::Today => (today, today),
        When::Yesterday => (back(1)?, back(1)?),
        When::ThisWeek => (this_monday, this_monday + Duration::days(6)),
        When::LastWeek => (
            this_monday - Duration::days(7),
            this_monday - Duration::days(1),
        ),
        When::ThisMonth => whole_month(this_year, this_month).ok_or_else(unclear)?,
        When::LastMonth => {
            let year = this_year - i32::from(this_month == Month::January);
            whole_month(year, this_month.previous()).ok_or_else(unclear)?
        }
        When::ThisYear => whole_year(this_year).ok_or_else(unclear)?,
        When::LastYear => whole_year(this_year - 1).ok_or_else(unclear)?,
        When::LastNDays => {
            let days = answer.days.filter(|d| *d > 0).ok_or_else(unclear)?;
            (back(i64::from(days) - 1)?, today)
        }
        When::Month => {
            let month = answer
                .month
                .and_then(|m| Month::try_from(m).ok())
                .ok_or_else(unclear)?;
            // With no year given, use the latest one that isn't in the future.
            let latest = this_year - i32::from(u8::from(month) > u8::from(this_month));
            whole_month(answer.year.unwrap_or(latest), month).ok_or_else(unclear)?
        }
        When::Year => answer.year.and_then(whole_year).ok_or_else(unclear)?,
        When::Between => {
            let from = answer.from.as_deref().map(parse_date).transpose()?;
            let to = answer.to.as_deref().map(parse_date).transpose()?;
            if from.is_none() && to.is_none() {
                // "between 2 MB and 10 MB" is about size, not time.
                let has_size = answer.min_size.is_some() || answer.max_size.is_some();
                return if has_size {
                    Ok((None, None))
                } else {
                    Err(unclear())
                };
            }
            return Ok((from, to));
        }
    };
    Ok((Some(from), Some(to)))
}

fn whole_month(year: i32, month: Month) -> Option<(Date, Date)> {
    let first = Date::from_calendar_date(year, month, 1).ok()?;
    let last = Date::from_calendar_date(year, month, month.length(year)).ok()?;
    Some((first, last))
}

fn whole_year(year: i32) -> Option<(Date, Date)> {
    let first = Date::from_calendar_date(year, Month::January, 1).ok()?;
    let last = Date::from_calendar_date(year, Month::December, 31).ok()?;
    Some((first, last))
}

/// Ignores a size the model made up: its number has to be in the request.
fn mentioned_size(size: Option<&str>, request: &str) -> Result<Option<u64>, String> {
    let number = |text: &str| text.split(' ').next().unwrap_or_default().to_string();
    size.filter(|s| {
        let wanted = number(s);
        request
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .any(|found| found.trim_matches('.') == wanted)
    })
    .map(parse_size)
    .transpose()
}

/// Reads a size such as "5 MB".
fn parse_size(text: &str) -> Result<u64, String> {
    let error = || format!("\"{text}\" isn't a size macbar understands.");
    let (number, unit) = text.split_once(' ').ok_or_else(error)?;
    let number: f64 = number.parse().map_err(|_| error())?;
    let unit: f64 = match unit {
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return Err(error()),
    };
    if !(0.0..=1_000_000.0).contains(&number) {
        return Err(error());
    }
    Ok((number * unit).round() as u64)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Monday, December 28, 2026.
    pub fn test_day() -> Date {
        Date::from_calendar_date(2026, Month::December, 28).unwrap()
    }

    fn dates(when: &str, today: Date) -> (Option<String>, Option<String>) {
        let answer = format!(r#"{{"name_words":[],"types":[],{when}}}"#);
        let filters = to_filters(&answer, "", today).unwrap();
        (filters.modified_after, filters.modified_before)
    }

    fn range(from: &str, to: &str) -> (Option<String>, Option<String>) {
        (Some(from.to_string()), Some(to.to_string()))
    }

    #[test]
    fn dates_are_worked_out_in_rust() {
        let day = test_day();
        for (when, from, to) in [
            (r#""when":"today""#, "2026-12-28", "2026-12-28"),
            (r#""when":"yesterday""#, "2026-12-27", "2026-12-27"),
            (r#""when":"this_week""#, "2026-12-28", "2027-01-03"),
            (r#""when":"last_week""#, "2026-12-21", "2026-12-27"),
            (r#""when":"last_month""#, "2026-11-01", "2026-11-30"),
            (r#""when":"last_year""#, "2025-01-01", "2025-12-31"),
            (
                r#""when":"last_n_days","days":7"#,
                "2026-12-22",
                "2026-12-28",
            ),
            (r#""when":"month","month":6"#, "2026-06-01", "2026-06-30"),
            (
                r#""when":"month","month":2,"year":2024"#,
                "2024-02-01",
                "2024-02-29",
            ),
            (r#""when":"year","year":2020"#, "2020-01-01", "2020-12-31"),
        ] {
            assert_eq!(dates(when, day), range(from, to), "{when}");
        }
        assert_eq!(dates(r#""when":"any_time""#, day), (None, None));
        assert_eq!(
            dates(r#""when":"between","from":"2026-10-05""#, day),
            (Some("2026-10-05".to_string()), None)
        );
    }

    #[test]
    fn january_looks_back_to_the_previous_year() {
        let january = Date::from_calendar_date(2027, Month::January, 2).unwrap();
        assert_eq!(
            dates(r#""when":"last_month""#, january),
            range("2026-12-01", "2026-12-31")
        );
        assert_eq!(
            dates(r#""when":"month","month":6"#, january),
            range("2026-06-01", "2026-06-30")
        );
    }

    #[test]
    fn made_up_and_filler_words_are_dropped() {
        let answer =
            r#"{"name_words":["Taxes","My","secret","tax files"],"types":[],"when":"any_time"}"#;
        let filters = to_filters(answer, "find my taxes files", test_day()).unwrap();
        assert_eq!(filters.name_words, ["tax"]);
    }

    #[test]
    fn plurals_are_shortened_safely() {
        for (word, expected) in [
            ("taxes", "tax"),
            ("invoices", "invoice"),
            ("sketches", "sketch"),
            ("glass", "glass"),
            ("status", "status"),
            ("thesis", "thesis"),
            ("gas", "gas"),
            ("été", "été"),
        ] {
            assert_eq!(singular(word), expected);
        }
    }

    #[test]
    fn sizes_are_worked_out_in_rust() {
        assert_eq!(parse_size("5 MB"), Ok(5 * 1024 * 1024));
        assert_eq!(parse_size("1.5 KB"), Ok(1536));
        for bad in ["5", "5 TB", "-1 MB", "inf MB", "NaN MB"] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn type_words_are_dropped_only_with_a_type() {
        let words = |types| {
            let answer =
                format!(r#"{{"name_words":["slides","beach"],"types":{types},"when":"any_time"}}"#);
            to_filters(&answer, "beach slides", test_day())
                .unwrap()
                .name_words
        };
        assert_eq!(words(r#"["presentation"]"#), ["beach"]);
        assert_eq!(words("[]"), ["slide", "beach"]);
    }

    #[test]
    fn other_types_are_file_endings_and_still_get_checked() {
        let filters = |t: &str, request| {
            let answer = format!(r#"{{"name_words":[],"types":["{t}"],"when":"any_time"}}"#);
            to_filters(&answer, request, test_day()).unwrap()
        };
        assert_eq!(filters(".ZIP", "").extensions, ["zip"]);
        assert_eq!(filters("jpg", "").extensions, ["jpg"]);
        assert_eq!(filters("blend", "my .blend files").extensions, ["blend"]);
        assert!(filters("zip", "").validate().is_ok());
        assert!(filters("/exe", "open ./exe").validate().is_err());
    }

    #[test]
    fn an_unknown_type_becomes_a_topic_word() {
        let answer = r#"{"name_words":["passport"],"types":["scan","invented"],"when":"any_time"}"#;
        let filters = to_filters(answer, "passport scan", test_day()).unwrap();
        assert_eq!(filters.name_words, ["passport", "scan"]);
        assert!(filters.extensions.is_empty());
    }

    #[test]
    fn months_are_dates_only_when_used_as_dates() {
        let words = |when| {
            let answer = format!(r#"{{"name_words":["november"],"types":[],{when}}}"#);
            to_filters(&answer, "november", test_day())
                .unwrap()
                .name_words
        };
        assert!(words(r#""when":"month","month":11"#).is_empty());
        assert_eq!(words(r#""when":"any_time""#), ["november"]);
    }

    #[test]
    fn a_size_range_is_not_a_date_range() {
        let answer =
            r#"{"name_words":[],"types":[],"when":"between","min_size":"2 MB","max_size":"10 MB"}"#;
        let filters = to_filters(answer, "between 2 MB and 10 MB", test_day()).unwrap();
        assert!(filters.modified_after.is_none() && filters.modified_before.is_none());
        assert_eq!(filters.min_size_bytes, Some(2 * 1024 * 1024));
    }

    #[test]
    fn plainly_stated_times_win() {
        let after = |request| {
            let answer = r#"{"name_words":[],"types":[],"when":"last_week"}"#;
            to_filters(answer, request, test_day())
                .unwrap()
                .modified_after
                .unwrap()
        };
        assert_eq!(after("files from This Week"), "2026-12-28");
        assert_eq!(after("changed yesterday."), "2026-12-27");
        // Not clear enough, so the model's choice stands.
        for request in ["since last month", "today or yesterday", "usa today"] {
            let expected = if request == "usa today" {
                "2026-12-28"
            } else {
                "2026-12-21"
            };
            assert_eq!(after(request), expected, "{request}");
        }
    }

    #[test]
    fn over_and_under_decide_the_side() {
        let sizes = |field: &str, request| {
            let answer =
                format!(r#"{{"name_words":[],"types":[],"when":"any_time","{field}":"5 MB"}}"#);
            let filters = to_filters(&answer, request, test_day()).unwrap();
            (
                filters.min_size_bytes.is_some(),
                filters.max_size_bytes.is_some(),
            )
        };
        assert_eq!(sizes("max_size", "larger than 5 MB"), (true, false));
        assert_eq!(sizes("min_size", "under 5 MB"), (false, true));
        assert_eq!(sizes("min_size", "around 5 MB"), (true, false));
    }

    #[test]
    fn a_clear_type_word_sets_the_type() {
        let answer = r#"{"name_words":["photos","wedding"],"types":[],"when":"any_time"}"#;
        let filters = to_filters(answer, "wedding photos", test_day()).unwrap();
        assert_eq!(filters.name_words, ["wedding"]);
        assert!(filters.extensions.contains(&"jpg".to_string()));
    }

    #[test]
    fn made_up_sizes_are_dropped() {
        let answer = r#"{"name_words":[],"types":[],"when":"any_time","min_size":"5 MB"}"#;
        let size = |request| {
            to_filters(answer, request, test_day())
                .unwrap()
                .min_size_bytes
        };
        assert_eq!(size("over 5MB."), Some(5 * 1024 * 1024));
        assert_eq!(size("over 5."), Some(5 * 1024 * 1024));
        assert_eq!(size("over 15 MB"), None);
        assert_eq!(size("large files"), None);
    }

    #[test]
    fn unusable_answers_are_refused() {
        for answer in [
            "not json",
            r#"{"name_words":[],"types":[],"when":"any_time","folder":"C:\\Windows"}"#,
            r#"{"name_words":[],"types":"pdf","when":"any_time"}"#,
            r#"{"name_words":[],"types":[],"when":"month"}"#,
            r#"{"name_words":[],"types":[],"when":"month","month":13}"#,
            r#"{"name_words":[],"types":[],"when":"last_n_days","days":0}"#,
            r#"{"name_words":[],"types":[],"when":"between"}"#,
            r#"{"name_words":[],"types":[],"when":"between","from":"2026-02-31"}"#,
        ] {
            assert!(to_filters(answer, "", test_day()).is_err(), "{answer}");
        }
    }

    #[test]
    fn requests_are_checked_before_sending() {
        let day = test_day();
        assert!(prepare("   ", day).is_err());
        assert!(prepare(&"a".repeat(501), day).is_err());
        assert_eq!(
            prepare("tax\nfiles", day).unwrap(),
            "Request: tax files\n(Date: Monday 2026-12-28)"
        );
    }

    #[test]
    fn dropped_words_are_put_back_before_files_change() {
        let photos = || Filters {
            extensions: endings("photo", "").unwrap(),
            ..Filters::default()
        };
        let words = |filters, text| use_every_word(filters, text).map(|f| f.name_words);
        assert_eq!(words(photos(), "the IMG photos"), Ok(vec!["img".into()]));
        assert_eq!(words(photos(), "all my photos"), Ok(vec![]));
        assert_eq!(words(photos(), "photo 12"), Ok(vec!["12".into()]));
        // A dropped date or size stops the request.
        assert!(words(photos(), "photos from last week").is_err());
        assert!(words(photos(), "photos over 5 MB").is_err());
        let dated = Filters {
            modified_after: Some("2026-05-01".into()),
            ..photos()
        };
        assert_eq!(words(dated, "photos from May 2026"), Ok(vec![]));
        // A dropped type is put back.
        let tax = Filters {
            name_words: vec!["tax".into()],
            ..Filters::default()
        };
        let fixed = use_every_word(tax, "tax PDFs").unwrap();
        assert_eq!(fixed.extensions, ["pdf"]);
        assert_eq!(fixed.name_words, ["tax"]);
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Sample {
        request: String,
        #[serde(default)]
        words: Vec<String>,
        #[serde(default)]
        kinds: Vec<String>,
        #[serde(default)]
        extensions: Vec<String>,
        from: Option<String>,
        to: Option<String>,
        min: Option<String>,
        max: Option<String>,
    }

    impl Sample {
        fn expected(&self) -> Filters {
            let kinds = self.kinds.iter().flat_map(|k| endings(k, "").unwrap());
            Filters {
                name_words: self.words.clone(),
                extensions: kinds.chain(self.extensions.clone()).collect(),
                modified_after: self.from.clone(),
                modified_before: self.to.clone(),
                min_size_bytes: self.min.as_deref().map(|s| parse_size(s).unwrap()),
                max_size_bytes: self.max.as_deref().map(|s| parse_size(s).unwrap()),
                loose: None,
            }
        }
    }

    fn sorted(mut filters: Filters) -> Filters {
        filters.name_words.sort();
        filters.extensions.sort();
        filters
    }

    #[derive(Deserialize)]
    struct LooseSample {
        request: String,
        want: Vec<String>,
    }

    /// Searches made-up files with each loose request. It's correct if the
    /// first result is one that was wanted, and the rest are in the first five.
    pub fn score_loose(file: &str, ask: impl Fn(&str) -> Result<String, String>) -> (usize, usize) {
        let files = crate::search::tests::made_up_files();
        let samples: Vec<LooseSample> = serde_json::from_str(file).unwrap();
        let mut correct = 0;
        for sample in &samples {
            let started = std::time::Instant::now();
            let answer = ask(&prepare(&sample.request, test_day()).unwrap()).unwrap_or_default();
            let seconds = started.elapsed().as_secs_f32();
            let filters = to_loose_filters(&answer, &sample.request, test_day());
            let found = files.search(filters.clone());
            let passed = found.first().is_some_and(|f| sample.want.contains(f))
                && sample
                    .want
                    .iter()
                    .all(|w| found.iter().take(5).any(|f| f == w));
            correct += usize::from(passed);
            let word = if passed { "PASS" } else { "MISS" };
            println!(
                "{word} {seconds:.1}s  {}  ->  {:?}",
                sample.request,
                &found[..found.len().min(5)]
            );
            if !passed {
                println!(
                    "  model: {answer}\n  filters: {filters:?}\n  wanted: {:?}",
                    sample.want
                );
            }
        }
        println!("SCORE {correct} of {}", samples.len());
        (correct, samples.len())
    }

    /// Prints every answer and returns (correct, total). A request only counts
    /// as correct if every filter matches exactly.
    pub fn score(file: &str, ask: impl Fn(&str) -> Result<String, String>) -> (usize, usize) {
        let samples: Vec<Sample> = serde_json::from_str(file).unwrap();
        let mut correct = 0;
        for sample in &samples {
            let started = std::time::Instant::now();
            let answer = ask(&prepare(&sample.request, test_day()).unwrap());
            let seconds = started.elapsed().as_secs_f32();
            let got = answer
                .clone()
                .and_then(|a| to_filters(&a, &sample.request, test_day()))
                .map(sorted);
            let expected = sorted(sample.expected());
            if got.as_ref() == Ok(&expected) {
                correct += 1;
                println!("PASS {seconds:.1}s  {}", sample.request);
            } else {
                println!(
                    "MISS {seconds:.1}s  {}\n  model:    {answer:?}\n  got:      {got:?}\n  expected: {expected:?}",
                    sample.request
                );
            }
        }
        println!("SCORE {correct} of {}", samples.len());
        (correct, samples.len())
    }
}
