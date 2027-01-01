# Sealed files

How a `.env` travels to everybody in a project, and nobody who looks into the hub can read it: `core/{sealed,leaks}.rs`, `folder/seals.rs`, `client/guard.rs`.

## The form

**A file with secrets is sealed, and still a file like any other** (`core/sealed.rs`).
In the snapshot it is a kind of its own, and `sealed:<which key>:<hex>` stands in it for each value: `STRIPE_KEY=sealed:…`.
So it is merged by name, compared and taken back like everything else.
It doesn't protect from somebody who takes a hub over: they can land code that sends the values away.

- **A value is bound to its name**, not to its file, so whoever can land may copy it into another `.env` under the same name.
  A file that is sealed as a whole is bound to being one.
- **The same value under the same name gives the same text** (the nonce is an HMAC of both, as in SIV), or every look would find a change.
- **Sealing goes by what the snapshot had.**
  An unchanged line keeps its text, with an old key or in the open, so a new key changes no file.
- **Opening puts the values back and copies the rest**, so it doesn't depend on the rules for sealing.
  Anybody can land a line that nobody can open: it costs only itself, and the computer keeps the value that it has under this name.
  If it isn't certain which that is, or if the line needs a key that the project has and this computer doesn't, all of the file waits.
- **What isn't certain is sealed**: all of a line where name and value can't be told apart, everything behind a quote that stays open or a `<<`, and a new value over several lines, because a merge could put something into it.
- **In the open stand** the names, empty values, obvious placeholders, what frameworks build into the page anyway (`VITE_`, `NEXT_PUBLIC_`), and what a comment such as `# public: PORT=3000` names.
  It says the value too, because it may come from somebody who waits for the next one.
  An open value is one text and nothing else: behind a space or a `;` there may be a second one.
- **The hub takes such a file** only if nothing in it can be read that couldn't be before.

## In the folder

**The folder only knows what lies on the disk** (`folder/seals.rs`).
An edit is sealed after a look has found it, and what comes is opened before it goes to its place, so moves and their repair know nothing of it.
`.knujia/desk/sealed` says what each such file is in the snapshot.

- **What is sealed**: every kind of `.env`, also if `.gitignore` names it, every other file that looks like a secret and isn't ignored, whatever was sealed once, and every file with the same content as one of these, whatever it is called.
- **What is not**: what has "local" in its name, which is only this person's and stays here (`paths::is_mine`), and what the project has had in the open.
- **What can't be opened isn't put in place**, and counts neither as deleted nor as empty.
  The last version that could be opened stays, and the real one comes when the key does.
  In a person's folder it never gets markers, because their product runs with it.

The keys are in `~/.knujia/keys.json`, not in the project's folder, which gets copied and synced.
The hub knows only what each is called, so that a second computer doesn't begin with one of its own (`keyring`), and until computers can prove themselves to each other it takes no more than the first name.

## Everybody else gets the names

Pages, `show` and the index read a sealed file with `sealed::shown`, and a change says `sealed anew` where a value is another one now.
Git and checks get the lines that stand in the open, and nothing in place of the others: a test that skips itself without a key would run with a stand-in, and fail.
If nothing but names and placeholders is left, Git keeps the template that it had.
What somebody changes in these lines on GitHub comes back into the sealed file.

`land` is refused if a value is gone, is in the open from now on, or isn't any more, or is new where more than one person works, or if a file that is sealed as a whole is another one now, unless summary or why names it (`check_sealed`).
A file that has only moved takes nothing from anybody.
Without the hub a changed `.env` can't be sealed: it stays in the directory, and the next command brings it.

## Nothing leaves the computer that has a value in it

**`Desk::post` is the only way out for what an agent or a folder has to say**, and there every body is compared with the values of this computer (`core/leaks.rs`, `client/guard.rs`).
These are the values of the directory, of the person's folder, of `.env.local`, of secrets that have just been deleted, and in the keeper those of all other projects: a key of one in the chat of another is the worst case.

- **It looks for exactly these values** and doesn't guess what a secret looks like: their parts from 12 characters on that look drawn at random, as they are, in an address, in JSON and in base64.
  So `localhost` and `gpt-4o-mini-2024-07-18` stop nobody.
- **A file with one in it, or in its name, stays here** as an edit and the others go, but `land` is refused, because what lands has to be complete.
- **The error says the file, the line and the name**, never the value.
- **Where nobody can be asked, the name goes instead**: in what a check prints, and in a call that waited for the hub while something in it became a secret.
  Such a call goes without its files.
- **What the project has in the open already** may stay there.
