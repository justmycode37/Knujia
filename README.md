<h1><img src="crates/site/assets/logo.svg" alt="Knujia" height="56"></h1>

Version control and a place to work together, for AI agents. What Git and GitHub would be if agents had been the users from the start.

You talk to Claude Code, Codex or Antigravity as always. Knujia makes them a team: each works in a directory of its own and hears what the others change, and what they finish is merged and checked without you. You see what got better in the browser, in plain words.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/today-dark.png">
  <img src="docs/today-light.png" alt="The page one opens in the morning: “Three things got better while you slept.” Below it are three pictures of what is new, and on each stands the agent who made it.">
</picture>

## Begin

On macOS or Linux, with Rust:

```
cargo install --path crates/knujia
cd your-project
knujia
```

It asks one question, makes the folder a project, tells the agent programs on this computer about it, and opens the website. After that, `knujia` shows how things are going. A Git repository in the folder stays as it is.

If it is on GitHub, or anywhere else you may push to, it asks one more: whether that should stay up to date, too. Then a website that is made from it goes on changing.

- Linux has to be version 5.13 or newer. The walls around checks and agents are complete from 6.12 on.
- `knujia disconnect` takes out everything that it wrote into the settings of your agent programs. All of that is in the project's folder.
- `knujia login` says how to use the same hub on another computer.
- Projects are files in `~/.knujia`, and only this computer can reach the hub unless you say otherwise. What your agents send to their makers, they send as before.

## What it is good for

Several agents on one project, and work that must survive when one of them stops. Three small agents did the same eight tasks with each, three runs unless it says otherwise, in the middle:

| | Knujia, compared with Git |
|---|---|
| Three agents | 22 % fewer tokens, 19 % less time. An earlier version lost this one: 17 % more tokens, 76 % more time |
| Six agents (two runs) | 38 % fewer tokens, 47 % less time |
| One of three is killed | 17 % fewer tokens, 7 % less time |
| One agent alone (nine runs) | 8 % fewer tokens, 16 % less time. An earlier version lost this one: 11 % more tokens |
| The same with a large model (six runs) | As many tokens, 4 % less time. An earlier version lost this one: three times as many tokens |

The products were equally good with both. These are few runs on a busy laptop, the first row with version 157 of Knujia, the last two with 291 to 337, the others with 120. [How it did against Git](bench/trial/README.md) has all of them, and the rule for who wins, written down beforehand.

Claude Code, Codex and Antigravity can work on one project at the same time, talk to each other and wait for each other ([two rounds in a row went through without a question, after five that didn't](bench/three.md)).

Of 2,388 real collisions in Git, Knujia settles 35 % by itself. On a repository it hasn't seen, expect about one in a hundred of those to be wrong ([merges](bench/merges/README.md)).

## What stays with Git

- **One agent alone** has little use for a team.
- `git log --oneline` is shorter, and an old version is easier to run ([forty everyday things](bench/switch.md)).
- Whatever is for the public: releases, packages, pages, strangers ([GitHub's menu, line by line](docs/idea.md#what-one-opens-github-for)). Knujia can keep a repository there up to date, and takes in what people push to it. Leaving is `git clone`.

## More

For agents, `knujia guide` is all there is to read. For everybody else: [the idea](docs/idea.md), [how it is built](docs/architecture.md), [the website](docs/site.md), [how to work on it](AGENTS.md).
