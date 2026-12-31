# How well Knujia merges

Real merges from public repositories: every file that both parents changed, with what the people made of it in the end. Git (`git merge-file`) and Knujia (`knujia-core` with `knujia-code::Meaning`) merge the same three versions. Repositories are only read, never built or run.

`./bench/merges/run.sh [scratch_dir]` does the first row again. For another repository, add its name to the list in there.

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

An agent that hadn't written the rules read every settled collision that differs from what people made: where a line stands, what is there twice, what is gone, what no longer compiles. What is the same as the people's needs no reading.

| Rules | Read on | Settled | Differ, all read | Wrong |
|---|---|---:|---:|---:|
| C59 | the first twelve | 377 | 148 | 11 |
| stricter | jabref, new to them | 70 | 32 | 5 |
| stricter still | jenkins, new to them | 187 | 99 | 7 |
| stricter still | matplotlib, new to them | 333 | 126 | 3 |

Each of the 26 is a conflict or right now, by a rule with a test. So:

- **None that we know of is wrong with the rules as they are.** That is no proof: every repository that was new had something no rule knew. On the last one it was 3 of 333, about one in a hundred. Expect that on a repository of your own, not zero.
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

## Fewer rules (C243, updated C268)

All numbers above are from the merger with twelve line rules. C243 removed six (sorted imports, names in one import, moved blocks, new indentation, same change between two others, and two edits on one line), cutting `merge.rs` from 2,502 to 1,616 non-test lines (C268). Merging by meaning covers nearly all of the first five.

Measured before and after on a smaller 12-repo set (same repos since 2019, excluding moby and webpack):

| Rules | Merges | Git collides | Knujia settles | as people did, to the byte |
|---|---:|---:|---:|---:|
| twelve | 16,219 | 1,620 | 529 | 345 |
| six | 16,219 | 1,620 | 491 | 319 |

- 40 that were settled are conflicts now, 32 of them had come out as people did. 2 conflicts are settled: one as people did, the other without a test that one side had deleted and people kept.
- Two edits on one line went because the rule settled 12, 10 as people did, and could be wrong unnoticed: an apostrophe hid a bracket from it.
- "The same change, and one side did more" settled 48, 45 as people did, so it stayed. But it could bring back a line that one side had deleted. Now it wants to know what the shared change took the place of. That costs 13 of the 40.
- Imports that were in order stay in order also when they are merged by meaning. 12 merges that had only the order wrong come out as people wrote them now.
- Neighbouring lines of prose that each side changed went too: seven files, all from one change in cargo, and it took quadratic time.
- Of the 14,599 merges where Git sees no collision, 4 are asked about now, because a line that one side deleted came back where the other had moved it. In one people kept the deletion, in two the line, and in one only the line breaks were others. All others come out as before.
- On the large set only a version on the way was measured: 919 instead of 931 settled. It lacked the rule about nearly the same block next to itself, and three merges had a block twice. So that rule stayed.

## Where Git sees no collision

In 22,336 merges Git reports nothing. Knujia comes to the same bytes in all but 20 of them:

- 11 are settled. Both sides had added the same function or import in different places, and Git kept both without a word. Knujia has it once. In 7 of them people's own merge kept it twice.
- 9 are conflicts: three times something is there twice in Git's result and people took it out, six times Git was right.

## Speed (C59)

`bench-merges tree-bench`: 100,000 files with 100 changes on each side merges in 3.2 ms (median of 20, min 1.8 ms).
