//! Days as squares: the more happened, the larger. The best one looks at you.
//!
//! A day is a number, counted from 1970, as the hub counts them.
use crate::people::thread;
use crate::page::{count, lines};
use knujia_hub::view::pace::Pace;
use knujia_hub::view::short;
use maud::{Html, html};
use std::ops::RangeInclusive;

/// So many weeks have a year in them, and today.
const WEEKS: i64 = 53;
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// What somebody looks at: the last twelve months, or one of the years before.
pub struct Shown {
    pub year: Option<i64>,
    pub days: RangeInclusive<i64>,
    /// The years there are, the newest first. None as long as everything is in the last twelve months.
    pub years: Vec<i64>,
}

/// The day of somebody east of the hub begins earlier, and what they land is on it. More than a day ahead is nobody.
pub fn latest(had: &[(i64, i64)], today: i64) -> i64 {
    had.last().map_or(today, |(day, _)| today.max(*day)).min(today + 1)
}

/// `had` is every day with something on it, the oldest first. A year with nothing is none that one can ask for.
pub fn shown(had: &[(i64, i64)], asked: Option<i64>, today: i64) -> Shown {
    let lately = monday(today) - 7 * (WEEKS - 1)..=today;
    let mut years: Vec<i64> = had.iter().map(|(day, _)| date(*day).0).chain([date(today).0]).collect();
    years.sort_unstable_by(|a, b| b.cmp(a));
    years.dedup();
    if had.first().is_none_or(|(day, _)| day >= lately.start()) {
        years.clear();
    }
    let year = asked.filter(|year| years.contains(year));
    Shown { year, days: year.map_or(lately, |year| first_of(year)..=first_of(year + 1) - 1), years }
}

/// Days in weeks, on a phone in two halves. `had` is what is on them.
pub fn year(had: &[(i64, i64)], days: &RangeInclusive<i64>, today: i64, chosen: Option<i64>, address: &dyn Fn(i64) -> String) -> Html {
    let (begin, weeks) = (monday(*days.start()), (monday(*days.end()) - monday(*days.start())) / 7 + 1);
    let (most, best) = largest(had.iter());
    // A month's name stands below the week in which it begins.
    let named = |week: i64| { let (_, month, day) = date(week + 6); (day <= 7 && days.contains(&(week + 7 - day))).then(|| &MONTHS[month as usize - 1][..3]) };
    html! {
        div class="days year" style={ "--weeks:" (weeks) } {
            @for week in (0..weeks).map(|week| begin + 7 * week) {
                div {
                    @for day in week..week + 7 {
                        @let n = had.binary_search_by_key(&day, |(day, _)| *day).map_or(0, |at| had[at].1);
                        @if n > 0 {
                            @let is_shown = chosen.map_or(Some(day) == best, |chosen| chosen == day);
                            a href=(address(day)) tabindex=(if is_shown { "0" } else { "-1" }) aria-label=(told(day, n, today)) aria-current=[(chosen == Some(day)).then_some("date")] { (square(n, most, best == Some(day))) }
                        } @else { i class=(if !days.contains(&day) { "out" } else if day > today { "none later" } else { "none" }) {} }
                    }
                    @if let Some(month) = named(week) { span { (month) } }
                }
            }
        }
    }
}

/// The last days in one row, small.
pub fn row(had: &[(i64, i64)], today: i64) -> Html {
    let days = today - 29..=today;
    let (most, best) = largest(had.iter().filter(|(day, _)| days.contains(day)));
    html! {
        div class="days row" aria-hidden="true" {
            @for day in days {
                @match had.iter().find(|(had, n)| *had == day && *n > 0) {
                    Some((_, n)) => (square(*n, most, best == Some(day))),
                    None => i class="none" {},
                }
            }
        }
    }
}

/// Where a day of somebody is on their page, which shows the last twelve months unless it is asked for a year.
pub fn of_somebody(name: &str, day: i64, today: i64) -> String {
    let year = if day < monday(today) - 7 * (WEEKS - 1) { format!("year={}&", date(day).0) } else { String::new() };
    format!("/{name}?{year}day={day}#day")
}

fn square(n: i64, most: i64, is_best: bool) -> Html {
    let size = if is_best { 100.0 } else { 34.0 + 58.0 * (n as f64 / most as f64).min(1.0).sqrt() };
    html! {
        i style={ (format!("--s:{size:.0}")) } { @if is_best { svg viewBox="0 0 24 24" { path d="M6.6 12.6C7.4 10.6 9.4 10.6 10.2 12.6M13.8 12.6C14.6 10.6 16.6 10.6 17.4 12.6" {} } } }
    }
}

/// How much is a lot, and which day was the best. One wild day doesn't make all others small.
fn largest<'a>(had: impl Iterator<Item = &'a (i64, i64)>) -> (i64, Option<i64>) {
    let mut all: Vec<(i64, i64)> = had.filter(|(_, n)| *n > 0).map(|(day, n)| (*n, -day)).collect();
    all.sort_unstable();
    (all.get(all.len() * 97 / 100).map_or(1, |(n, _)| *n), all.last().map(|(_, day)| -day))
}

fn monday(day: i64) -> i64 {
    // 1970 began on a Thursday.
    day - (day + 3).rem_euclid(7)
}

/// "23 December: 1,211 contributions"
pub fn told(day: i64, n: i64, today: i64) -> String {
    let n = usize::try_from(n).unwrap_or_default();
    format!("{}: {}", said(day, today), if n == 1 { "one contribution".into() } else { format!("{} contributions", count(n).to_lowercase()) })
}

/// "Today", "23 December", or with its year if that is another one.
pub fn said(day: i64, today: i64) -> String {
    let (year, month, of_month) = date(day);
    match today - day {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if year == date(today).0 => format!("{of_month} {}", MONTHS[month as usize - 1]),
        _ => format!("{of_month} {} {year}", MONTHS[month as usize - 1]),
    }
}

/// The same in the middle of a sentence.
pub fn inside(day: i64, today: i64) -> String {
    if today - day < 2 { said(day, today).to_lowercase() } else { said(day, today) }
}

/// "23 Dec", where there is little room.
pub fn brief(day: i64) -> String {
    let (_, month, day) = date(day);
    format!("{day} {}", &MONTHS[month as usize - 1][..3])
}

/// The first of January.
fn first_of(year: i64) -> i64 {
    let before = year - 1;
    365 * before + before.div_euclid(4) - before.div_euclid(100) + before.div_euclid(400) - 719_162
}

/// Year, month and day.
fn date(day: i64) -> (i64, i64, i64) {
    // Years that begin in March end with the day that is there only sometimes.
    let day = day + 719_468;
    let era = day.div_euclid(146_097);
    let of_era = day.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let month_of_year = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month_of_year <= 2), month_of_year, of_year - (153 * month + 2) / 5 + 1)
}

/// So many squares can stand above each other before one can't tell them apart.
const HIGH: usize = 10;
/// So many letters of a title.
const LONG: usize = 90;

/// What has landed lately: every square is a change, in the colour of whoever made it.
pub fn pace(base: &str, pace: &Pace) -> Html {
    let hours = pace.each < 86_400_000;
    let most = pace.columns.iter().map(Vec::len).max().unwrap_or(0);
    // The fewer there are, the wider they stand.
    let wide = if hours { 3 } else if pace.columns.len() > 14 { 2 } else { 4 };
    // Of very many, one stands for a few.
    let each = most.div_ceil(HIGH * wide).max(1);
    let label = |n: usize| {
        let at = pace.begins + pace.each * n as i64;
        if hours { format!("{}:00", at.div_euclid(3_600_000).rem_euclid(24)) } else { brief(at.div_euclid(86_400_000)) }
    };
    if most == 0 {
        return html! {};
    }
    html! { section {
        dl class="numbers" { div { dt { @if hours { "Changes since yesterday" } @else { "Changes in " (pace.columns.len()) " days" } } dd { (count(pace.count())) } }
            @if pace.lines != (0, 0) { div { dt { "Lines" } dd { (lines(pace.lines.0, pace.lines.1)) } } }
        }
        // On a phone two hours are one column, or nobody would see the squares.
        div class={ "pace" @if hours { " hours" } } style={ (format!("--columns:{};--wide:{wide};--narrow:{}", pace.columns.len(), wide - 1)) } {
            @for (i, two) in pace.columns.chunks(2).enumerate() {
                div { @for (n, column) in (2 * i..).zip(two) {
                    // What somebody points at stays the same square when something lands.
                    div data-key={ "at " (pace.begins + pace.each * n as i64) } {
                        // days.js says more of each as soon as somebody points at it, and with keys all of them are one stop.
                        @for some in column.chunks(each) {
                            @let square = &some[0];
                            a href={ (base) "/" (square.id) } tabindex="-1" style={ "--agent:" (thread(&square.agent, square.n)) } aria-label={ (square.agent) ": " (short(&square.title, LONG)) } data-at=(square.at) data-lines={ (square.added) " " (square.removed) } data-more=[(some.len() > 1).then(|| some.len() - 1)] {}
                        }
                        @if n % (if hours { 4 } else { 7 }) == 0 && n + 3 < pace.columns.len() { span { (label(n)) } }
                    }
                } }
            }
        }
        div class="told" { p class="lead" { "Every square is " @if each == 1 { "one change" } @else { (count(each).to_lowercase()) " changes" } ", in the colour of whoever made it." } }
    } }
}
