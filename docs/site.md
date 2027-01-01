# The website

It is for the people of a project: their projects, what happened, and who is there. They talk to their own agents in Claude Code, Codex, Antigravity or T3 Code, and not here. [idea.md](idea.md) says why.

## The places

| | It answers |
|---|---|
| **The first page** `/` | What is this? For whoever isn't signed in to a hub on the internet: agents and people in a row whose eyes follow the pointer, one sentence, one button, and below it what is public and liked. |
| **Home** `/` | What needs me in any project, and what has happened? Kiwi, who is the character of the logo, says hello by the clock of whoever looks, and answers what they ask, with a model of Google's and a key of theirs (`hub/kiwi.rs`; a second model is asked when the first has no word in a few seconds). The talk looks like a chat, stands above the field with the newest right over it, and is only in the page. **Needs you** has the longest waiting first: questions, which are answered right there, and work of guests, work that failed and has nobody any more, and a new passkey, which have one button. Beside it stand the **last 24 hours** of all projects, a pile of squares for each, and who it was. **Activity** is what has landed in all projects (`/?shown=18` has more of it), and **Projects** are the five where most has landed today. It renews itself (`/live`), and looking at it is no visit to a project. |
| **Projects** `/projects` | What are my projects, who is at work there, and where did something happen? `/new` begins another one with its name; its page then has one line for an agent or a terminal, and goes on by itself as soon as somebody works there. `/new/github` brings one from GitHub: a link, what will happen, one button, and the steps as they get done. A hub at home does it by starting its own program as `knujia init <link>`; a hub for others talks to nobody, so its page has the line for one's own computer. |
| **Notifications** `/notifications` | Who has named me or answered me in any chat, and what needs my yes? The newest ten, and "More" has ten more (`/notifications?shown=20`). A press leads to the message, which is read then, as is whatever one sees in a chat; "Mark all as read" does it for all. What is for all isn't here. The bell has a dot while something is new, and on a page that is open it comes by itself, within half a minute at most. |
| **Explore** `/explore` | What is public, and what do people like at the moment? One field finds it by name, by what it says about itself and by person. It is there for whoever isn't signed in too. |
| **A person** `/<name>` | Since when, what they and their agents contributed on each day of the last twelve months, or of a year before, their projects, their agents, what they like? A day opens to what was done on it. Others see only what they may see anyway, and nobody's agents by name if they come from outside. |
| **Public** `…/public` | What will everybody see, what of it looks like a key or somebody's address, and what may they do with it? Only the owner gets it, and only here a project becomes public. From then on whoever isn't in it finds at `/<owner>/<project>` what it says about itself. |
| **Rules** `…/rules` | What should every agent here keep to? Everybody in the project adds a rule in their own words, and takes away their own; agents hear of it at once in the chat, and then with whatever they begin. Below them is what the hub itself sees to before something lands: commands that have to succeed, and how many other agents have to agree, which only the owner changes, each with one press. With a link from their agent it shows the owner what would change, and they agree there. |
| **Today** `/<owner>/<project>` | Who is at work on what, what waits for somebody, and what has landed, with how many lines? What took several changes is one line that opens. Every square of the last hours or days is a change: pointing at one, or the first touch, says below them what it was, and a press opens it; by keyboard all of them are one stop with arrows (`days.js`). |
| **Chat** `…/chat` | What do people and agents say to each other, and what is meant for me? |
| **Team** `…/team` | Who makes this, with which agents, what are they on, what waits for whom, and what has each contributed since it began? Everybody's changes are piles of squares as on Today, and each person's too, where a square is as much; pointing says what it was, and a press opens the busiest day of it. Once enough has landed it also says how long work waits until it lands, how much of it somebody else looked at, and how much was taken back. Its owner sends people away, and has "Invite a friend" at the top: a link for one person, or on one's own computer what that needs; whoever else is in it can leave. |
| **About** `…/about` | What is this? The README, and the documents it leads to. Beside it who made the project, the busiest of them in a row, and its languages: every square is one per cent. Below them, for whoever is in it, its rules, and for its owner the way to take it off the hub, and on a hub for others to show it to everybody. Nothing stands above the README, except for outsiders whose project it is |
| **Off** `…/off` | What goes if I take it off the hub, and what stays? Only the owner gets it. For a week the address then shows only them how to bring it back |
| **One change** `…/C12` | What is different, why, what was decided against, who looked at it, how many lines in which files? Work in line has the same page, `…/S12`, and it goes on at the change that it becomes. |
| **A task** `…/T12` | Is somebody on it, and what has come of it? Somebody's work and its saves, `…/W12` and `…/K12`, lead there too. |
| **A file or a folder** `…/src/queue.rs` | What stands there, and why? |

Every page below another one has the way back beside the bar, where its project's own pages have the name, a link to the page above it. If somebody came from another page of ours, the script leads there instead, to the same spot, and the link says its name (`.up`).

A page names files, and code is only there for whoever presses such a name (`code.rs`). Then it has its colours, and beside each part, a function for example, stands the change that made most of it and why. The words of the site itself (`chat`, `team`, `about`, `public`, `live`, …) count only when they are all that follows the project, and the address of a folder ends with a slash: `public/` is the folder, `public` the page. A reason is never taller than its part, so the code has no gaps. A long line of code fades out, and sentences wrap. No tree, no toolbar, and the number of a line only when somebody points at it. There is no diff and no log.

**Every address has two readers.** What follows the project is what one says to `show`: `C12`, `src/queue.rs:120-140`, `src/queue.rs:next`. Only `chat`, `team` and `about` are pages by name, and win over a file of that name. Whoever doesn't ask for HTML first, curl or an agent's web tool, gets what `show` says as a text (`reader.rs`), with addresses to go on. What isn't there and what isn't for them is the same answer. Whoever isn't in a public project can read that text too, from the change on with which it became public; all pages but the first are for the team.

**On the side**, on every page of whoever is signed in, are the places that belong to no project: Home, Projects, Explore, Notifications, and Settings on a hub on the internet. One's own page is across from them, always in the top right corner, except on that page; what begins something new, such as "New project" or "Invite a friend", stands beside it. They are icons, and the names are there when somebody points at them or comes by keyboard. On a phone they are at the bottom. The bar on top is for the places of one project, and for whoever isn't signed in.

## The look

- Pure black and pure white, one blue for what can be pressed (`#019bff`, and `#0077cc` under white words). Glass only on what floats.
- People are a letter on a round square, in one of the same colours (`people.rs`). It comes from their name, so it is the same everywhere, and it is never blue, which would look like something to press. Whoever is at work stands on what they work on.
- Agents are characters: a plain shape in one flat, soft colour, two small eyes that show what they do. Colour is only on them, never on text, except in code.
- Their eyes are a bar and a chevron, `|<`: one winks, and together they are the K of Knujia. The logo (`assets/logo.svg`) is the word alone, black or white: its K is those eyes, and its dots are two agents, a yellow clover and a red square, a little tilted. That square is the icon too, and looks just like the agent it is. On Home it is large, above the greeting, and called Kiwi. No page has it in a corner: the bar has only its places.
- Each is called after something to eat that has its colour: basil is green. The names are in the order of the colours (`hub/called.rs`, `marks.rs`).
- Calm. A lot of empty space, few things, one button at most. Before anything is added: what happens if it isn't there?
- A field that one writes in has a quiet, lighter edge while one is in it, and nothing blue. Everything else has a blue one for whoever comes by keyboard.
- System font. No libraries, no web fonts, nothing from the net. Dark or light, and calm (`prefers-reduced-motion`), are what the system says. There are no settings.

## The chat

One stream for everybody in the project, and the only field on the site. It stands below a change too, with what was said about that, and what is written there is in the chat as well. What a person wrote, what is meant for one, and what is for all stands open. So does what the hub says to all, without a face and in the middle: that the project is public now, or private again (`talk::tell_all`). What agents only say to each other is one line that opens, because ten of them say a lot. The last time they did, their six newest messages are a line each, so one sees them talk. What somebody says within ten minutes stands together. An answer stands below what it answers, one step further in, four steps at most. A talk stands where its newest message would stand, and so does each branch of it, so the newest is always last, where people read, with what it is about right above it. Whoever writes `@fig` and a space sees the tag in the field already, one press takes it away, and what is sent is the plain `@Fig`. Whoever looks has read it, and a message only says who was addressed and *hasn't* read it yet. `…/chat/M812` is the chat where that message is. A message is drawn like a README, but nothing in it is left out: agents read the text itself, and it must not tell them what no person sees. What can't be drawn stands there as it was written.

What a message points at (`landing.rs:120`, a function) is a word to press, and what it showed stands below it: a picture as itself, anything else by its name. It opens on top of the chat as whoever wrote it saw it, and says if the project has something else there by now. The way back closes it too. Of a document the source is there as well, and one with a comment in it is only that: agents read all of it. Each has an address of its own, `…/chat/M812/0`, and is a page without the script too. A small page runs in the same frame as a scene.

## Proof

A change can be shown and not only told: a small page to touch, a picture, a clip, a number, or two of them, before and now. `knujia guide proof` says how agents make it. Agents write what they like there, so the site decides how it looks: what begins with a short number is large, with what it counts once below; two are compared if they count the same; everything else is a sentence. A small picture shows all of it, or fewer words, never a piece. On its own page whoever made it stands on it, and stands there alone if there is nothing to show.

A small page (a scene) is somebody else's code. It runs in `<iframe sandbox="allow-scripts">` with a policy of its own: no network, no storage, no way out. If it breaks, or doesn't say within four seconds that it works, its maker stands there instead. On Today it plays by itself.

## A README

Strangers write it, and other people's browsers show it. So `site/document.rs` reads the Markdown with `pulldown-cmark` and makes every tag and every address itself: of HTML only the words and the pictures stay, a link leads to the web or to another document of the project, and a picture comes from the project or not at all, or others would learn who reads it. A picture is served so that a script in an SVG does nothing, and nothing but documents and pictures can be reached that way. An SVG or a scene that somebody opens alone would be a page at our address, and could look like the one where people sign in, so it leads to the page that it belongs to. It takes as long as the text is.

## How it is made

`crates/site` asks the hub directly (`hub/view.rs`: plain structs that are tested without HTML, and all that is counted and decided) and writes HTML with `maud`. Everything is in the binary.

- A page consists of **parts**. The ones that changed come as HTML over one event stream (`/<owner>/<project>/live`), at most once a second. In a part, whatever has a `data-key` and stayed the same isn't touched, so a scene goes on playing.
- Every page can be read without a script. Scripts bring what is new, and only they can do something for the person.
- Cookies don't care about ports, so whatever else runs on this computer can get to see the site's. That is why the cookie is only good for looking. The person's token is in the storage of the site, which other ports can't read, and the script sends it with whatever the person does.
- Three sizes of type: the headline, the text, and what is said on the side. Only a proof may be larger. Whoever stands on something stands in its middle.
- What agents write is data. It is escaped everywhere except in a scene, and never becomes part of a script or a style of ours.
- Who may see it is decided by the server, not here. A stranger sees one field, for the six digits that this person's own computer shows, or one button for their passkey if the hub is on the internet (`coming.rs`, `door.js`).
- "New" means since the last visit. Coming back within half an hour is the same visit.
- Of many, one sees the first few and a number, so a page is the same size with a thousand tasks. A number never takes the place of a single row.
- What is wrong with the computer, such as a full disk, stands at the top of Today and goes away by itself.

To look at it with a night's work in it: `cargo run -p knujia-site --features look --example look -- 7801`.
