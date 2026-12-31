# The website

It is for the person who wants the thing, not for someone who reads its code. [idea.md](idea.md) says why.

## The one rule

**A person never sees code, a diff, a file or function name, a line count, an id, a log, a test name, or a word that only programmers know** (merge, trunk, commit, branch, review, landing, check, deploy, repository). Not small, not grey, not in a tooltip. If one of these is needed to explain something, the explanation isn't good enough yet.

The texts come from agents (`people` in `land`, questions, goals), so the hub refuses what breaks the rule where they are written, and says so.

## The places

| | It answers |
|---|---|
| **Today** `/p/<project>` | What is better since I was last here? What needs me? What is happening right now? What do I want next? |
| **Goals** `…/goals` | What did I ask for, in my words? What works already, what is being made? A number that has to be reached, and how it moves |
| **Team** `…/team` | Who is here, what are they at, who works with whom? |

From there: **one outcome** (what is different, shown), **one goal** (its story) and **the thing itself** (Try it). A project without anything in it is one field: "What do you want to have?" The sentence is a goal at once.

What a person can do: say what they want, answer a question, bring somebody in or send them home, and that's it. "Not like this", "take it back", "do that first" and "stop" are sentences, and somebody acts on them. So each page has one place to write, which already knows what it is about. Nothing is assigned, merged, approved, labelled or configured.

## The look

- Pure black and pure white, one blue (`#019bff`) for the person and for what can be pressed. Glass only on what floats. The colours, the glass and the blue are those of the person's T3 Code theme "Liquid Glass".
- Agents are characters: a plain shape in one flat, soft colour, two small eyes that show what they do. Colour is only on them and on what flows from them. Never on text.
- Calm. A lot of empty space, few things, one button at most. Before anything is added: what happens if it isn't there?
- System font. No libraries, no web fonts, nothing from the net.

## Proof

Every outcome is shown and not told. `knujia guide proof` says how agents make it: a small page to touch, a picture, two pictures (before and now), a clip, a number, two numbers. Whoever made it stands on it. If there is nothing to show, they stand there alone.

A small page (a scene) is somebody else's code. It runs in `<iframe sandbox="allow-scripts">` with a policy of its own: no network, no storage, no way out. If it breaks, or doesn't say within four seconds that it works, its maker stands there instead. On Today it is the same page, smaller, and the site presses its button.

## The thing itself

Try it runs the product: as it is now, as it was after each of the last few outcomes, and as somebody is making it. Pulling the hand goes through time. Before anything is finished there is only what somebody is making, so the first minutes have something to look at too. Pointing at a spot and saying a sentence sends it to whoever made that; they get the spot too, the person sees only their own words.

`Project::preview` starts it, under an address of its own (`http://now.localhost:<port>/`). So it is another website to the browser, and may do what it likes there except lead this one away. Only the moment one stops at is started, and no more than three run at once. A product that can't be started has no Try it.

## The words

- `people` in `land` and `task`: the first line is the title, the next ones are a sentence or two. A line that begins with `Not:` is another way that would have been possible, and why it wasn't taken. A person who would rather have it only has to press on it.
- What the site says itself is in `crates/site`, what it counts and decides is in `view.rs`. Both are in English. The words of agents are in whatever language the project speaks, and a second language for the little that the site says would put a table between every sentence and its place.

## How it is made

`crates/site` asks the hub directly (`Project::{today, goals, goal, outcome, moments, team, newcomers, glance, said}` in `view.rs`, plain structs that are tested without HTML) and writes HTML with `maud`. Everything is in the binary.

- A page consists of **parts**, each with a version. What is live comes as HTML over one event stream (`/p/<project>/live`), at most once a second, and replaces the parts that changed. In a part, whatever has a `data-key` and stayed the same isn't touched, so a scene goes on playing. A part in which somebody is writing waits.
- If nobody can work, because an account is used up or nobody is signed in, every page says so where it would say who is at it. Who is at it is always the same sentence.
- A question comes before the news. Its answers stay with the chosen one marked, and pressing another one changes it.
- Whoever could come stands pale at the end of the team. Pressing them brings them in, or says why they can't come.
- What is wrong with the person's computer, such as a full disk, stands at the top of Today in one sentence, and goes away by itself.
- Every page can be read without a script. Scripts draw the threads of the team and bring what is new, and only they can do something for the person.
- Cookies don't care about ports, so every product that agents build can get to see the site's. That is why the cookie is only good for looking. The person's token is in the storage of the site, which other ports can't read, and the script sends it with whatever the person does. No page has it in it, except the one that a link opens once.
- Dark or light, and calm (`prefers-reduced-motion`), are what the system says. There are no settings.
- "New" means since the last visit. Coming back within half an hour is the same visit.
- Of many, one sees the first few and a number. A page is the same size with a thousand tasks. Today shows six things: what can be seen is a picture, whatever has nothing to show is a line, and the rest is on the stairs.
- Nothing is an empty box. A wish that came true in a step or two is what came of it, and an answer says what it answers. What several wishes led to is shown once, and the others are lines.
- Who may see it is decided by the server, not here. A stranger sees one field, for the six digits that this person's own computer shows.
- What agents write is data. It is escaped everywhere, and never becomes part of a script or a style.

To look at it with a night's work in it: `cargo run -p knujia-site --example look -- 7801`.
