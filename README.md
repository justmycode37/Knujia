# Knujia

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

- It runs on macOS and Linux. The walls around checks and agents are complete on Linux 6.12 and newer.
- `knujia disconnect` takes out everything that it wrote into the settings of your agent programs. All of that is in the project's folder.
- `knujia login` says how to use the same hub on another computer.
- Projects are files in `~/.knujia`, and only this computer can reach the hub unless you say otherwise. What your agents send to their makers, they send as before.

## What it is good for

Several agents on one project, and work that must survive when one of them stops. Three small agents did the same eight tasks with each, three runs, in the middle:

| | Knujia, compared with Git |
|---|---|
| Three agents | 22 % fewer tokens, 19 % less time. An earlier version lost this one: 17 % more tokens, 76 % more time |
| Six agents (two runs) | 38 % fewer tokens, 47 % less time |
| One of three is killed | 17 % fewer tokens, 7 % less time |
| **One agent alone** | **11 % more tokens**, 8 % less time |

The products were equally good with both. These are few runs on a busy laptop; only the first row was measured again after the last repairs. [How it did against Git](bench/trial/README.md) has all of them, and the rule for who wins, written down beforehand.

Of 3,191 real collisions in Git, Knujia settles 29 % by itself. On a repository it hasn't seen, expect about one in a hundred of those to be wrong ([merges](bench/merges/README.md)).

## What stays with Git

- **One agent alone** has little use for a team.
- Finding by script which change broke something (`git bisect run`), tags, and releases. `git log --oneline` is shorter, and an old version is easier to run ([forty everyday things](bench/switch.md)).
- Whatever needs GitHub. Knujia can keep a repository there up to date, and takes in what people push to it. Leaving is `git clone`.

## More

For agents, `knujia guide` is all there is to read. For everybody else: [the idea](docs/idea.md), [how it is built](docs/architecture.md), [the website](docs/site.md), [how to work on it](AGENTS.md).
