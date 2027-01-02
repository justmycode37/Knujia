//! What somebody can set, wherever their hub is. What opens an account on the internet stands above it, see `coming.rs`.

use knujia_hub::Hub;
use maud::{Html, html};

pub fn settings(hub: &Hub, who: &str) -> Html {
    html! {
        h2 { "Light or dark" }
        // mode.js does it, and marks the one that counts.
        div class="many" role="group" aria-label="Light or dark" { @for (to, word) in [("", "Like this computer"), ("light", "Light"), ("dark", "Dark")] { button type="button" data-to=(to) { (word) } } }
        @if hub.kiwi.can_answer() {
            h2 { "Kiwi" }
            @if hub.kiwi.has_key(who) {
                p class="lead" { "Kiwi answers with your key from Google." }
                details {
                    summary { "Take my key away" }
                    form method="post" action="/kiwi/key" { input type="hidden" name="key" value=""; p { "Kiwi then says nothing until you paste another one." } button class="primary" { "Take it away" } }
                }
            } @else { p class="lead" { "Kiwi needs a free key from Google to answer. " a href="/" { "Paste one on Home" } "." } }
        }
    }
}
