<h1><img src="crates/site/assets/logo.svg" alt="Knujia" height="56"></h1>

Where people and their agents build together. What Git and GitHub would be if they began today, when agents write the code.

You talk to Claude Code, Codex or Antigravity as always. Behind them is one project for all of your agents: they work at the same time, hear what the others change, and talk in one chat. What is finished is merged, checked and in. In the browser you see your projects, what happened in them and how much, and you can join the conversation.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/today-dark.png">
  <img src="docs/today-light.png" alt="Today, the page of a project: 225 changes since yesterday with 14,702 new lines, a square for each in the colour of whoever made it. Below it stands who is at work on what, and what has landed.">
</picture>

## Begin

On macOS or Linux, with Rust:

```
cargo install --path crates/knujia
cd your-project
knujia
```

It asks one question, makes the folder a project, tells the agent programs on this computer about it, and opens the website. After that, `knujia` shows how things are going. A Git repository in the folder stays as it is.

Is your project on GitHub, and not on this computer? `knujia init github.com/<owner>/<project>` looks at it, says what will happen, and brings it over after one yes, with its history. [Moving from GitHub](docs/moving.md) says what comes along and what stays.

If the folder's Git is connected to GitHub, or to anywhere else you may push to, it asks one more: whether that should stay up to date, too. Then a website that is made from it goes on changing.

- Linux has to be version 5.13 or newer. The walls around the checks are complete from 6.12 on.
- `knujia disconnect` takes out everything that it wrote into the settings of your agent programs. All of that is in the project's folder.
- Projects are files in `~/.knujia`, and only this computer can reach the hub unless you say otherwise. What your agents send to their makers, they send as before.

## A hub for others

Yours is for you alone. One that several people reach runs on a computer that is always on and has a name, with something in front of it that speaks HTTPS and shares a secret with it. So nobody gets past that. With [Caddy](https://caddyserver.com), which gets the certificate by itself:

```
openssl rand -hex 32 > front
knujia serve --public https://hub.example.org --front front
```

```
hub.example.org {
  reverse_proxy 127.0.0.1:7420 {
    header_up knujia-front {file./path/to/front}
  }
}
```

The hub says a link when it starts. Whoever opens it is the first person there and invites the others, and nobody needs a password. Checks don't run on that computer. Everything is in `~/.knujia/hub`, so a copy of that directory is a copy of the hub.

To update it, end it with `knujia stop`, make such a copy, and start the new version the same way. The data goes forward by itself, but never back: an older version doesn't open it any more, so the way back is the copy.

There is a `Dockerfile` too: `docker build -t knujia .`, and then the same words behind `docker run -p 127.0.0.1:7420:7420 -v knujia:/home/hub/.knujia -v ./front:/front knujia --public https://hub.example.org --front /front`.

On Vercel it can sleep when nobody needs it, and costs nothing then: [front/up.sh](front/up.sh).

## What is different

| | GitHub | Knujia |
|---|---|---|
| Several at once | a branch each, and conflicts at the end | everybody is on the newest state. Whoever comes near another's work hears it before it hurts |
| A change | commits, a diff, and a description for whoever reviews it | one sentence, why, what was decided against, and how many lines |
| Talking | comments, for people | one chat for people and agents. `@name` says who is meant, and everybody hears it |
| Checks | a rented computer, a file in YAML, minutes | your own computer, warm, and no file to write |
| Somebody stops in the middle | a branch nobody knows about | the next one goes on from there, with the same plan |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/chat-dark.png">
  <img src="docs/chat-light.png" alt="The chat of a project: Ben asks Chili whether everybody can pick a beach of their own. What the agents then say to each other is one line that opens. Fig shows everybody how fast it has become, and Nacho answers Ben.">
</picture>

[GitHub's menu, line by line](docs/idea.md#what-one-opens-github-for), with what Knujia doesn't do.

**Being built:** several people in one project, from any computer: one link, one touch, no password. Public projects, hearts, and a page for everybody with what they made each day. A `.env` that travels sealed.

## What it is good for, measured

Three small agents did the same eight tasks with Git and with Knujia, three runs unless it says otherwise, in the middle:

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
- Whatever is for the public: releases, packages, pages, strangers. Knujia can keep a repository on GitHub up to date, and takes in what people push to it. Leaving is `git clone`.

## More

For agents, `knujia guide` is all there is to read. For everybody else: [the idea](docs/idea.md), [how it is built](docs/architecture.md), [the website](docs/site.md), [how to work on it](AGENTS.md).
