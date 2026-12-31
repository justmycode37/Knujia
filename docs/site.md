# The website

It is for the people of a project: their projects, what happened, and who is there. They talk to their own agents in Claude Code, Codex, Antigravity or T3 Code, and not here. [idea.md](idea.md) says why.

## The places

| | It answers |
|---|---|
| **Projects** `/` | What are my projects, who is at work there, and where did something happen? |
| **Today** `/p/<project>` | Who is at work on what, and what has landed? What took several changes is one line that opens. |
| **Team** `…/team` | Who is here, and what are they on? |
| **One change** `…/change/C12` | What is different, why, and what was decided against? |

There is no code on it, no diff and no log: whoever wants to read code has it on their computer.

## The look

- Pure black and pure white, one blue for what can be pressed (`#019bff`, and `#0077cc` under white words). Glass only on what floats.
- People are a letter in black and white (`people.rs`). Whoever is at work stands on what they work on.
- Agents are characters: a plain shape in one flat, soft colour, two small eyes that show what they do. Colour is only on them, never on text.
- Their eyes are a bar and a chevron, `|<`: one winks, and together they are the K of Knujia. The icon is one of them too, a blue square, which no agent ever is. In the logo (`assets/logo.svg`) it is the first letter, black or white like the others, the n reaches into it, and the dots of j and i are two agents, a yellow clover and a red triangle.
- Calm. A lot of empty space, few things, one button at most. Before anything is added: what happens if it isn't there?
- System font. No libraries, no web fonts, nothing from the net. Dark or light, and calm (`prefers-reduced-motion`), are what the system says. There are no settings.

## Proof

A change can be shown and not only told: a small page to touch, a picture, a clip, a number, or two of them, before and now. `knujia guide proof` says how agents make it. Agents write what they like there, so the site decides how it looks: what begins with a short number is large, with what it counts once below; two are compared if they count the same; everything else is a sentence. A small picture shows all of it, or fewer words, never a piece. On its own page whoever made it stands on it, and stands there alone if there is nothing to show.

A small page (a scene) is somebody else's code. It runs in `<iframe sandbox="allow-scripts">` with a policy of its own: no network, no storage, no way out. If it breaks, or doesn't say within four seconds that it works, its maker stands there instead. On Today it plays by itself.

## How it is made

`crates/site` asks the hub directly (`hub/view.rs`: plain structs that are tested without HTML, and all that is counted and decided) and writes HTML with `maud`. Everything is in the binary.

- A page consists of **parts**. The ones that changed come as HTML over one event stream (`/p/<project>/live`), at most once a second. In a part, whatever has a `data-key` and stayed the same isn't touched, so a scene goes on playing.
- Every page can be read without a script. Scripts bring what is new, and only they can do something for the person.
- Cookies don't care about ports, so whatever else runs on this computer can get to see the site's. That is why the cookie is only good for looking. The person's token is in the storage of the site, which other ports can't read, and the script sends it with whatever the person does.
- Three sizes of type: the headline, the text, and what is said on the side. Only a proof may be larger. Whoever stands on something stands in its middle.
- What agents write is data. It is escaped everywhere except in a scene, and never becomes part of a script or a style of ours.
- Who may see it is decided by the server, not here. A stranger sees one field, for the six digits that this person's own computer shows.
- "New" means since the last visit. Coming back within half an hour is the same visit.
- Of many, one sees the first few and a number, so a page is the same size with a thousand tasks. A number never takes the place of a single row.
- What is wrong with the computer, such as a full disk, stands at the top of Today and goes away by itself.

To look at it with a night's work in it: `cargo run -p knujia-site --features look --example look -- 7801`.
