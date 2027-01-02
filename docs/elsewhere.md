# A hub for others

What is different when a hub is on the internet, asleep most of the time, and used by people who don't know each other.
It is `knujia serve --public <origin> --front <file>` (`Server::publish`), and `front/` is what stands before it on Vercel.
Who comes in is in [people.md](people.md).

## The hub

- **Something in front of it** speaks HTTPS and sends the secret in that file as `knujia-front`.
  Pages, sign-in and everything else without a token come only that way; a program with a token may also come directly.
- **It trusts nobody because of the computer that it runs on.**
  It has no `/api/here` and no `mirror`, takes no keys of whoever started it along, and imports only what is sent to it.
  So it needs no network but its own address, and for knujia.com it has no other: whoever breaks into it gets nothing out.
- **Nobody has one of the 24 turns of the commands while they wait for a network.**
  Imports have four places of their own (`Server::far`), one per account, and `forget` waits there too.
  While a history comes in, which has the only place to write for minutes, whoever wants to write hears that after a second.
- **Somebody without a token** has seconds to say what they want.
- **What needs its own address** asks `hub.origin()`, and so does everything that is only right on somebody's own computer.
- **An account** has at most 50 projects, 1,000 agents, and 1 GB for all that its projects take on the disk (`care::weight`), or a quarter of what is free if that is less.
  Every call but looking asks for room first.
  Others can make that quarter smaller, so what is small (64 KB) comes in up to 4 GB: whoever is over can still say something, take something out and land that.
  Below 256 MB of free disk only those write who are within their part.

## Finding it

A program speaks plain HTTP only to its own computer, and HTTPS to every other one (`client/line.rs`).
Folders, tokens and links know a hub by one address for ever.
Where it is at the moment that address says (`GET /api`, `at`), and only that place gets the token, for what is about a project; signing in stays with the address itself.

An answer without `x-knujia-version` is from something in between: the hub isn't there yet, and whoever asks goes on asking for most of a minute.
A hub that ends in the middle of a request is asked again by whoever only reads; everybody else hears `unsure`, because it may have happened.
Each call has an id, and its answer is stored in the same transaction as what it did, so asking again with the same id does nothing twice.

## Without the hub

What only tells the hub something (`Mark::Tells`: `land`, `say`, `save`, `task`, `review`) doesn't fail because a hub elsewhere is away (`client/later.rs`).
It is written to `.knujia/desk/later`, with its id and the files as they are, and only then the agent hears that it gets there by itself.

- The keeper or the next command sends it, oldest first, before anything newer from that directory.
  Its id is from the beginning, so nothing is done twice.
- Nobody waits for the answer, so what comes of it is news for the agent, or for whoever goes on with its work (`Project::call_late`).
- It leaves the directory only when the hub has answered *it*.
  After an error inside the hub, or from another program behind the tunnel (`not_a_hub`), it stays.
- No late call brings trunk into work with edits, and no landing of that agent goes through while the news that one came back are unread (`has_to_read`), so nobody overwrites what they haven't heard of.
  So it is with a collision that no answer has shown.
- One that can't be read, or whose file is gone, is set aside, and at most 1,000 wait.
  A proof waits next to its call, under the call's id, so no other call takes it away.

What needs an answer (`start`, `show`) fails.
A hub on this computer is started by every command, so if it can't start, the command fails and says why.
A person's folder keeps no calls: it is saved anyway.

## Sleeping

Being awake costs something there.
With `--until <second>` the hub ends after two minutes in which nobody did anything, and sooner the nearer the end of its time is (`Server::is_tired`), so that it begins again in a quiet moment.

- **Waiting is no deed**, nor is an open page, nor a call with `knujia-quiet`, which programs send when nobody has asked them.
  Whoever adds something that asks by itself sends that along, or nobody's hub sleeps any more.
- **Who was here and who did something** are two things (`Seen`): who only waits doesn't keep it awake, but is no stranger either.
- **A quiet call doesn't wake it up**: `GET /api?quiet` says `asleep`, and the keeper asks again after five minutes, an open page after one.
- **What the hub does by itself** keeps it awake only while it brings something onto trunk.

## Who may wake it up

Only somebody whom the hub has let in.
Every token ends with a part that says whose it is and is signed with the secret of the front (`People::pass`), so the function in front checks it without the hub.
Every code ends with one too, which says until when it is good (`People::ends`) and opens nothing else.

- **With a new secret** no token opens anything, also at the hub's own address (`People::is_of_now`).
  That is how everybody is put out at once.
- **Who was sent away** has such a part too: if the hub, woken up, knows nobody with it, they count as a stranger from then on, and so does whoever is in no project any more (`People::belongs`).
- **A stranger** gets a page with a button that wakes it up.
  When nobody else has come it sleeps after half a minute, and all strangers together have a day half an hour of it, 100 MB, and two minutes of a processor (`server/spent.rs`), so no page needs a limit of its own for how slow it is.
  The hub counts that (`visits.json`), because the function forgets.
  After that they can still come in, and nothing else gets through.
  A `git clone` wakes it up like the button, within the same limits.
- **Somebody known** who has woken it up sixty times within an hour hears `too_often` and when it goes on.

## On Vercel

The hub runs in a sandbox with its data on a drive (`hub.sh`), as a user who can write nowhere else.
A function answers at the hub's address (`api/hub.mjs`): it passes browsers on, tells programs where the hub is, starts it, and ends the sandbox when `hub.sh` says that the hub sleeps.

- **There are never two hubs with the same data**: there is one sandbox with that name, and only it can have the drive.
- **Only who shows a token that is good** hears where the sandbox is, because whatever comes there costs.
- **What is large never goes through the function**, but to the sandbox itself.
  So does an open page for its news, with a ticket that is good once and for nothing else (`server/straight.rs`).
  After a sleep the hub may be elsewhere, where the rules of an open page don't let it go, so the page loads itself again, unless somebody is writing in it.
- **Styles and scripts** stay at Vercel's edge, because their address says which version they are; nothing else may.
  The first page is a file there for whoever isn't signed in (`vercel.json`), made by `front/first.sh`.
- **What all instances of the function have to know**, such as who is out, is in the tags of the sandbox.
- **The program** lies with the function, where the hub can't change it.
- **When the free month is used up**, everybody gets `used_up` and goes on in their directories.
  `connection.rs` says the same when Vercel pauses even the function.

`front/pack.sh` puts together what goes there, `front/up.sh` brings it there, and `front/drive.mjs` copies the drive elsewhere and back.
`node front/test.mjs` tries what was packed against a sandbox that it plays itself.
That one address can't use up everybody's month is a rule of Vercel's firewall, which is set there and stands in no file here.
