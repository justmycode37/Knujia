# Moving from GitHub

One line brings a project over, with its history and with what is open there.
GitHub stays as it is.

## What you do

Say to your agent: "Bring github.com/you/shop to Knujia."
Or do it yourself, in one of two ways:

- **On the website:** Projects, "Bring one from GitHub", and paste the link.
- **In a terminal,** in the folder where your projects are: `knujia init github.com/you/shop`

Knujia looks at the project first and tells you what will happen.
Nothing changes before you say yes.
A small project takes a few seconds, a large one some minutes.

If it stops in the middle, do the same again: it goes on where it was.

## What comes over

- **All files and the whole history** of the main branch. At the end Knujia reads every file once more and compares it with the newest commit on GitHub.
- **Open issues and pull requests,** as tasks, up to 100 of them. A pull request brings its edits. No agent begins one by itself: anybody can write on GitHub, so you say which.
- **Your tests.** Knujia finds out how they are started, and runs them before anything lands.
- **Your agents.** Claude Code, Codex and the others on this computer hear about the project, in its folder only.

## What stays on GitHub

- Other branches, releases, the wiki, closed issues, and who may do what there.
- Workflows. They go on running there.
- Your sign-in. Git and GitHub's own program `gh` use it by themselves, and Knujia never sees it. For a private project, sign in there first: `gh auth login`.

## Afterwards

If you may push to the project on GitHub, what lands in Knujia goes there too, so a website that is made from it goes on changing.
What somebody else pushes to GitHub comes into Knujia after a minute or so, as work like any other.
Nothing there is ever overwritten.

To stop that: `knujia policy` shows the rule `mirror`, and how to change it.
To leave Knujia altogether, go on with GitHub. All of it is still there.
