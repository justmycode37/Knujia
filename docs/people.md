# People and doors

Who somebody is, how they come in, and what they may do: `hub/{people,guests,doors}.rs`, `hub/server/{access,door,passkey}.rs`.
How a hub sleeps and where it runs is in [elsewhere.md](elsewhere.md).

A hub is somebody's **own** or **for others**, and is told which when it starts.
It never guesses that from an address or a `Host`.

## Who is who

**Who somebody is, whose a project is and who is in it** stands in `hub.db` and nowhere else (`people.rs`).
A person is their username, for good.
A person's token can let agents in; an agent's token can only be that agent, in that project.
The hub stores only a hash of a token's hash.

- **Whoever wants something with a project** finds it first (`People::find`), and what they find says what they may do (`Place::allow`): look, work, or decide who is in it.
- **A private project** can't be found from outside, and the answer is the one for a name that nobody has.
  An agent hears the same about every project but its own.
- **What is for the owner** isn't for their agents.
- **On somebody's own hub** they need no account, and whatever is found there without a word about it is theirs.
  On a hub for others a project that `hub.db` doesn't know stays shut.

## A new address

`hub/server/api.rs` has the routes, and commands are `POST /api/p/<owner>/<project>/<command>`.
Bodies are packets (`core/wire.rs`): a JSON head and contents behind it, or plain JSON.

**Every address of the API and the site is a line in `doors.rs`**, which says who may come in, and both ask there before they do anything (`doors::enter`).
One without a line opens nothing, and a test tries each as everybody who could come.
What a command needs is there too (`doors::need`), and what needs a touch (`doors::touch`).

**Whoever is sent away is out at that moment**, with their agents and what they have in line.
So ask again after everything that takes time: whoever waits, has a page open or sends something slowly is asked for once more, and again in the transaction that writes what a command did (`Ctx::once`).
Every write to `hub.db` that answers a request looks in its own step whether the token is still there.
`People::step` does that, and every other way to write goes through it, so never write to `hub.db` around it.

## Somebody's own hub

It listens on that computer only, at `127.0.0.1` and `[::1]`, so that nobody else there gets what is meant for it.
It answers without a token only if it was asked for by a name that nobody else can have, such as `localhost`.
Another computer or phone of the same person comes in with six digits.
A link signs in only a browser that didn't come from another website.

**A token goes only to the process that has `hub.pid` locked** (`local::is_with_hub`): when a hub has crashed, its port is free, and what is left of a check could take it.
A hub ends what the last one has left behind before it listens.

`POST /api/here/<command>` is for programs on the same computer, and opens a directory only for that directory's token.

**Cookies.** On one's own hub other programs' pages see each other's cookies, so the cookie is only good for looking, and the page sends the token itself.
On a hub for others it is the other way round: the token is a cookie, `__Host-` and HttpOnly, no script ever has it, and it does something only with the hub's own `Origin` (`server/access.rs`).
It begins with `kb_` and is good as a cookie only; that of a program begins with `kn_` and is none.

## Coming in to a hub for others

- **The first person** comes in with a link that the hub writes into its log when it starts, as long as nobody is there.
- **An invitation** is a link, `/join/<code>`, for one person, one project and seven days.
  Opening it does nothing; taking it makes the account, puts them into the project and uses it up, all or nothing.
  Only the owner of a project makes them, at most ten open ones, and one is shown again only to the computer that has made it.
  A browser gets a page, everybody else a text that tells an agent what to do, in which only names are from others.
- **`knujia join <link> <username>`** makes an account and connects the computer in one go, without a passkey.
- **A browser for an account that is there**: `knujia` opens `/in/<code>`, and the page asks whether to come in as this person, because anybody could have sent the link.
- **A computer** comes in with `curl -fsSL https://<hub>/get/<code> | sh` (`server/door.rs`).
  Only somebody who is signed in gets this line, and it works once, for ten minutes, until they sign out.
  The script fetches the program with the SHA-256 that it has to have, at an address that only the script of a good code says, or a stranger could use up a month of it.

**A code is used up in the same step in which its token is written down**, or not at all.
If the answer got lost, whoever asked asks again, and is still let in only once: the random part of a token comes from whoever gets it.
Links, codes and challenges that are used up are in `hub.db`, each by its hash, because the hub may sleep in between.
That of a link or an invitation has the hub's secret in it (`People::kept_code`), so a new secret ends these too.

## Passkeys

The hub compares challenge, origin, name and flags, and checks one signature (`server/passkey.rs`).
The browser gives the public key by itself, so nothing here reads CBOR.
A challenge says when it was made and carries our seal, so nothing is kept for those who only ask for one.
It may be up to a minute ahead of the clock, for a hub that wakes up on another machine.

**One more passkey counts after a day**, because a program on a connected computer has the person's token and could have made it.
It is **theirs for sure** (`guests::sure`) only if it came with the account, if one that is theirs for sure has agreed to it, or if it is a week old.
Until then `/account` and `knujia` ask "Was that you?" (`was_that_you`), and offer to throw out the computer that it is from.

**A touch for one request** (`Server::touched`): making something public, changing what the hub sees to before something lands, sending somebody away, going back to a copy, taking something out for good, and throwing out a passkey that counts need the owner's finger and not only their token, which every agent on their computers can read.
Hiding something again needs none, so that it works at once.

- What is signed is the hash of a number from the hub, the address and the body, so it is good for this request, once and for two minutes.
- The passkey has to be theirs for sure, unless the account has no such one.
- A form with `data-touch` does it by itself (`x-knujia-touch`).
- The command `policy` answers `needs_touch` with a link to `…/rules`, where the person reads all that would change.
  Their touch is for the rules that they have read, and what is wanted stands behind the `#`, which browsers don't send, because a mirror's address can have a password in it.

## Throwing something out

`/account` shows every computer, browser, passkey and invitation, and shuts each by itself; `knujia logout` shuts all others.

- **Whatever has come in with it goes too**, and what has come in with that (`via`, `passkey`): agents, computers, open invitations, and passkeys that aren't theirs for sure.
  A new way in has to write these two down.
- **Whoever is in a project by an invitation from it** is named in the answer (`Came`), with a way to send them away, and stays, because the person may have invited them.
- **Nobody is locked out by whoever has a token of theirs.**
  With a passkey that is theirs for sure they come in again.
  As long as the account has none, a token shuts only what has come in after it (`People::first`), so the computer with which the account began has the last word.

An account has at most 20 computers and browsers, 20 passkeys and 20 codes.

## What was tried and taken out

- *A page where a person confirms a code that somebody else shows them*: that is how people are tricked.
