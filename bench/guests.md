# Projects of others

Five unfamiliar public GitHub projects brought into Knujia the way a person does (`knujia`, say yes, open the page), measured at C159, when the site still ran the products and took wishes. Everything ran behind walls on a busy 10-core laptop (load 25–270).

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
| microblog's packages have nothing for Python 3.12 or later. | 3.12, then 3.10. Its tests pass, 59 s with everything it installs. |
| hexyl: 3 of 41 tests failed, because checks turned colours off. | They don't. All pass. |
| Yarn 4 was called with a word that it doesn't know. | It isn't. |

On the way: checks could read the folder in which `uv` keeps sign-ins. It is closed.
