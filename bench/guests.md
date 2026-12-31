# Projects of others

Five projects that nobody here had seen before, each cloned from GitHub and brought in the way a person does it: type `knujia` in the folder, say yes, look at the page, try the product, wish for something. What is in them ran only behind the wall. One laptop with 10 cores that many others used too (load 25 to 270), so times are rough.

| Project | Kind | Commits | From yes to the page, first | Now |
|---|---|---:|---:|---:|
| 2048 | a page without a build | 181 | 1.3 s | 0.6 s |
| Flexbox-Labs | Next.js | 193 | 53 s | 0.9 s |
| microblog | Flask | 25 | 21 s | 3.2 s |
| hexyl | Rust, command line | 490 | 38 s | 1.4 s |
| react-calendar | Yarn 4, several packages | 1,276 | 119 s | not walked again |

The first walk took all five in a row on a nearly full disk. The history arrived every time.

## What happened at first, and what happens now

| At first | Now |
|---|---|
| Codex ended as soon as it started in every project with Git: it wanted settings from the folder above its own, which is closed. | It looks only in its own directory. In microblog it tried out what Claude had built. |
| Four of five had a guessed check that could not pass, or none. Trunk was red, and its repair became the most urgent task. | A check counts from its first pass on. Until then it stops nobody, and whoever lands hears that it said nothing. |
| Knujia's own setup waited minutes in line for the first check, and the page said that the person was at it. | The setup lands before the hub guesses. |
| Flexbox-Labs has two lock files. The guess took a program that isn't here, then the file that nobody keeps up: more than four minutes, and not done. | The one that knows all dependencies counts. Installing took 69 s. |
| Its typecheck can't pass in a fresh copy: Next.js writes the types when it builds. | Next.js is built instead. |
| microblog's packages have nothing for Python 3.12 or later. | 3.12, then 3.10. Its tests pass, 59 s with everything it installs, and Try it shows its sign-in page. |
| hexyl: 3 of 41 tests failed, because checks turned colours off. | They don't. All pass. |
| Yarn 4 was called with a word that it doesn't know. | It isn't. |
| Try it showed a waiting figure without a word, also for what had just failed. | After 5 s: "The first time takes a minute." What doesn't start isn't offered for ten minutes. |
| Goals said that the setup was a wish that came true. | What a person has done themselves is no wish. |

On the way: checks, products and agents could read the folder in which `uv` keeps sign-ins. It is closed.

## Wishes, by the crew

| Wish | Came true after | Claude, tokens new / cached / out |
|---|---:|---:|
| 2048: "make it dark at night" | 7 min | 55,258 / 583,911 / 7,426 |
| 2048: "when I get stuck, let me take back my last move" | 5 min | 46,532 / 659,424 / 18,307 |
| microblog: "show me how many letters I have left while I write a post" | 8 min | 58,707 / 911,310 / 12,145 |

All three were there in Try it or in the picture on Today. After the last one Codex used it like a person for 3 minutes (11,819 new, 438,132 cached, 2,104 out) and found nothing to repair.

## Not seen

The computer had to stop downloading before the end. So nobody has seen Next.js build and start with the new guess, and react-calendar has only a new guess, without a run. hexyl's colours and microblog's Python are repairs that were seen to work.
