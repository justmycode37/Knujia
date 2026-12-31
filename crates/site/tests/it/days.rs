//! A year in squares.

use knujia_site::days::{latest, row, said, shown, told, year};

/// The last day of 2026, a Thursday.
const TODAY: i64 = 20_818;

fn drawn(had: &[(i64, i64)], asked: Option<i64>) -> String {
    let shown = shown(had, asked, TODAY);
    let had: Vec<_> = had.iter().copied().filter(|(day, _)| shown.days.contains(day)).collect();
    year(&had, &shown.days, TODAY, None, &|day| format!("?day={day}")).into_string()
}

/// What the squares are, from the first day on.
fn cells(page: &str) -> Vec<&str> {
    page.split("<i ").skip(1).map(|cell| if cell.contains("<svg") { "best" } else if cell.starts_with("style") { "some" } else if cell.contains("later") { "later" } else if cell.contains("out") { "out" } else { "none" }).collect()
}

#[test]
fn days_have_the_names_that_people_give_them() {
    for (day, name) in [(TODAY, "Today"), (TODAY - 1, "Yesterday"), (20_513, "1 March"), (0, "1 January 1970"), (11_016, "29 February 2000"), (TODAY + 1, "1 January 2027")] {
        assert_eq!(said(day, TODAY), name);
    }
    assert_eq!([told(20_513, 1, TODAY), told(20_513, 1211, TODAY)], ["1 March: one contribution", "1 March: 1,211 contributions"]);
}

#[test]
fn the_last_twelve_months_end_today_also_for_somebody_new() {
    let page = drawn(&[(TODAY - 1, 1), (TODAY, 2)], None);
    let new = cells(&page);
    // Today is a Thursday, and what is left of its week is empty.
    assert_eq!((new.len(), &new[364..]), (371, &["none", "none", "some", "best", "out", "out", "out"][..]), "{page}");
    assert!(new[..366].iter().all(|cell| *cell == "none") && page.contains("aria-label=\"Today: 2 contributions\""), "{page}");
    let page = drawn(&[], None);
    let nothing = cells(&page);
    assert!(nothing.len() == 371 && nothing[..368].iter().all(|cell| *cell == "none") && nothing[368..] == ["out"; 3], "{page}");
    assert_eq!(shown(&[(TODAY - 367, 1)], Some(2026), TODAY).years, [0; 0], "all of it is there already");
}

#[test]
fn a_day_that_has_begun_in_the_east_is_there() {
    assert_eq!([&[][..], &[(TODAY - 3, 1)], &[(TODAY, 1), (TODAY + 1, 1)], &[(i64::MAX, 1)]].map(|had| latest(had, TODAY)), [TODAY, TODAY, TODAY + 1, TODAY + 1]);
}

#[test]
fn a_year_goes_from_its_first_to_its_last_day() {
    // 2024 begins on a Monday and has a day more, 2023 on a Sunday.
    let had = [(19_358, 3), (19_722, 5), (19_723, 7), (20_088, 9), (TODAY, 1)];
    let all = shown(&had, None, TODAY);
    assert_eq!((all.year, &all.years[..]), (None, &[2026, 2024, 2023][..]));
    for (asked, squares, days) in [(2023, 371, 365), (2024, 371, 366), (2026, 371, 365)] {
        let page = drawn(&had, Some(asked));
        let year = cells(&page);
        assert_eq!((year.len(), year.iter().filter(|cell| **cell != "out").count()), (squares, days), "{asked}");
        assert!(page.contains(">Jan<") && page.contains(">Dec<"), "{asked}: {page}");
    }
    let page = drawn(&had, Some(2023));
    assert_eq!(cells(&page).iter().filter(|cell| ["some", "best"].contains(cell)).count(), 2, "{page}");
    for nothing in [2025, 2027, 0, i64::MIN, i64::MAX] {
        assert_eq!(shown(&had, Some(nothing), TODAY).days, all.days, "{nothing}");
    }
}

#[test]
fn more_is_larger_and_one_wild_day_makes_nothing_small() {
    let days: Vec<(i64, i64)> = (0..100).rev().map(|n| (TODAY - n, if n == 50 { 100_000 } else { 1 + n % 10 })).collect();
    let page = drawn(&days, None);
    for size in ["--s:92", "--s:52", "--s:100"] {
        assert!(page.contains(size), "{size}");
    }
    assert_eq!(cells(&row(&[(TODAY - 29, 1), (TODAY - 30, 5)], TODAY).into_string())[..2], ["best", "none"]);
}
