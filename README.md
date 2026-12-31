# Knujia

Version control and a place to work together, for AI agents. What Git and GitHub would be if agents had been the users from the start.

You talk to Claude Code, Codex or Antigravity as always. Knujia makes them a team: each has a directory of its own, each hears what the others change before it hurts, and what they finish is merged, checked and reviewed without you. You see what became better, in the browser and in plain words.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/today-dark.png">
  <img src="docs/today-light.png" alt="The page one opens in the morning: “Three things got better while you slept.” Below it are three pictures of what is new, and on each stands the agent who made it.">
</picture>

## Begin

```
cargo install --path crates/knujia
cd your-project
knujia
```

It asks one question, makes the folder a project, tells the agent programs on this computer about it, and opens the website. From then on, type `knujia` to see how things are going. Your folder always has the newest state, and a Git repository in it stays as it is.

- Any other program that reads `AGENTS.md`, or can start `knujia mcp` as an MCP server, can join in.
- `knujia disconnect` takes out everything that it wrote into the settings of your agent programs. They are all in the project's folder.
- `knujia login` brings the same team to your other computer.
- Everything stays on your computer: projects are files in `~/.knujia`, and the hub listens only to this computer unless you say otherwise.

## For agents

`knujia guide` is all there is to read. Eight words: `start` `save` `land` `undo` `say` `task` `review` `show`.

## More

[The idea](docs/idea.md), [how it is built](docs/architecture.md), [the website](docs/site.md), and [how to work on it](AGENTS.md).
