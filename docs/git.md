# Git

A project can come from Git, be kept up to date there, and be cloned: the crate `git`, `hub/mirror.rs` and `hub/clones.rs`.
Inside of Knujia nothing uses Git.

## Somebody's repository is only looked at

It may be one that they have just downloaded, and its settings can name programs for whatever Git does: to fetch, to sign in, to sign.

- **No question to it goes over a network** (`program::for_person`).
  Its `origin` is asked from an empty repository of ours that has the same objects (`ask_far`).
- **An origin that is another folder isn't asked**, and nobody is offered to keep it up to date: it may have come along, and Git runs what is named there with every push.
- **What a partial clone lacks** its person fetches, before the history comes in.
- **A sparse checkout is refused** before anything is written, because what Git was told to leave out would count as deleted.
- **With submodules or a filter** (Git LFS, git-crypt), trunk has what is really in the folder, and nobody is offered to keep GitHub up to date: it would get that in place of what Git has.

The folder itself stays as it is, byte for byte.
What Git tracks is what the project has, and what is different is an edit of the person on top.
Only line endings are an exception: where Git changes them on the way into a folder (`eol=crlf`), project and folder have the ones that Git keeps, or every line would be new to everybody.

## From GitHub with one command

`knujia init <link>` (`knujia/src/bring.rs`, `git/far.rs`) is `init` with something before and after it.

- **It looks first.** The repository waits in `coming` in Knujia's home until somebody says yes, and its folder appears with one rename.
  A folder next to it, or around it, that came from the same place is used as it is.
- **The same command goes on wherever it stopped.** What is half done needs no second yes.
- **The proof** comes from the hub: once the history is in, `import` reads every file of the newest commit again and compares it with trunk (`git/import.rs`, `arrived`).
- **What is open there** becomes tasks (`knujia/src/github.rs`, `take_over` in `hub/mirror.rs`), each only once, by its link.
  Anybody can write there, so no agent begins one before somebody names it, and every line of it has a mark.
  Whoever starts a pull request goes on from its edits, without the files that programs run or agents obey: nobody would be asked about these, as they would look like that agent's own.
- **The link names no folder of this computer and no program**, and a password in it is dropped.
  If GitHub wants a sign-in, SSH is tried too, and nobody is ever asked for one.

## Bringing the history in

All of it, or nothing.
What only the past has stays in Git's packs (`hub/git/<project>.past`), and isn't stored a second time.

- **A hub on the same computer** takes the packs as they are, which costs neither time nor room.
  It does that only for a folder with a secret of the caller in it (`.knujia/slip`), because whoever can write there may read there, and only if all of the repository is in there (`is_all_in`).
  So a linked worktree, and a repository that borrows objects, go the other way.
- **Any other hub** gets one pack in pieces (`p/<project>/history`).

**Somebody may have made that pack by hand.**
So `git/objects.rs` asks Git for one object at a time, with its size first, and compares the trees itself, because `git diff-tree` collects everything in memory before its first word.

| It stops at | On one's own hub | On a hub for others |
|---|---|---|
| Files in one commit | about a million | the same |
| Changes of files | 5 million | 1 million |
| Time | an hour | ten minutes |

Of more than 200,000 commits the older ones become the first change.
Each account brings in one history at a time.

Git's memory is bounded on Linux (`program::bounded`), so that the 2 GB of a hub for others are enough for one history and two clones, and if they aren't, Linux ends one of them and not the hub.

Commits with an address that Git on that computer knows as its person's count for them, on the day that the commit says.
The addresses aren't kept.

## Keeping another place up to date

Every landing goes to the project's repository in `hub/git`, and from there to where the rule `mirror` says.
A hub for others has no such rule: it talks to nobody.

- **The same trunk has the same commits everywhere.**
  So a change that came from Git remembers its commit, and a name in which changes go out (`as`) counts only for what lands from then on.
  Otherwise a repository that was lost would grow back with other commits.
- **Nothing is ever forced.**
  If it is refused there, or nobody is signed in, the person hears it on Today at once.
- **`as`** is there because some services deploy only for people they know.
- **What people push there** comes in as work like any other, after a minute or so, and is checked where the project's owner is.
  Whoever takes it out of the line makes a task of it, and only when that is cancelled is it taken back in Git.
- **A sealed file** has only its open lines there, and what somebody changes in these comes back into it.

## `git clone`

Everybody can clone a public project at `https://<hub>/ben/site`, with or without `.git`, also with `--depth`.
Nobody can push there, and a project that isn't public looks like one that doesn't exist.

**It is a repository of its own** (`hub/open/<project>`), because a Git that knows the name of an object gets it.
It begins with one commit that has everything as it was when the project became public, and goes on with what has landed since.
So nothing older and no address of a person was ever in it, and its commits aren't those on GitHub.
A sealed file isn't in it either; its names are in a `.env.example`, unless the project has one.

**Every answer is a file**, named after the state of trunk and the question, without what only says who asks (`git/open.rs`).
So a thousand clones cost as much as one, and nobody who reads slowly keeps a program waiting.

- The answers of a project may be three times as large as it is, and all together a tenth of the disk.
  The ones nobody has asked for the longest go first.
- Two answers are worked out at the same time, and one for each project.
- A question is made plain before anybody works for it: the hub knows the commits by heart, and a depth goes up to the next power of two.
- **Whether the project is still public is asked after every wait**, so nothing that lands later gets out.
- It all goes when the project is private again, or when something in it is forgotten.
