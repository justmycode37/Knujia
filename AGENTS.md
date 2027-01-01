# Working on Knujia

Knujia is version control and a project hub for AI agents. Work on it goes through Knujia too, not through Git: `knujia guide` explains how. Before a change, read the file about it:

- [docs/architecture.md](docs/architecture.md): what must never break
- [docs/words.md](docs/words.md): commands, chat
- [docs/directory.md](docs/directory.md): directories, the keeper
- [docs/private.md](docs/private.md): what stays here, hooks, forget
- [docs/sealed.md](docs/sealed.md): secrets
- [docs/landing.md](docs/landing.md): the line, merging, reviews
- [docs/checks.md](docs/checks.md): checks, walls
- [docs/people.md](docs/people.md): accounts, passkeys, new addresses
- [docs/elsewhere.md](docs/elsewhere.md): a hub for others, offline
- [docs/git.md](docs/git.md): import, mirror, clone
- [docs/disk.md](docs/disk.md): tables, files, copies
- [docs/site.md](docs/site.md): the website

## Two rules without exceptions

On 31 December 2026 a test of ours ended every program of the person whose computer it ran on. So:

- **No test and no script sends a signal to anything but a process that it has started itself, by its exact number.** No `kill -1`, no `pkill`, no `killall`, no number from a list or an old file.
- **Nobody runs our tests inside a sandbox of their own making.** `cargo test -p <crate>`, plainly. The tests build walls themselves, and inside of others they behave differently.

## The code

- Rust, stable, edition 2024. One binary, nothing to install next to it. A new dependency needs a reason that is worth its build time.
- Small modules of plain functions and plain structs. A trait only where there really are two of something. No builder, manager, service or factory. A macro only if it removes a lot of repetition.
- Write less code. A simpler rule beats a special case, and a feature nobody needs is a bug. When two pieces of code do the same, one of them goes.
- Short doc comments in plain English say why something is there, not what the next line does.
- Errors go through `err!`/`fail!` with a stable code, a plain message and `.next(…)`. Say what happened and what to do next: an agent acts on it alone. `unwrap` only in tests; `expect` only where it can't fail, saying why.
- Replies are `reply! {…}`. Every field costs the reader tokens, so leave out what doesn't change what they do next.
- What is sent, read from disk, or written by another agent can be anything: too long, not UTF-8, empty, hostile. It never panics, and it never takes quadratic time.
- `unsafe` only around a system call that has no safe wrapper, with one line on why it is sound.

## Testing

- Before you land: `cargo clippy -p <crate> --all-targets -- -D warnings`, which nobody else runs, and the tests nearest to what you have touched. The hub runs all of them.
- Test names are sentences that say what holds: `an_edit_follows_a_file_that_moved`.
- Test through the outside where that's possible: `crates/knujia/tests/it/world.rs` gives you a real hub over HTTP and agents with directories.
- Agents do what an error says, word by word. So `fails` in the hub's tests does the first `.next` of every error, on a copy, and it has to lead on. Provoke every new error once.
- A bug fix comes with a test that fails without it. For anything that merges, moves files or stores data, a test with random inputs guards against lost work, with a seed in its message.
- `~/.knujia` is the hub you are working with right now. Every experiment gets a `KNUJIA_HOME`, a `HOME` and a port of its own.
- A test that tries something hostile or endless stays small, at most a million of anything.
- A test takes less than a second, needs no network, and leaves no process and no file behind. But it never fails because the computer is busy: it waits for something to happen, not for a time to pass, and a limit is ten times what it takes.

## The running hub

Two scripts in the main folder. Read them first.

- `.knujia/deploy "message"` brings trunk into the main folder and to GitHub.
- `.knujia/update` builds trunk and gives the running hub the new binary. If that doesn't work, the old one goes on.
