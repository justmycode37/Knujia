//! A project that its owner takes off the hub, and that can come back for a week.

use crate::coming::page;
use crate::days::{inside, said};
use crate::marks::mark;
use crate::page::{Page, home, many};
use knujia_core::time::{Millis, day, now, zone};
use knujia_hub::gone::WEEK;
use knujia_hub::people::Place;
use maud::html;

/// What the owner reads before. `changes` is how many there are.
pub fn ask(place: &Place, changes: usize) -> Page {
    page(&format!("Take {} off the hub?", place.name), &mark(0, "waiting", "huge", None), &html! {
        h1 { "Take " (place.name) " off the hub?" }
        p class="lead" { "Its chat, its tasks and the past of its " (many(changes, "change")) " go for everybody, and for seven days you can bring them back. The files stay in everybody’s folders." }
        form method="post" action={ (home(place)) "/off" } data-touch { button class="primary" { "Take it off" } }
    })
}

/// What only the owner finds at its address from then on.
pub fn gone(place: &Place, since: Millis) -> Page {
    let (now, zone) = (now(), zone(now()));
    let on = |at| day(at, zone);
    page(&format!("{} is off the hub", place.name), &mark(0, "stuck", "huge", None), &html! {
        h1 { (place.name) " is off the hub." }
        p class="lead" { "You took it off " (inside(on(since), on(now))) ". Until " (said(on(since + WEEK), on(now))) " you can bring it back as it was, and then it is deleted." }
        form method="post" action={ (home(place)) "/on" } { button class="primary" { "Bring it back" } }
        form method="post" action={ (home(place)) "/delete" } data-touch { button class="quiet-link" { "Delete it now" } }
    })
}
