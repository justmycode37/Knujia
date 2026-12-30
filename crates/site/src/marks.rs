//! The agents' characters: a plain shape in one flat colour, and two small eyes that show what it is doing.
//!
//! Drawn complete, so a page without scripts is already right. `marks.js` brings them to life, `marks.css` colours them.
//! The data below comes from `design/characters/build.mjs`; shapes, colours and faces are changed there.

use maud::{Html, html};

/// An outline on 24 by 24, the middle of its eyes, half the distance between them, and how far its lowest point is above the edge.
struct Shape { x: f64, y: f64, gap: f64, sink: &'static str, body: &'static str }

/// Where it looks, from -1 to 1, and one of its eyes.
struct Face { state: &'static str, x: f64, y: f64, width: &'static str, eye: &'static str }

/// The character of the agent that joined after `n` others. Shapes and colours go round, so the first 126 all differ.
///
/// `state` is `writing`, `reading`, `waiting`, `landed`, `stuck`, `asleep`, `gone` or nothing.
/// `class` can be a size and `stands`, for whoever stands on something. Without a `label` screen readers skip it.
pub fn mark(n: u32, state: &str, class: &str, label: Option<&str>) -> Html {
    let shape = &SHAPES[n as usize % SHAPES.len()];
    let (body, eye) = COLOURS[n as usize % COLOURS.len()];
    let face = FACES.iter().find(|f| f.state == state).unwrap_or(&FACES[0]);
    html! {
        i class={ "mark" @if !class.is_empty() { " " (class) } } data-n=(n) data-state=[(!state.is_empty()).then_some(state)]
            style={ "--agent:" (body) ";--agent-eye:" (eye) ";--sink:" (shape.sink) "em" }
            role=[label.map(|_| "img")] aria-label=[label] aria-hidden=[label.is_none().then_some("true")] {
            svg viewBox="0 0 24 24" data-face={ (shape.x) " " (shape.y) " " (shape.gap) } {
                path class="body" d=(shape.body) {}
                @for side in [-1.0, 1.0] { path class="eye" d=(face.eye) stroke-width=(face.width) transform=(place(shape, face, side)) {} }
            }
        }
    }
}

/// Where the left (-1) or right (1) eye is. The one nearer to what they look at is larger.
fn place(shape: &Shape, face: &Face, side: f64) -> String {
    let size = 1.0 + side * face.x * 0.12;
    let (x, y) = (shape.x + (face.x * 0.7 + side) * shape.gap, shape.y + face.y * 1.9);
    format!("translate({x:.2} {y:.2})scale({:.2} {size:.2})", side * size)
}

/// The colour of its body, for what flows from it.
pub fn colour(n: u32) -> &'static str {
    COLOURS[n as usize % COLOURS.len()].0
}

/// Knujia itself: two of them who look at each other, and together they are a K.
pub fn favicon() -> &'static str { FAVICON }

// --- Written by build.mjs ---
const SHAPES: [Shape; 18] = [
    Shape { x: 12.4, y: 11.2, gap: 2.9, sink: "0.092", body: "M8.59 2.23a59 59 0 0110.23 1.99a4.1 4.1 0 012.95 4.37a59 59 0 01-1.99 10.23a4.1 4.1 0 01-4.37 2.95a59 59 0 01-10.23-1.99a4.1 4.1 0 01-2.95-4.37a59 59 0 011.99-10.23a4.1 4.1 0 014.37-2.95Z" },
    Shape { x: 11.6, y: 13.8, gap: 2.9, sink: "0.026", body: "M6.73 6.39a98 98 0 019.07-5.49a2.4 2.4 0 013.44 1.53a98 98 0 011.98 10.41a9.3 9.3 0 11-14.49-6.45Z" },
    Shape { x: 12.4, y: 13.8, gap: 2.9, sink: "0.088", body: "M13.71 3.35a43 43 0 017.96 10.18a4.5 4.5 0 01-2.65 6.56a43 43 0 01-12.8 1.8a4.5 4.5 0 01-4.35-5.57a43 43 0 014.84-11.99a4.5 4.5 0 017-.98Z" },
    Shape { x: 12.2, y: 11.4, gap: 2.9, sink: "0.082", body: "M20.35 12.31a1.6 1.6 0 00-.31 1.97a5.2 5.2 0 01-8.35 6.07a1.6 1.6 0 00-1.97-.31a5.2 5.2 0 01-6.07-8.35a1.6 1.6 0 00.31-1.97a5.2 5.2 0 018.35-6.07a1.6 1.6 0 001.97 .31a5.2 5.2 0 016.07 8.35Z" },
    Shape { x: 13.4, y: 11.4, gap: 2.9, sink: "0.171", body: "M5.46 6.7a135 135 0 019.82-2.45a6.7 6.7 0 013.26 13.05a135 135 0 01-9.82 2.45a6.7 6.7 0 01-3.26-13.05Z" },
    Shape { x: 12.4, y: 10.6, gap: 2.9, sink: "0.085", body: "M21.39 10.55a61 61 0 01-.35 8.8a2.9 2.9 0 01-3.02 2.6a98 98 0 01-13.02-1.37a2.9 2.9 0 01-2.41-3.17a61 61 0 011.49-8.68a8.8 8.8 0 0117.31 1.82Z" },
    Shape { x: 12.4, y: 11.4, gap: 2.9, sink: "0.095", body: "M12.02 2.28a109 109 0 017.19 .25a2.4 2.4 0 012.26 2.26a109 109 0 01.25 7.19a9.7 9.7 0 11-9.7-9.7Z" },
    Shape { x: 12.0, y: 12.2, gap: 2.8, sink: "0.069", body: "M16.03 4.33a4.5 4.5 0 003.56 3.44a3.4 3.4 0 011.11 6.27a4.5 4.5 0 00-2.17 4.45a3.4 3.4 0 01-5.63 2.99a4.5 4.5 0 00-4.9-.68a3.4 3.4 0 01-4.58-4.43a4.5 4.5 0 00-.86-4.88a3.4 3.4 0 012.79-5.72a4.5 4.5 0 004.37-2.33a3.4 3.4 0 016.31 .89Z" },
    Shape { x: 12.8, y: 11.4, gap: 2.9, sink: "0.160", body: "M.79 17.5a11.5 11.5 0 0122.55-4.38a3.3 3.3 0 01-2.34 3.78a105 105 0 01-16.62 3.24a3.3 3.3 0 01-3.59-2.64Z" },
    Shape { x: 13.5, y: 7.8, gap: 2.5, sink: "0.025", body: "M19.27 9.79a7.4 7.4 0 00-.68 4.83a7.4 7.4 0 11-12.89-3.22a7.4 7.4 0 001.67-4.58a6.3 6.3 0 1111.9 2.97Z" },
    Shape { x: 12.2, y: 11.6, gap: 2.9, sink: "0.112", body: "M4.92 2.78a90 90 0 018.6 .01a8.1 8.1 0 017.69 7.69a90 90 0 01.01 8.6a2.2 2.2 0 01-2.14 2.14a90 90 0 01-8.6-.01a8.1 8.1 0 01-7.69-7.69a90 90 0 01-.01-8.6a2.2 2.2 0 012.14-2.14Z" },
    Shape { x: 12.2, y: 11.8, gap: 2.9, sink: "0.160", body: "M3.58 10.8a1.5 1.5 0 00.88-1.09a7.2 7.2 0 0113.72-1.41a1.5 1.5 0 001.09 .89a5.1 5.1 0 01-.36 10.03a148 148 0 01-13.32 .93a4.9 4.9 0 01-2.01-9.35Z" },
    Shape { x: 12.0, y: 12.6, gap: 2.9, sink: "0.074", body: "M18.74 8.88a2.1 2.1 0 00.99 2.23a6 6 0 11-7.03 9.67a2.1 2.1 0 00-2.42-.25a6 6 0 11-4.87-10.93a2.1 2.1 0 001.44-1.97a6 6 0 1111.89 1.25Z" },
    Shape { x: 12.2, y: 11.4, gap: 2.8, sink: "0.025", body: "M16.18 2.05a52 52 0 015.32 9.8a3.4 3.4 0 01-.63 3.54a52 52 0 01-8.35 7.39a3.4 3.4 0 01-4.7-.83a52 52 0 01-5.32-9.8a3.4 3.4 0 01.63-3.54a52 52 0 018.35-7.39a3.4 3.4 0 014.7 .83Z" },
    Shape { x: 12.4, y: 10.4, gap: 2.9, sink: "0.178", body: "M1.1 11.65a12.5 12.5 0 0120.95-2.94a5.7 5.7 0 01-6.15 9.14a7.3 7.3 0 00-6.36 .89a5.7 5.7 0 01-8.44-7.09Z" },
    Shape { x: 12.4, y: 9.4, gap: 2.9, sink: "0.083", body: "M7.81 1.98a65 65 0 019.81 .86a4.6 4.6 0 013.83 4.66a65 65 0 01-1.52 12.12a3.1 3.1 0 01-5.98-.09a2.8 2.8 0 00-5.43-.48a3.1 3.1 0 01-5.91-.94a65 65 0 01.61-12.2a4.6 4.6 0 014.59-3.93Z" },
    Shape { x: 12.2, y: 9.8, gap: 2.9, sink: "0.093", body: "M4.6 4.18a65 65 0 0113.9-1.95a3 3 0 013.11 2.88a65 65 0 01-.7 12.9a3 3 0 01-2.36 2.49a65 65 0 01-8.96 1.26a3 3 0 01-2.96-1.74a65 65 0 01-4.23-12.21a3 3 0 012.2-3.63Z" },
    Shape { x: 10.6, y: 13.4, gap: 2.9, sink: "0.093", body: "M6.85 2.24a15.7 15.7 0 0114.5 17.05a2.7 2.7 0 01-2.77 2.48a84 84 0 01-13.77-1.45a2.7 2.7 0 01-2.21-2.74a84 84 0 011.37-13.12a2.7 2.7 0 012.88-2.22Z" },
];
const COLOURS: [(&str, &str); 14] = [
    ("#f96360", "#fff"),
    ("#ac82f4", "#fff"),
    ("#fbc635", "#17171a"),
    ("#38c17a", "#fff"),
    ("#f881b5", "#fff"),
    ("#fc8a30", "#fff"),
    ("#1ebac5", "#fff"),
    ("#5f71ed", "#fff"),
    ("#d374d6", "#fff"),
    ("#93ebc7", "#17171a"),
    ("#feb38f", "#17171a"),
    ("#d0b6f5", "#17171a"),
    ("#b9da69", "#17171a"),
    ("#dd496c", "#fff"),
];
const FACES: [Face; 8] = [
    Face { state: "", x: 0.0, y: 0.0, width: "2.10", eye: "M0.00 -0.60C0.00 -0.36 0.00 0.36 0.00 0.60" },
    Face { state: "writing", x: 0.8, y: 0.6, width: "2.10", eye: "M0.00 -0.45C0.00 -0.27 0.00 0.27 0.00 0.45" },
    Face { state: "reading", x: -0.8, y: 0.1, width: "2.10", eye: "M0.00 -0.30C0.00 -0.18 0.00 0.18 0.00 0.30" },
    Face { state: "waiting", x: 0.0, y: 0.0, width: "2.50", eye: "M0.00 -0.70C0.00 -0.42 0.00 0.42 0.00 0.70" },
    Face { state: "landed", x: 0.0, y: -0.1, width: "1.40", eye: "M-1.35 0.00C-0.81 -1.30 0.81 -1.30 1.35 0.00" },
    Face { state: "stuck", x: -0.6, y: 1.0, width: "1.80", eye: "M-0.70 -0.40C-0.42 -0.24 0.42 0.24 0.70 0.40" },
    Face { state: "asleep", x: 0.0, y: 0.7, width: "1.30", eye: "M-1.25 0.00C-0.75 0.75 0.75 0.75 1.25 0.00" },
    Face { state: "gone", x: 0.0, y: 0.7, width: "1.30", eye: "M-1.25 0.00C-0.75 0.75 0.75 0.75 1.25 0.00" },
];
const FAVICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="14 10 80 80">
<rect x="18" y="13" width="26" height="74" rx="13" fill="#f96360"/>
<path d="M51.77 43.45L65.77 19.45A13 13 0 0 1 88.23 32.55L79.22 47.98A4 4 0 0 0 79.22 52.02L88.23 67.45A13 13 0 0 1 65.77 80.55L51.77 56.55A13 13 0 0 1 51.77 43.45Z" fill="#ac82f4"/>
<path d="M28.2 32.16v3.68" stroke="#fff" stroke-width="4.6000000000000005" stroke-linecap="round"/><path d="M37.8 31.84v4.32" stroke="#fff" stroke-width="5.4" stroke-linecap="round"/><path d="M58 47.84v4.32" stroke="#fff" stroke-width="5.4" stroke-linecap="round"/><path d="M67.6 48.16v3.68" stroke="#fff" stroke-width="4.6000000000000005" stroke-linecap="round"/>
</svg>"##;
