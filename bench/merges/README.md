# How well Knujia merges

Real merges from public repositories: every file that both parents changed, with what the people made of it in the end. Git (`git merge-file`) and Knujia (`knujia-core` with `knujia-code::Meaning`) merge the same three versions. Repositories are only read, never built or run.

`./bench/merges/run.sh [scratch_dir]` does the first row again. For another repository, add its name to the list in there.

`bench-merges edits <corpus_dir> <first seed> <count>` merges random edits of the same files and prints a line for each. Do it with the merger before a change and after it, and `diff` tells what became another: it found mistakes that no real merge had. One seed alone prints all of its texts.

## The numbers (twelve-rule merger, C59–C208)

| Repositories | Merges | Git collides | Knujia settles | as people did, to the byte |
|---|---:|---:|---:|---:|
| cargo, clippy, junit5, pytest, prometheus, rails, symfony, webpack, bitcoin, git, moby, numpy | 12,155 | 1,066 | 361 | 225 |
| jabref | 708 | 177 | 63 | 38 |
| jenkins | 3,381 | 926 | 177 | 87 |
| matplotlib | 9,283 | 1,022 | 330 | 207 |
| **All** | **25,527** | **3,191** | **931 (29 %)** | **557** |

In half of all collisions (1,610) people kept one side and threw the other away. No rule can know that, so 29 % is more than it sounds.

## Were they right?

With the twelve rules (C59 to C208), an agent that hadn't written them read every settled collision that differs from what people made: where a line stands, what is there twice, what is gone, what no longer compiles. What is the same as the people's needs no reading.

| Rules | Read on | Settled | Differ, all read | Wrong |
|---|---|---:|---:|---:|
| C59 | the first twelve | 377 | 148 | 11 |
| stricter | jabref, new to them | 70 | 32 | 5 |
| stricter still | jenkins, new to them | 187 | 99 | 7 |
| stricter still | matplotlib, new to them | 333 | 126 | 3 |

For each of the 26 there is a rule and a test since then. So:

- **Expect one wrong merge in a hundred on a repository of your own, not zero.** Every repository that was new had something no rule knew. On the last one it was 3 of 333.
- **With the rules of today**, the one who wrote them read 30 of the 372 that differ, chosen by chance. One was wrong: both had made the same change, and the spaces at line ends stayed that one of them had removed, in a file that a test compares exactly. That is repaired. In three, people also wrote something that stands on neither side; no merge of one file can know that. 26 were right.
- A script also looked for doubled definitions and for doubled or missing imports in all settled Java and Python files. It finds none that is wrong.
- A test that was written for the old way of doing things, or a rename that a string mentions, can't be seen by a merger at all. The checks are there for that.

### What was wrong

| What came out | The rule now |
|---|---|
| The same include, method or import from both sides, twice | What both added is there once, or it is a conflict |
| An entry of a changelog in the middle of another | An entry must be whole in its own version |
| A new entry under a version that was released meanwhile (5 times) | Both sides must be under the same headings |
| A call of something that the other side removed or gave another signature; an import gone that new code needs | Conflict |
| `[]T{{l: a}, b}`, or a test without the `@Test` that all others got | What one side did to all of a kind must be there on a new one |
| `python` and `python>=3.10` in one list | One dependency, one entry |
| A new import above `package`, the license or the docstring, because the other side had touched those too | What stands at the top of a file is known as such, whatever it says |
| A public method below `private`, where its neighbour had moved | What is new between two that changed places, with something between them that depends on its place, is a conflict |
| `from a import b, c,` | The last element has a comma only if the list had one |

The last three were clean, and came from another question than how people merged: 22,901 times, one real change of a file in six of these repositories was taken back while a later version was there.

## What each rule is worth

A convenience that settles a handful of collisions goes. A guard that stops a wrong merge stays, also if none of these merges needed it: a collision costs an agent a minute, a wrong merge costs somebody their work.

On 20,370 merges of today's twelve repositories (cargo, clippy, junit5, pytest, prometheus, rails, symfony, bitcoin, git, numpy, jenkins, matplotlib) with 2,388 collisions, Knujia settles 833, 463 as people did. Before the last conveniences went it was 848 and 470. The conveniences that went: includes of AsciiDoc, rows of Markdown tables, edited items and sections of documents, an item next to a section, a renamed function with a new body, two new imports from one place made into one, one element per line, and names of their own for `impl` blocks.

Nothing that was a collision before they went is settled now, and of 209,000 random edits of real files, the 35 that are were read and are right.

An empty line parts two paragraphs of a document, so a new one beside a changed one is no collision. That settles only three of these merges, but three of the first five collisions in documents that agents had here: they write a paragraph as one long line. Merging such a line by sentences settles none of the 114 collisions of one line in these merges and one of ours, so it isn't there.

Each rule switched off alone, on 16,219 of these merges with 1,620 collisions, of which 498 were settled (C243):

| Rule | Without it |
|---|---|
| Lines: the same change, and one side did more to that line | 27 fewer settled, 26 of them as people did |
| Lines: both added a block | 10 fewer, 11 more in another order than people's |
| Lines: only line ends or blank lines differ | 12 fewer |
| Documents: both added items to a list | 58 fewer, 30 as people did |
| Documents: both added a section | 8 fewer, 5 as people did |
| Meaning, all of it | 290 fewer, 166 as people did |
| Meaning: functions, types and values have names | 134 fewer |
| Meaning: what stands in the same place is the same | 80 fewer, 58 as people did |
| Meaning: imports are known by where they come from | 66 fewer |
| Meaning: `export` and decorators go with what is in them | 21 fewer |
| Meaning: elements of a list are known by their text | 20 fewer |
| Meaning: what has moved is the same | 14 fewer |
| Meaning: a part is merged by lines if nothing else helps | 5 fewer, 4 as people did |
| Meaning: a comma where one is needed | 4 fewer |
| Meaning: the same new lines at the same place are there once | 1 fewer, and 4 questions more where Git sees no collision |
| Meaning: sorted imports stay sorted | 10 more in another order than people's |
| Guard: one side replaced what the other changed | 37 more wrong, 19 more right |
| Guard: two new statements at one place | 14 more wrong, 21 more right |
| Guard: one thing in two versions | 11 more wrong |
| Guard: the same definition or import twice | 7 more wrong, and 5 where Git sees no collision |
| Guard: a word is gone on one side and used anew on the other | 5 more wrong, 3 more right |
| Guard: the result has all that is new on both sides | 3 more wrong, 21 more right |
| Guard: a call of what has another signature now | 2 more wrong |
| Guard: what one side did away with is used anew by the other | 5 more wrong where Git sees no collision, see below |
| Guards: the same block twice, a text twice, a missing import, a `match` out of order, a new one without what all others got, half an entry | 1 more wrong each |
| Guards: broken code, an import of everything that is gone, two entries about one issue, a name given away, a comment twice or in the way, two different functions or types of one name in one place, "did more" that has the old line again | none here; each has a test with a merge that was silently wrong without it |
| Guard: a deleted line comes back | 4 fewer questions where Git sees no collision |
| Lines go first, then meaning | of 14 that differ, 12 were better by lines |

## Where Git sees no collision

In 22,336 merges Git reports nothing. Knujia comes to the same bytes in all but 20 of them:

- 11 are settled. Both sides had added the same function or import in different places, and Git kept both without a word. Knujia has it once. In 7 of them people's own merge kept it twice.
- 9 are conflicts: three times something is there twice in Git's result and people took it out, six times Git was right.

That was before two guards: a name defined twice in one place, and a new use of something that the other side did away with. On the 17,983 of today's twelve repositories where Git sees no collision, they make 5 more into conflicts, and none is a false alarm. Three times in symfony new tests called a helper that was gone, and people rewrote them. In matplotlib and numpy people merged it as Git did, and the file uses a name that it doesn't define any more. The first guard has no case among them, only a test.

A third guard asks when an edit of one function would come into another one. Many functions look alike, and a diff can take the end of one for the end of the next, or a function for its new copy. In random edits of small files of such functions 527 of 300,000 merges were silently wrong; now it is 1 in 100,000. In 34,068 real merges it makes 13 more into conflicts, all where Git sees none. One of them was wrong (git, `core.commentString` had got an edit of `core.commentChar`, and people took it out). In 12 people have the same as Git: the edit had gone along to a new function, while the old one was still there. Lines take a fifth longer.

## Speed (C59)

`bench-merges tree-bench`: 100,000 files with 100 changes on each side merges in 3.2 ms (median of 20, min 1.8 ms).
