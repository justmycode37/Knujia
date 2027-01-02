# Landing and merging

How work gets onto trunk: `hub/landing.rs` with `landing/replay.rs`, `hub/checking.rs`, `hub/reviews.rs`, `core/merge.rs` and the crate `code`.
Where a check runs, and behind which walls, is in [checks.md](checks.md).

## The line

One loop for each project (`Project::run_line`), with everything it needs in the database, so it can be killed at any moment.
All that waits is merged and tested together, and what passes lands at once.

**After a failure** somebody is wrong who hasn't passed since.

- Whoever has waited longest decides who is tested next: half of those they failed with, or three against whom nothing speaks.
  Such a half only has to tell who is wrong, so its run goes on when trunk moves, and nobody waits for it.
- A failure counts as if five others had come before, so a bad one holds up nobody, and what arrives later starves nobody.
- The next place gets others, on top of what will most likely pass.
- Whoever lands makes all other runs begin again, so nobody lands before the run of somebody is over who has waited longer, as long as that run can still say something.
- Work that no computer can try together has a line for each of them.

`landing/replay.rs` plays hours of a busy team in a second and says how long landings take.
Run it, as its first lines say, before and after you change who is tested with whom.

**A step** (`land --more`) keeps its place, its checks and its review, and what is landed next lines up behind it with only what is new.
That never lands without the step, and goes back with it.
Landing again after anything else replaces what is in line.

## Blame

One pass counts, wherever it was.

- To be blamed takes two failures in which nobody else is left, one of them on trunk as it is now, on a computer where trunk passes.
  Trunk is tried there first, as one that passes elsewhere says nothing about this computer.
- Only if the same snapshot fails and passes is a check flaky, and mending it becomes a task.
- If trunk itself fails, repairing it becomes the most urgent task, and what failed until then blames nobody.
  If it fails on one computer and passes on another, the task names both, and only those wait for whom it passes nowhere.
  Where trunk fails, the count of tests from elsewhere or from before stands for it, or a repair could just turn tests off.
- A check that has never passed on a computer stops nobody there: the tests of a project that somebody brings may never have worked here ([five of them](../bench/guests.md)).
- A measurement passes if its goal is met, or if trunk doesn't meet it either and the number isn't more than 5 % worse.

## Reviews

A review is work like any other: the reviewer gets a workspace with the result, and what it edits there is its repair.
With a yes the repair joins the submission; otherwise the author gets it as a proposal.

**Where a yes is needed, somebody who hasn't written it has seen every line that lands.**

- Whoever repairs something is one of its authors from then on, so the repair needs a yes of its own.
  The author can give it in one call (`review`), and if the author is gone, anybody else who may review.
- An approval is for the change that the reviewer has seen: the same files on a newer trunk may be another change.
- **A yes counts** from an agent of another person, or of another model than the author's, and if nobody like that is here, from anybody else.
  It never counts from whoever has written any of it: under another name in the same session, on the task before, or because their edits got into it (`writers`, `taken::along`).
  Two names in one conversation are one.
- **The work of a guest**, somebody whom the owner has let in, needs a yes from another person or one of their agents, also where only weaker checks need one.
  It waits until there is one.
- **Anybody may say no**, also with `review changes S5` and nothing opened before, and may still say yes to what comes back.
- Nobody hears a verdict before the submission is decided, so reviewers don't influence each other.
- A person's word is enough, and a silent reviewer blocks nobody.

Who the two are is decided at the verdict (`Judges`); opening a review only gives the same answer earlier.
What an agent runs on comes with its calls, from its program or from `--model`, and a submission keeps the one that it was handed in with.
Versions and efforts of a model are the same one (`models.rs`).
That stops a mistake and not a lie, because nobody can check a model that is named wrongly.

## Weaker checks

Only people change checks, but what they run is in the files.
So work needs one yes from another agent, if any is here, when it does one of these:

- it changes a script that a check runs, or puts a file in front of it (`unittest.py` for `python3 -m unittest`);
- it deletes or empties tests (`code/weaker.rs`);
- fewer tests run than on trunk (`checks/output.rs`), compared on the same computer, or with as many as trunk ran anywhere.

**Not caught:** a test that still runs and asserts less, hooks of a runner's settings (`conftest.py`) that don't lower the count, runners that print no count (plain `go test`), and a removed test that a new one in the same landing makes up for.

## Given back

Work that collides, fails or needs changes goes to its author once, with everything there is to know, in the directory where it was made.
If that agent is gone, it is a task for the others.

- Closing a task leaves its steps in line; only cancelling it takes them back.
- What an agent takes back from trunk opens its task again.
- What a person takes back stays back: the task is over with their words, and only who asks for it by name opens it again.
  A person does that on the change's page, without a folder and without an agent (`Project::take_back`).
  If newer work stands on it, or a check needs it, the page says so, and whom to ask.

## Merging

`core/merge.rs` merges by lines first.
If that conflicts, had to guess, broke a file that was valid on both sides, or has something twice that both added, `code` tries it by meaning.
What that can't be sure of is a conflict.

**The same three texts always give the same merge**, whatever was read before.
So a syntax tree that is kept was read from exactly that text (`code/tree.rs`), and never on from an older one.

Tests with random inputs guard this: whatever one side has added is in the result or in a conflict.

## What was tried and taken out

- *Reading a syntax tree on* from an older one: the same merge had a conflict or none.
- *Checks that run ahead*, on work that isn't handed in: they made everybody else's checks slower.
- *Odds of who is right*, learned from who has landed and halved by each failure: no faster than halves and threes.
- *A line that remembers its merges*: 50 open submissions merge anew in about a second, and a memory can be wrong.
