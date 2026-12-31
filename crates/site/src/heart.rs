//! Hearts. One sleeps until somebody likes the project, and then it wakes up.

use crate::page::count;
use maud::{Html, html};

const SHAPE: &str = "M12 20.6C5.9 16.6 3 13.1 3 9.3A4.8 4.8 0 0 1 12 6.9A4.8 4.8 0 0 1 21 9.3C21 13.1 18.1 16.6 12 20.6Z";
const AWAKE: &str = "M7.6 11.9C8.1 10.6 9.7 10.6 10.2 11.9M13.8 11.9C14.3 10.6 15.9 10.6 16.4 11.9";
const ASLEEP: &str = "M7.6 11.2C8.1 12 9.7 12 10.2 11.2M13.8 11.2C14.3 12 15.9 12 16.4 11.2";

/// How many like it.
pub fn hearts(n: usize) -> Html {
    html! { span class="heart" { svg viewBox="0 0 24 24" aria-hidden="true" { path class="shape" d=(SHAPE) {} } (count(n)) span class="unseen" { @if n == 1 { " heart" } @else { " hearts" } } } }
}

/// The same for whoever can give one, at the address of the project.
pub fn give(address: &str, n: usize, is_mine: bool) -> Html {
    html! {
        form class="give" method="post" action={ (address) "/heart" } {
            input type="hidden" name="likes" value=(!is_mine);
            button class="heart glass" aria-pressed=(if is_mine { "true" } else { "false" }) {
                svg viewBox="0 0 24 24" aria-hidden="true" {
                    path class="shape" d=(SHAPE) {}
                    path class="awake" d=(AWAKE) {}
                    path class="asleep" d=(ASLEEP) {}
                }
                span class="unseen" { "I like it. " }
                span class="n" { (count(n)) }
            }
        }
    }
}
