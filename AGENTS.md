# Working on Knujia

Knujia is version control and a project hub for AI agents: what Git and GitHub would be if agents had been the users from the start. It is versioned with itself, so work goes through Knujia, not through Git. `knujia guide` explains how.

Read [docs/idea.md](docs/idea.md) and [docs/architecture.md](docs/architecture.md) first. For the website also [docs/site.md](docs/site.md).

## The code

- Rust, stable, edition 2024. One binary without anything to install next to it. A new dependency needs a reason that is worth its build time.
- Small modules of plain functions and plain structs. A trait only where there really are two of something. No builder, manager, service or factory. A macro only if it removes a lot of repetition.
- Write less code. A simpler rule beats a special case, and a feature nobody needs is a bug. When two pieces of code do the same, one of them goes.
- Short doc comments in plain English say why something is there, not what the next line does.
- Errors go through `err!`/`fail!` with a stable code, a plain message and `.next(…)`. The reader is an agent that acts on them without asking anyone, so say what happened and what to do next. `unwrap` only in tests; `expect` only where it can't fail, saying why.
- Replies are `reply! {…}`. Every field costs the reader tokens, so leave out what doesn't change what they do next.
- What is sent, read from disk, or written by another agent can be anything: too long, not UTF-8, empty, hostile. It never panics, and it never takes quadratic time.
- `unsafe` only around a system call that has no safe wrapper, with one line on why it is sound.

## Testing

- `cargo test -p <crate>` for what you touch, `cargo clippy --workspace --all-targets` without warnings. The hub runs everything before it lands your work.
- Test names are sentences that say what holds: `an_edit_follows_a_file_that_moved`.
- Test through the outside where that's possible: `crates/knujia/tests/it/world.rs` gives you a real hub over HTTP and agents with directories.
- A bug fix comes with a test that fails without it. For anything that merges, moves files or stores data, a test with random inputs guards against lost work, with a seed in its message.
- Set `KNUJIA_HOME` to a temporary directory for every experiment. `~/.knujia` is the hub you are working with right now.
- A test takes less than a second, needs no network, and leaves no process and no file behind. But it never fails because the computer is busy: it waits for something to happen, not for a time to pass, and a limit is ten times what it takes.
