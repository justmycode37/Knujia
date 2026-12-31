# How well Knujia merges

Real merges from public repositories: every file that both parents changed, with what the people made of it in the end. Git (`git merge-file`) and Knujia (`knujia-core` with `knujia-code::Meaning`) merge the same three versions. Repositories are only read, never built or run.

`./bench/merges/run.sh [scratch_dir]` does the first row again. For another repository, add its name to the list in there.

## The numbers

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

## Where Git sees no collision

In 22,336 merges Git reports nothing. Knujia comes to the same bytes in all but 20 of them:

- 11 are settled. Both sides had added the same function or import in different places, and Git kept both without a word. Knujia has it once. In 7 of them people's own merge kept it twice.
- 9 are conflicts: three times something is there twice in Git's result and people took it out, six times Git was right.

## Not measured again

C59 was also measured on 21,526 merges with laravel, scipy, terraform, brew, systemd and kubernetes: 406 of 1,359 collisions settled on twelve repositories, 137 of 610 on the six new ones. That was before the rules above, and "not one wrong" was the reading of whoever wrote them. Eleven were wrong on the part that was read again, so don't quote it.

## Speed

`bench-merges tree-bench`: a snapshot of 100,000 files with 100 changes on each side merges in 3.2 ms (median of 20, at best 1.8 ms).
