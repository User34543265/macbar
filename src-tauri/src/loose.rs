//! Forgiving matching for searches, such as other words with the same meaning,
//! typing mistakes and rough dates.
//!
//! Only searches use this, because the worst it can do is show an extra file.
//! Moving and renaming keep to exact matches.

use crate::search::Filters;
use serde::{Deserialize, Serialize};
use time::{Date, Duration, Month};

pub const MAX_EXTRA_WORDS: usize = 24;

/// Extra details for a loose search. The page passes this back unchanged and
/// `Filters::validate` checks it like everything else.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Loose {
    /// Other words the files might use, such as "cv" for "resume".
    pub similar: Vec<String>,
    /// Words that raise a file in the list but aren't needed.
    pub hints: Vec<String>,
    pub order: Order,
    /// "2025 taxes" may mean the year in the name, not the year it was changed.
    pub year: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Newest,
    Oldest,
    Largest,
    Smallest,
}

/// Words people swap for each other when describing files.
const SAME_MEANING: &[&[&str]] = &[
    &["resume", "cv"],
    &["bill", "invoice", "receipt", "statement"],
    &["contract", "agreement", "lease"],
    &["tax", "irs", "w2", "1040", "1099"],
    &["insurance", "policy", "coverage"],
    &["car", "vehicle", "auto"],
    &["holiday", "vacation", "trip", "travel"],
    &["flight", "plane", "airline", "boarding", "itinerary"],
    &["ticket", "booking", "reservation", "confirmation"],
    &["homework", "assignment", "coursework"],
    &["salary", "payslip", "paystub", "payroll"],
    &["budget", "expense", "finance"],
    &["manual", "guide", "instruction", "handbook"],
    &["estimate", "quote"],
    &["electric", "electricity", "power", "utility"],
    &["house", "home"],
    &["apartment", "flat"],
    &["doctor", "medical", "health"],
    &["schedule", "timetable", "calendar"],
    &["report", "writeup"],
    &["number", "figure"],
    &["picture", "photo", "image", "img", "pic"],
    &["talk", "speech", "pitch"],
];

/// Words that say nothing about which file is meant.
const CHATTER: &[&str] = &[
    "am",
    "are",
    "as",
    "at",
    "be",
    "been",
    "but",
    "by",
    "can",
    "changed",
    "come",
    "coming",
    "could",
    "created",
    "did",
    "do",
    "does",
    "doing",
    "done",
    "downloaded",
    "edited",
    "everything",
    "get",
    "getting",
    "give",
    "go",
    "going",
    "got",
    "guess",
    "had",
    "has",
    "have",
    "having",
    "help",
    "her",
    "him",
    "his",
    "how",
    "i",
    "if",
    "into",
    "is",
    "it",
    "its",
    "just",
    "kind",
    "know",
    "like",
    "looking",
    "lost",
    "made",
    "make",
    "maybe",
    "mine",
    "modified",
    "need",
    "one",
    "ones",
    "open",
    "or",
    "our",
    "please",
    "put",
    "really",
    "remember",
    "saved",
    "say",
    "search",
    "see",
    "sent",
    "so",
    "some",
    "someone",
    "something",
    "somewhere",
    "sort",
    "stuff",
    "than",
    "their",
    "them",
    "there",
    "these",
    "they",
    "thing",
    "things",
    "think",
    "this",
    "those",
    "took",
    "up",
    "us",
    "use",
    "used",
    "very",
    "want",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "whose",
    "why",
    "work",
    "worked",
    "working",
    "would",
    "wrote",
    "you",
    "your",
    "written",
    "ve",
    "s",
    "m",
    "re",
    "t",
    "d",
    "ll",
    "was",
];

/// Words about time that a rough date has already used up.
const TIME_WORDS: &[&str] = &[
    "ago",
    "around",
    "back",
    "beginning",
    "couple",
    "day",
    "days",
    "during",
    "early",
    "end",
    "few",
    "last",
    "lately",
    "late",
    "mid",
    "middle",
    "month",
    "months",
    "morning",
    "night",
    "over",
    "past",
    "recent",
    "recently",
    "several",
    "since",
    "before",
    "after",
    "until",
    "older",
    "newer",
    "between",
    "start",
    "today",
    "tonight",
    "week",
    "weekend",
    "weeks",
    "year",
    "years",
    "yesterday",
];
const SEASONS: &[(&str, u8)] = &[
    ("spring", 3),
    ("summer", 6),
    ("fall", 9),
    ("autumn", 9),
    ("winter", 12),
];
/// A month and a day.
type MonthDay = (u8, u8);
/// Name, then the first and last day to look at.
const HOLIDAYS: &[(&str, MonthDay, MonthDay)] = &[
    ("christmas", (12, 18), (12, 31)),
    ("xmas", (12, 18), (12, 31)),
    ("halloween", (10, 24), (11, 4)),
    ("thanksgiving", (11, 19), (11, 30)),
    ("valentine", (2, 10), (2, 18)),
];
const MONTHS: &[&str] = &[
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
    "jan",
    "feb",
    "mar",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "dec",
];
const DAYS: &[&str] = &[
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const ORDERS: &[(Order, &[&str])] = &[
    (
        Order::Largest,
        &[
            "big", "biggest", "large", "largest", "huge", "massive", "giant", "enormous",
        ],
    ),
    (Order::Smallest, &["small", "smallest", "tiny", "tiniest"]),
    (Order::Newest, &["newest", "latest"]),
    (Order::Oldest, &["old", "oldest", "ancient"]),
];
const SIZE_WORDS: &[&str] = &[
    "kb",
    "mb",
    "gb",
    "bigger",
    "larger",
    "smaller",
    "size",
    "under",
    "above",
    "below",
    "more",
    "less",
    "about",
    "roughly",
    "approximately",
];

fn has(list: &[&str], word: &str) -> bool {
    list.contains(&word)
}

pub fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// "old", "biggest" and similar say how to sort files, not what's in a name.
pub fn is_order_word(word: &str) -> bool {
    ORDERS.iter().any(|(_, list)| has(list, word))
}

fn year_of(word: &str) -> Option<i32> {
    let year = word.parse().ok().filter(|_| word.len() == 4)?;
    (1970..=2099).contains(&year).then_some(year)
}

/// Whether a request says anything at all about time. If not, a date the model
/// gave is made up.
pub fn mentions_time(request: &str) -> bool {
    words_of(request).iter().any(|word| {
        let w = word.as_str();
        has(TIME_WORDS, w)
            || has(MONTHS, w)
            || has(DAYS, w)
            || SEASONS.iter().any(|(s, _)| *s == w)
            || HOLIDAYS.iter().any(|(h, ..)| w.starts_with(h))
            || year_of(w).is_some()
            || (w.contains(|c: char| c.is_ascii_digit()) && request.contains(['/', '-']))
    })
}

type Range = (Option<Date>, Option<Date>);

/// Works out times that are only roughly stated. None leaves it to the model.
fn rough_dates(words: &[String], today: Date) -> Option<Range> {
    let word = |i: usize| words.get(i).map_or("", String::as_str);
    let before = |i: usize, back: usize| i.checked_sub(back).map_or("", |i| word(i));
    let contains = |w: &str| words.iter().any(|x| x == w);
    if [
        "since", "before", "after", "until", "older", "newer", "between",
    ]
    .iter()
    .any(|w| contains(w))
    {
        return None;
    }
    let minus = |days: i64| today.checked_sub(Duration::days(days));
    let both = |from: Option<Date>, to: Option<Date>| Some((Some(from?), Some(to?)));
    let year = words.iter().find_map(|w| year_of(w));

    for i in 0..words.len() {
        let w = word(i);
        let count = |at: &str| match at {
            "a" | "an" | "one" => Some(1.0),
            "two" | "couple" => Some(2.0),
            "three" | "few" => Some(3.0),
            "four" => Some(4.0),
            "five" | "several" => Some(5.0),
            "six" => Some(6.0),
            n => n.parse::<f64>().ok().filter(|n| (1.0..=100.0).contains(n)),
        };
        let unit = |w: &str| match w.trim_end_matches('s') {
            "day" => Some(1.0),
            "week" => Some(7.0),
            "month" => Some(30.4),
            "year" => Some(365.25),
            _ => None,
        };
        // "a few weeks ago", "2 months back"
        if (w == "ago" || w == "back")
            && let Some(unit) = unit(before(i, 1))
        {
            let at = if before(i, 2) == "of" { 3 } else { 2 };
            let number = count(before(i, at));
            if number.is_none() && unit > 300.0 {
                // "years ago"
                return Some((None, minus(500)));
            }
            let middle: f64 = number.unwrap_or(3.0) * unit;
            let margin = (middle * 0.4).max(unit * 0.6).max(2.0);
            return both(
                minus((middle + margin) as i64),
                minus(((middle - margin) as i64).max(0)),
            );
        }
        // "the last few weeks", "past couple of months"
        if (w == "last" || w == "past")
            && let Some(number) = count(word(i + 1)).filter(|_| word(i + 1).parse::<u8>().is_err())
            && let Some(unit) = unit(word(if word(i + 2) == "of" { i + 3 } else { i + 2 }))
        {
            return both(minus((number * unit * 1.3) as i64 + 1), Some(today));
        }
        if w == "other" && word(i + 1) == "day" {
            return both(minus(10), Some(today));
        }
        if has(&["recently", "recent", "lately"], w) && before(i, 1) != "most" {
            return both(minus(30), Some(today));
        }
        if (w == "night" && before(i, 1) == "last") || w == "tonight" {
            return both(minus(1), Some(today));
        }
        if w == "morning" && before(i, 1) == "this" {
            return Some((Some(today), Some(today)));
        }
        if w == "weekend" {
            let since_saturday = (i64::from(today.weekday().number_days_from_monday()) + 2) % 7;
            let saturday = minus(since_saturday)?;
            return both(Some(saturday), saturday.checked_add(Duration::days(1)));
        }
        if let Some(day) = DAYS.iter().position(|d| *d == w) {
            let now = i64::from(today.weekday().number_days_from_monday());
            let mut back = (now - day as i64).rem_euclid(7);
            if back == 0 && before(i, 1) == "last" {
                back = 7;
            }
            return both(minus(back), minus(back));
        }

        let leads_in = has(
            &[
                "last", "this", "the", "in", "from", "over", "during", "around", "at", "early",
                "late",
            ],
            before(i, 1),
        ) || year.is_some();
        if leads_in && let Some((_, start)) = SEASONS.iter().find(|(s, _)| *s == w) {
            let season = |year: i32| -> Option<(Date, Date)> {
                let first =
                    Date::from_calendar_date(year, Month::try_from(*start).ok()?, 1).ok()?;
                Some((first, first.checked_add(Duration::days(91))?))
            };
            if let Some(year) = year {
                let (from, to) = season(if *start == 12 { year - 1 } else { year })?;
                return Some((Some(from), Some(to)));
            }
            // The latest one that has started, or finished for "last".
            let finished = before(i, 1) == "last";
            let (from, to) =
                (0..3)
                    .filter_map(|back| season(today.year() - back))
                    .find(|(from, to)| {
                        if finished {
                            *to < today
                        } else {
                            *from <= today
                        }
                    })?;
            return Some((Some(from), Some(to)));
        }
        if leads_in && let Some((_, from, to)) = HOLIDAYS.iter().find(|(h, ..)| w.starts_with(h)) {
            let day = |year: i32, (month, day): (u8, u8)| {
                Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()
            };
            let latest = (0..2)
                .map(|back| today.year() - back)
                .find(|y| day(*y, *from).is_some_and(|d| d <= today))?;
            let year = year.unwrap_or(latest);
            return both(day(year, *from), day(year, *to));
        }

        // "early 2024", "the end of last year"
        let part = match w {
            "early" => (1, 4),
            "start" | "beginning" => (1, 3),
            "mid" | "middle" => (5, 8),
            "late" => (9, 12),
            "end" => (10, 12),
            _ => continue,
        };
        let mut next = i + 1;
        while has(&["of", "in", "the"], word(next)) {
            next += 1;
        }
        let year = match (word(next), word(next + 1)) {
            ("last", "year") => today.year() - 1,
            ("this", "year") | ("year", _) => today.year(),
            (w, _) => match year_of(w) {
                Some(year) => year,
                None => continue,
            },
        };
        let month = |m: u8| Month::try_from(m).ok();
        let last = month(part.1)?;
        return both(
            Date::from_calendar_date(year, month(part.0)?, 1).ok(),
            Date::from_calendar_date(year, last, last.length(year)).ok(),
        );
    }
    None
}

/// Reads "around 5 MB" as a range.
fn rough_size(request: &str) -> Option<(u64, u64)> {
    let request = request.to_lowercase();
    let mut words = request.split_whitespace();
    words.find(|w| has(&["around", "about", "roughly", "approximately"], w))?;
    let first = words.next()?;
    let split = first
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(first.len());
    let number: f64 = first[..split].parse().ok()?;
    let unit = if split < first.len() {
        &first[split..]
    } else {
        words.next()?
    };
    let unit: f64 = match unit.trim_end_matches(|c: char| !c.is_alphanumeric()) {
        "kb" => 1024.0,
        "mb" => 1024.0 * 1024.0,
        "gb" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let size = number * unit;
    (0.0..=1e15)
        .contains(&size)
        .then_some(((size * 0.6) as u64, (size * 1.6) as u64))
}

/// Turns exact filters into forgiving ones. `similar` holds the model's
/// suggestions, and `plain` is how words are shortened and filler is spotted.
pub fn loosen(
    mut filters: Filters,
    similar: &[String],
    request: &str,
    today: Date,
    plain: impl Fn(&str) -> Option<String>,
) -> Filters {
    let words = words_of(request);

    if let Some((from, to)) = rough_dates(&words, today) {
        filters.modified_after = from.map(|d| d.to_string());
        filters.modified_before = to.map(|d| d.to_string());
    }
    let has_dates = filters.modified_after.is_some() || filters.modified_before.is_some();
    if let Some((min, max)) = rough_size(request) {
        filters.min_size_bytes = Some(min);
        filters.max_size_bytes = Some(max);
    }

    // "a 3 year old resume" isn't asking for the oldest one.
    let is_age = |i: usize| words[i] == "old" && i > 0 && words[i - 1].starts_with("year");
    let order = words.iter().enumerate().find_map(|(i, w)| {
        let found = ORDERS.iter().find(|(_, list)| has(list, w))?;
        (!is_age(i)).then_some(found.0)
    });

    let is_about_time = |w: &str| {
        has_dates
            && (has(TIME_WORDS, w)
                || has(MONTHS, w)
                || has(DAYS, w)
                || SEASONS.iter().any(|(s, _)| *s == w)
                || HOLIDAYS.iter().any(|(h, ..)| w.starts_with(h))
                || year_of(w).is_some())
    };

    let mut hints: Vec<String> = Vec::new();
    let mut topics: Vec<String> = Vec::new();
    for word in filters
        .name_words
        .iter()
        .flat_map(|w| words_of(w))
        .chain(words.iter().cloned())
    {
        let w = word.as_str();
        if has(CHATTER, w) || has(SIZE_WORDS, w) || has(TIME_WORDS, w) {
            continue;
        }
        let number_used = w.starts_with(|c: char| c.is_ascii_digit())
            && filters.min_size_bytes.or(filters.max_size_bytes).is_some();
        let Some(short) = plain(w).filter(|_| !number_used) else {
            continue;
        };
        let topic = filters
            .name_words
            .iter()
            .any(|t| words_of(t).contains(&short));
        // Words such as "old" and "christmas" may be in the name, but the date
        // or order already covers them.
        let list = if topic && !is_about_time(w) && !is_order_word(w) {
            &mut topics
        } else {
            &mut hints
        };
        if !list.contains(&short) {
            list.push(short);
        }
    }
    hints.retain(|h| !topics.contains(h));
    let nothing_else = filters.extensions.is_empty()
        && !has_dates
        && order.is_none()
        && filters.min_size_bytes.is_none()
        && filters.max_size_bytes.is_none();
    if topics.is_empty() && nothing_else {
        topics = std::mem::take(&mut hints);
    }

    let mut others: Vec<String> = Vec::new();
    let known = topics.iter().flat_map(|topic| {
        SAME_MEANING
            .iter()
            .filter(move |group| has(group, topic))
            .flat_map(|group| group.iter().map(|w| w.to_string()))
    });
    let suggested = similar
        .iter()
        .flat_map(|s| words_of(s))
        .filter(|w| w.chars().count() >= 2 && !has(CHATTER, w) && !is_about_time(w))
        .filter_map(|w| plain(&w));
    for word in known.chain(suggested) {
        if !topics.contains(&word) && !others.contains(&word) && others.len() < MAX_EXTRA_WORDS {
            others.push(word);
        }
    }

    // One word with a year, such as "2025 taxes".
    let year = words.iter().find_map(|w| year_of(w));
    topics.truncate(10);
    hints.truncate(MAX_EXTRA_WORDS);
    filters.name_words = topics;
    filters.loose = Some(Loose {
        similar: others,
        hints,
        order: order.unwrap_or_default(),
        year,
    });
    filters
}

/// A file's name, cut into words in two ways: "IMG_2210 v3" gives img, 2210,
/// v3, and also v and 3.
pub struct NameWords(Vec<String>);

impl NameWords {
    pub fn new(text: &str) -> Self {
        let mut words = words_of(text);
        let mut pieces = Vec::new();
        for word in &words {
            let mut piece = String::new();
            for c in word.chars() {
                let changes = piece
                    .chars()
                    .last()
                    .is_some_and(|l| l.is_numeric() != c.is_numeric());
                if changes {
                    pieces.push(std::mem::take(&mut piece));
                }
                piece.push(c);
            }
            if piece != *word {
                pieces.push(piece);
            }
        }
        // "BeachTrip" is two words.
        let mut spaced = String::new();
        let mut last = ' ';
        for c in text.chars() {
            if c.is_uppercase() && last.is_lowercase() {
                spaced.push(' ');
            }
            spaced.push(c);
            last = c;
        }
        pieces.extend(words_of(&spaced));
        words.extend(pieces);
        Self(words)
    }

    /// The word itself, or a longer form of it. Short words must be alone, or
    /// "cv" would match far too much.
    pub fn has(&self, word: &str) -> bool {
        let short = word.chars().count() < 3 || word.chars().all(|c| c.is_ascii_digit());
        self.0.iter().any(|w| {
            if short {
                w == word
            } else {
                w.starts_with(word) || (word.len() >= 5 && w.contains(word))
            }
        })
    }

    /// Allows small typing mistakes, and different endings such as "booking"
    /// and "booked".
    pub fn nearly_has(&self, word: &str) -> bool {
        self.0.iter().any(|w| nearly_same(word, w))
    }
}

pub fn nearly_same(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = (a.len().min(b.len()), a.len().max(b.len()));
    let has_digit = |w: &[char]| w.iter().any(|c| c.is_numeric());
    if short < 4 || a[0] != b[0] || has_digit(&a) || has_digit(&b) {
        return false;
    }
    let shared = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if shared >= 5 && shared * 10 >= long * 6 {
        return true;
    }
    let allowed = match long {
        0..=4 => 0,
        5..=7 => 1,
        _ => 2,
    };
    long - short <= allowed && mistakes(&a, &b) <= allowed
}

/// How many letters were added, missed, changed or swapped.
fn mistakes(a: &[char], b: &[char]) -> usize {
    let mut rows = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let changed = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + changed);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Date {
        crate::search::parse_date(text).unwrap()
    }

    #[test]
    fn rough_times_become_ranges() {
        // A Monday.
        let today = day("2026-12-28");
        let range = |request: &str| {
            let (from, to) = rough_dates(&words_of(request), today)?;
            let text = |d: Option<Date>| d.map_or("any".to_string(), |d| d.to_string());
            Some(format!("{} to {}", text(from), text(to)))
        };
        for (request, expected) in [
            ("photos from last summer", "2026-06-01 to 2026-08-31"),
            ("photos from summer 2024", "2024-06-01 to 2024-08-31"),
            ("skiing last winter", "2025-12-01 to 2026-03-02"),
            ("pics from around christmas", "2026-12-18 to 2026-12-31"),
            ("notes from Wednesday", "2026-12-23 to 2026-12-23"),
            ("over the weekend", "2026-12-26 to 2026-12-27"),
            ("something recent", "2026-11-28 to 2026-12-28"),
            ("report from early 2024", "2024-01-01 to 2024-04-30"),
            ("the end of last year", "2025-10-01 to 2025-12-31"),
            ("the other day", "2026-12-18 to 2026-12-28"),
            ("years ago", "any to 2025-08-15"),
        ] {
            assert_eq!(range(request).as_deref(), Some(expected), "{request}");
        }
        let includes = |request: &str, wanted: &str| {
            let (from, to) = rough_dates(&words_of(request), today).unwrap();
            from.is_none_or(|f| f <= day(wanted)) && to.is_none_or(|t| day(wanted) <= t)
        };
        assert!(includes("a few weeks ago", "2026-12-05"));
        assert!(!includes("a few weeks ago", "2026-12-27"));
        assert!(includes("a couple of years ago", "2024-08-01"));
        assert!(includes("the past few months", "2026-10-01"));
        for request in [
            "summer camp form",
            "since last summer",
            "most recent",
            "last month",
        ] {
            assert_eq!(range(request), None, "{request}");
        }
    }

    #[test]
    fn small_mistakes_are_allowed_but_other_words_are_not() {
        for (typed, name) in [
            ("budgt", "budget"),
            ("invoce", "invoice"),
            ("passprt", "passport"),
            ("recieipt", "receipt"),
            ("photography", "photographs"),
        ] {
            assert!(nearly_same(typed, name), "{typed} {name}");
        }
        for (typed, name) in [
            ("tax", "taxi"),
            ("note", "vote"),
            ("resume", "result"),
            ("internet", "interview"),
            ("1001", "1002"),
            ("car", "card"),
        ] {
            assert!(!nearly_same(typed, name), "{typed} {name}");
        }
    }

    #[test]
    fn names_are_split_into_words() {
        let name = NameWords::new("BeachTrip_IMG2210 W2.jpg");
        for word in ["beach", "trip", "img", "2210", "w2"] {
            assert!(name.has(word), "{word}");
        }
        assert!(!name.has("cv"));
        assert!(!NameWords::new("syntax cvs.txt").has("tax"));
        assert!(!NameWords::new("syntax cvs.txt").has("cv"));
    }

    #[test]
    fn rough_sizes_become_ranges() {
        let mb = 1024 * 1024;
        let (min, max) = rough_size("video of around 100MB.").unwrap();
        assert!(min < 80 * mb && max > 120 * mb);
        assert!(rough_size("about 5 mb").is_some());
        assert!(rough_size("something about 5 dogs").is_none());
        assert!(rough_size("photos over 5 MB").is_none());
    }
}
