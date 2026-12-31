//! Stairs to a wish. This writes the steps as a list, goals.js draws them as one shape.

use crate::marks::mark;
use knujia_hub::view::{Face, Goal, Step, StepState, short};
use maud::{Html, html};

/// Where a finished step leads: from a project's name and what was made.
type Way<'a> = &'a dyn Fn(&Step) -> Option<String>;

pub fn flag() -> Html {
    html! {
        svg class="flag" viewBox="0 0 48 72" aria-hidden="true" {
            path class="pole" d="M4.75 72V5.5a2.25 2.25 0 0 1 4.5 0V72Z" {}
            path class="cloth" d="M9 8C20 4 28 12 40 8V32C28 36 20 28 9 32Z" {}
        }
    }
}

/// The step they stand on: the one that is being made, or else the last one that works.
fn here(goal: &Goal) -> Option<usize> {
    goal.steps.iter().rposition(|s| matches!(s.state, StepState::Done | StepState::Now))
}

/// Who stands there: whoever is on it, and when the wish came true whoever made the last step.
fn hero(goal: &Goal) -> Option<&Face> {
    if goal.reached { goal.steps.last().and_then(|s| s.who.as_ref()) } else { goal.who.as_ref() }
}

/// How high each step is, in percent. Words climb evenly, and a single step is a low one. Numbers fill the way between the lowest
/// and the highest, by their square root, so the last small ones are still steps. What failed is as
/// high as the step before it: nothing changed.
fn heights(goal: &Goal) -> Vec<f64> {
    let real = || goal.steps.iter().filter(|s| s.state != StepState::Failed);
    let size = |s: &Step| s.value.map_or(0.0, |v| v.max(0.0).sqrt());
    let (low, high) = real().map(size).fold((f64::MAX, f64::MIN), |(low, high), v| (low.min(v), high.max(v)));
    let way = if high > low { high - low } else { 1.0 };
    let (all, mut n, mut share) = (real().count().max(3) as f64, 0.0, 0.0);
    let share_of = |s: &Step| {
        if s.state != StepState::Failed {
            n += 1.0;
            share = if goal.unit.is_some() { (size(s) - low) / way } else { n / all };
        }
        17.0 + 67.0 * share
    };
    goal.steps.iter().map(share_of).collect()
}

/// `way`: each step can be turned to, and one that is done leads somewhere. Without it the stairs
/// are a small picture with only who is on it now.
pub fn stairs(goal: &Goal, way: Option<Way>) -> Html {
    let (high, at, hero, last) = (heights(goal), here(goal), hero(goal), goal.steps.len().saturating_sub(1));
    let kind = if goal.unit.is_some() { "numbers" } else { "words" };
    let slope = if high.first() > high.last() { "down" } else { "up" };
    let step = |i: usize, s: &Step| {
        let is_here = at == Some(i);
        let text = s.value.map_or_else(|| s.text.clone(), number);
        let all = goal.unit.as_ref().map_or_else(|| text.clone(), |unit| format!("{text} {unit}"));
        let shown = if is_here { &all } else { &text };
        // Between the first, the last and the one they are on, numbers are only in the way.
        let label = !shown.is_empty() && (goal.unit.is_none() || i == 0 || is_here || i == last);
        let room = if label && goal.unit.is_some() { shown.chars().count() } else { 0 };
        // Everybody who made something stands there once, on the last of it.
        let made = s.who.as_ref().filter(|who| {
            way.is_some() && hero.is_none_or(|h| h.name != who.name) && goal.steps.iter().rposition(|t| t.who.as_ref().is_some_and(|w| w.name == who.name)) == Some(i)
        });
        let hole = (s.state == StepState::Failed).then(|| high[i].min(*high.get(i + 1).unwrap_or(&high[i])) / 2.0 / high[i]);
        let inside = html! { @if label { b { (shown) } } };
        // One sees how far a step is. Whoever doesn't hears it.
        let how = if !s.say.is_empty() { &s.say } else if s.state == StepState::Done { "It works." } else { "Not yet." };
        let name = if all.is_empty() { how.to_string() } else { format!("{all}. {how}") };
        html! {
            li class={ (state(s.state)) @if is_here { " here" } } style={ "--h:" (format!("{:.1}", high[i])) "%;--n:" (room) @if let Some(hole) = hole { ";--in:" (format!("{hole:.3}")) } }
                data-in=[hole.map(|hole| format!("{hole:.3}"))] {
                @match way {
                    None => (inside),
                    Some(way) => @match way(s) {
                        Some(to) => a href=(to) data-text=(all) data-say=(s.say) aria-label=(name) { (inside) },
                        None => button type="button" data-text=(all) data-say=(s.say) aria-label=(name) { (inside) },
                    },
                }
                @if made.is_some() || is_here && hero.is_some() || i == last {
                    span class="on" {
                        @if let Some(who) = made { (mark(who.n, if s.state == StepState::Failed { "stuck" } else { "landed" }, "stands", None)) }
                        @if let Some(who) = hero.filter(|_| is_here) { (mark(who.n, if goal.reached { "landed" } else { "writing" }, "stands main", None)) }
                        @if i == last { (flag()) }
                    }
                }
            }
        }
    };
    html! {
        div class={ "stairs " (slope) " " (kind) @if hero.is_none() { " rests" } } {
            svg class="shape" aria-hidden="true" { path class="pale" {} path class="solid" {} path class="his" {} }
            ol { @for (i, s) in goal.steps.iter().enumerate() { (step(i, s)) } }
        }
    }
}

fn state(state: StepState) -> &'static str {
    match state {
        StepState::Done => "done",
        StepState::Failed => "failed",
        StepState::Now => "now",
        StepState::Open => "open",
    }
}

/// The one sentence below the stairs. `rest` is what to say while nobody is on it.
pub fn told<'a>(goal: &'a Goal, rest: &'a str) -> &'a str {
    match here(goal) {
        Some(at) if goal.reached || hero(goal).is_some() => &goal.steps[at].say,
        _ => rest,
    }
}

/// A wish in a list.
pub fn title(wish: &str) -> String {
    short(wish.lines().next().unwrap_or_default().trim(), 80)
}

/// "1,234" or "2.5": as few digits as say enough.
pub fn number(value: f64) -> String {
    let digits = if value.abs() >= 100.0 { 0 } else if value.abs() >= 10.0 { 1 } else { 2 };
    let text = format!("{value:.digits$}");
    let text = if digits > 0 { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    let (whole, rest) = text.split_at(text.find('.').unwrap_or(text.len()));
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) && !out.ends_with('-') {
            out.push(',');
        }
        out.push(c);
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_as_few_digits_as_say_enough() {
        for (value, text) in [(0.0, "0"), (5.0, "5"), (2.345, "2.35"), (41.27, "41.3"), (1234.5, "1,234"), (1_234_567.0, "1,234,567"), (-1234.0, "-1,234"), (100.0, "100"), (-100.0, "-100")] {
            assert_eq!(number(value), text);
        }
    }
}
