//! A year in squares.

use knujia_site::days::{row, said, told, year};

/// The last day of 2026, a Thursday.
const TODAY: i64 = 20_818;

fn drawn(had: &[(i64, i64)], since: i64) -> String {
    year(had, since, TODAY, None, &|day| format!("?day={day}")).into_string()
}

/// What the squares are, from the first day on.
fn cells(page: &str) -> Vec<&str> {
    page.split("<i ").skip(1).map(|cell| if cell.contains("<svg") { "best" } else if cell.starts_with("style") { "some" } else if cell.contains("later") { "later" } else { "none" }).collect()
}

#[test]
fn days_have_the_names_that_people_give_them() {
    for (day, name) in [(TODAY, "Today"), (TODAY - 1, "Yesterday"), (20_513, "1 March"), (0, "1 January 1970"), (11_016, "29 February 2000"), (TODAY + 1, "1 January 2027")] {
        assert_eq!(said(day, TODAY), name);
    }
    assert_eq!([told(20_513, 1, TODAY), told(20_513, 1211, TODAY)], ["1 March: one contribution", "1 March: 1,211 contributions"]);
}

#[test]
fn a_year_ends_today_and_somebody_new_has_it_before_them() {
    // Whoever is new begins on the left, in the week of their first day, and the best day looks at them.
    let page = drawn(&[(TODAY, 1)], TODAY);
    let new = cells(&page);
    assert_eq!((new.len(), &new[..4], new[370]), (371, &["none", "none", "none", "best"][..], "later"));
    assert!(page.contains("Jan") && page.contains("aria-label=\"Today: one contribution\""), "{page}");
    assert_eq!(cells(&drawn(&[], TODAY))[3], "none");
    // After a year, it is the last one.
    let page = drawn(&[(TODAY - 500, 9), (TODAY - 300, 7), (TODAY, 1)], TODAY - 2);
    let old = cells(&page);
    assert_eq!((old.len(), &old[367..], old.iter().filter(|cell| **cell == "best").count()), (371, &["some", "later", "later", "later"][..], 1));
    // What was there before their first day here counts as well.
    assert_eq!(cells(&drawn(&[(TODAY - 70, 7)], TODAY)).iter().position(|cell| *cell == "best"), Some(3));
}

#[test]
fn more_is_larger_and_one_wild_day_makes_nothing_small() {
    let days: Vec<(i64, i64)> = (0..100).rev().map(|n| (TODAY - n, if n == 50 { 100_000 } else { 1 + n % 10 })).collect();
    let page = drawn(&days, TODAY);
    for size in ["--s:92", "--s:52", "--s:100"] {
        assert!(page.contains(size), "{size}");
    }
    assert_eq!(cells(&row(&[(TODAY - 29, 1), (TODAY - 30, 5)], TODAY).into_string())[..2], ["best", "none"]);
}
