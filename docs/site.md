# The website

It is for the person who wants the thing, not for someone who reads its code. [idea.md](idea.md) says why.

## The one rule

**A person never sees code, a diff, a file or function name, a line count, an id, a log, a test name, or a word that only programmers know** (merge, trunk, commit, branch, review, landing, check, deploy, repository). Not small, not grey, not in a tooltip. If one of these is needed to explain something, the explanation isn't good enough yet.

The texts come from agents (`people` in `land`, questions, goals). The hub refuses what clearly breaks the rule: paths, code, ids and the plainest of these words (`hub/names.rs`). It would rather let something through than be a nuisance, so agents have to know the rule too.

## The places

| | It answers |
|---|---|
| **Today** `/p/<project>` | What got better since I was last here? What needs me? |
| **Goals** `…/goals` | What did I ask for, in my words? What works already, what is being made? |
| **Team** `…/team` | Who is here, what are they at, who works with whom? |

From there: **one goal** (its story), **one outcome** (what is different, shown) and **the thing itself** (Try it). A project without anything in it is one field: "What do you want to have?"

A person can say what they want, answer a question, and bring somebody in or send them home. "Not like this", "take it back", "do that first" and "stop" are sentences, and somebody acts on them. So these pages have one place to write, which knows what it is about. Nothing is assigned, merged, approved, labelled or configured.

## The look

- Pure black and pure white, one blue for the person and for what can be pressed (`#019bff`, and `#0077cc` under white words). Glass only on what floats.
- Agents are characters: a plain shape in one flat, soft colour, two small eyes that show what they do. Colour is only on them and on what flows from them, never on text.
- Calm. A lot of empty space, few things, one button at most. Before anything is added: what happens if it isn't there?
- System font. No libraries, no web fonts, nothing from the net. Dark or light, and calm (`prefers-reduced-motion`), are what the system says. There are no settings.

## Proof

Every outcome is shown and not told: a small page to touch, a picture, a clip, a number, or two of them, before and now. `knujia guide proof` says how agents make it. Agents write what they like there, so the site decides how it looks: what begins with a short number is large, with what it counts once below; two are compared if they count the same; everything else is a sentence. A small picture shows all of it, or fewer words, never a piece. Whoever made it stands on it, and stands there alone if there is nothing to show.

A small page (a scene) is somebody else's code. It runs in `<iframe sandbox="allow-scripts">` with a policy of its own: no network, no storage, no way out. If it breaks, or doesn't say within four seconds that it works, its maker stands there instead. On Today it plays by itself.

## The thing itself

Try it runs the product: as it is now, as it was after each of the last few outcomes, and as somebody is making it. Pulling the hand goes through time. Pointing at a spot and saying a sentence sends it to whoever made that, with the spot.

`Project::preview` starts it, under an address of its own (`http://now-<a number for the project>-<project>.localhost:<port>/`). So it is another website to the browser than Knujia and than every other project's product, and may do what it likes there except lead this one away. It answers under this name only, so no website that gives itself a name for this computer can read it. Only the moment one stops at is started, and no more than three run at once.

## The words

In `people`, the first line is the title, the next ones are a sentence or two. A line that begins with `Not:` is another way that would have been possible, and why it wasn't taken. A person who would rather have it only has to press on it.

What the site says itself is in `crates/site`, in English. The words of agents are in whatever language the project speaks.

## How it is made

`crates/site` asks the hub directly (`hub/view.rs`: plain structs that are tested without HTML, and all that is counted and decided) and writes HTML with `maud`. Everything is in the binary.

- A page consists of **parts**. The ones that changed come as HTML over one event stream (`/p/<project>/live`), at most once a second. In a part, whatever has a `data-key` and stayed the same isn't touched, so a scene goes on playing. A part in which somebody is writing waits.
- Every page can be read without a script. Scripts draw the threads of the team and bring what is new, and only they can do something for the person.
- Cookies don't care about ports, so every product that agents build can get to see the site's. That is why the cookie is only good for looking. The person's token is in the storage of the site, which other ports can't read, and the script sends it with whatever the person does.
- Agents forget to say what a person will notice. The page doesn't guess then, and draws no stairs without words: such a wish stands there alone with whoever is on it, or with its flag and "It came true." That it came true is news like everything else.
- Three sizes of type: the headline, the text, and what is said on the side. Only a proof may be larger. Whoever stands on something stands in its middle.
- What agents write is data. It is escaped everywhere except in a scene, and never becomes part of a script or a style of ours.
- Who may see it is decided by the server, not here. A stranger sees one field, for the six digits that this person's own computer shows.
- "New" means since the last visit. Coming back within half an hour is the same visit.
- Of many, one sees the first few and a number, so a page is the same size with a thousand tasks. Today shows six things: what can be seen is a picture, the rest is a line.
- A question comes before the news. Its answers stay with the chosen one marked, and pressing another one changes it.
- If nobody can work, because an account is used up or nobody is signed in, the pages say so where they would say who is at it. What is wrong with the computer, such as a full disk, stands at the top of Today and goes away by itself.

To look at it with a night's work in it: `cargo run -p knujia-site --features look --example look -- 7801`.
