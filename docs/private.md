# What stays private

What leaves a computer, what comes to it, and what goes for good: `core/paths.rs`, `folder/{private,waits,reach}.rs`, `client/gate.rs`, `hub/forget.rs`.
How a `.env` still gets to everybody in the project is in [sealed.md](sealed.md).

## Files that stay here

**What is private stays on the computer, whatever lands** (`folder/private.rs`).
Another `.gitignore` is in every directory a moment after it has landed, and the next look would send what isn't ignored any more.
So before one comes, the client writes down what was ignored until then, in `.knujia/desk/private`, and leaves that out from then on.
Whoever works there deletes a line to share it.

The hub takes a `.env`, a copy of one (`.env~`, `prod.env`) or a file with a private key from nobody as it is, unless the project had it in the open already (`paths::is_secret`).
Not even its hash leaves the computer, only that of the sealed text, because whoever has the hash of a short secret can try them all.
What has "local" in its name is only this person's and stays (`paths::is_mine`).
No more than 5,000 rules count for a path, or looking would take minutes.

**What somebody asks Kiwi on Home goes to Google**, with the talk so far and a fixed text about Knujia, and nothing else: no name, no project, no code (`hub/kiwi.rs`).
Kiwi does nothing by itself: it can name one of five steps, and the website draws the button that leads there (`site/steps.rs`).
The key for it lies in the hub's home, in `gemini-key` for its owner and in `gemini-keys/<name>` for everybody else, readable only by whoever runs the hub.
It is in no project, page, error, log or backup, and one press on Home takes it away.

## What waits for a yes

**What programs run by themselves, and another person has made, waits for this computer's person** (`client/gate.rs`, `folder/waits.rs`).
Folders follow trunk, so whoever lands a hook or a `.mcp.json` would otherwise run it on everybody's computer a second later.

`paths::runs_by_itself` says which files these are.
`folder/reach.rs` adds what programs come to through links, from every link with such a name and from Git's hooks in the person's folder.
A link of others that programs follow has to say plainly where it leads, with `../` only at the beginning, to something in the project; any other never comes, not with a yes either.

- **Until then** the directory keeps what it had, and to the hub it looks as if the file had come.
  `.knujia/desk/waits` says what is really there, and is written first, so a crash leaves a line too many and never a file.
- **A deletion waits like a new version**, because it can take a protection away, and so does whatever would take the place of something that stays.
- **The computer decides, not the hub.**
  What was made here, and what its person has said yes to, stands in `~/.knujia/yes`, each name with exactly one content, until something later takes its place.
  So a renamed file waits, and nobody brings an old version back without a question.
- **Only the hub on the same computer is believed** when it says that something is the person's own (`whose`).
  Another one could claim that of any file, so somebody's own hooks are asked about once on their second computer.
- **What two agents of one person have made of one file** the computer merges once more, out of versions that it knows, and believes its own result.
- **The question is asked only at a terminal**, by `knujia` in the project, which shows all of the content, with letters of other alphabets written out, as they can look like the real ones (`paths::command`).
  An agent hears once what waits and what its person has to type.
  One without walls runs as its person and could type it too: this keeps it from saying yes by mistake, not from lying.

It isn't a wall against whoever may land, who can write a line into something that everybody builds, nor against the person's own agents.
Nothing runs although nobody has done anything, and nobody's guard disappears unseen.
A yes to a file is one to whatever it runs, also when that changes later.

These don't wait: what runs only when somebody builds, tests or installs (`package.json`, a Makefile), what runs on others' servers (`.github`), and what agents only read.
Of the last, such as `AGENTS.md` or a skill, `start` says once which of it somebody else has changed (`whose::new_rules`).

**Known and not repaired:** of links that somebody has made in ignored directories only the first 2,000 names are looked at, three directories deep.
And a new directory doesn't notice that an old version of a sealed file has come back.

## What must go can go

`knujia forget <file>` takes what a file held before out of the project for good, such as a password that has landed (`hub/forget.rs`).
Only the owner can; at first it only says what would be gone and what is out of reach, and `--for_good` does it.
On a hub for others the owner reads the same on a page and touches, and if something has landed since then that changes what goes or stays, the hub says so.

- **What goes** is all that the file has held, under all its names, also in open work and where that has moved it to, in every snapshot that a check has run on, as it was shown in the chat or pointed at, and in any commit of its Git.
  `STATES` names each column that holds a snapshot, and a test fails if one is missing there.
  What trunk or other files have stays, unless they are named too (`--also`), or a file that once was a copy of the licence would take the licence along.
- **At once** nobody gets it any more (`take_out`, one transaction), and what is in line with it leaves the line.
  Trees and the chain of changes only have its hash, so they can still be proven.
- **That hash stays in `forgotten`**: whatever brings the content once more (a folder, an old save, Git) gets what trunk has there.
  So a new way in for contents has to ask there.
- **Open work keeps its edits** on top of what trunk has, as no merge can tell a password from somebody's own lines.
  The answer names whose they are, and their next landing stops once and asks them to look at these lines (`look_first`).
- **Then the files are written anew** (`clean_up`), because a database keeps what was deleted: the search, the copy, the Git repositories, the clones and the database itself.
  What is left to do stands in `to_clean`, so the housekeeping finishes it.
- **Receipts** on all computers are replaced, and a note says what was forgotten, under the seal of the hub, so a hub that goes back to before that takes it out again.

Out of reach are GitHub, clones, what was written about it, and for up to a day what a check has built from it.

**A whole project can go too** (`hub/gone.rs`), if its owner takes it off the hub, on its page and with a touch.

- **Nobody gets past `People::find` and `Hub::reach`**, which ask `gone` in `hub.db`, so no page and no command knows of it.
- **For seven days** the owner can bring it back.
  Then, or as soon as they say so, its files go and last of all its row, so a hub that is stopped in between goes on with it.
- **The next project of that name is another one.**
  A directory knows its project by the hash of the first change and sends that with every request.
  It is refused if that differs and `deleted` in `hub.db` has the address; without that the data were lost, and the folders bring them back.
