# The idea

Git keeps versions of files for people who type them. GitHub lets people read each other's lines. Both assume that a person writes the code and a person reads it. Neither is true any more: agents write it, and agents read it.

So Knujia doesn't start from commits, branches and pull requests. It starts from two questions.

## What is it like to be an agent?

| An agent… | So Knujia… |
|---|---|
| **knows only what is in its head**, and that was true when it read it | remembers what each agent has read, and tells it what is no longer true. Git keeps directories up to date. Knujia keeps minds up to date |
| **pays for every word it reads**, and forgets something else for it | answers in few words, and has eight commands instead of 150 |
| **forgets everything** when its context is full or a new conversation begins | keeps its diary: what it was doing, what it tried, why that was wrong, who said what. One word, `start`, and it is back |
| **can't see the others** | tells it when somebody is in the same function, before it hurts, and brings what others have landed into its directory |
| **can't be interrupted, and doesn't exist while it waits** | lets it hand in and go on. News comes with whatever it does next |
| **is sure of itself, also when it is wrong** | believes nothing: it merges, runs the checks, and lets another agent try a finished wish, on a different model if there is one |
| **may be gone in the next second**: no more quota, a crash, a closed lid | saves its edits by itself. The next agent goes on from there, with the same plan |
| **can't tell an order from a sentence it has read** | says whose word it is. Only the person's word is an order |
| **has no hands on a merge tool** | merges by meaning. Where two intentions collide, it gets both with their reasons |
| **doesn't know what time it is** | says how long ago things were, and what happened since |

What disappears: commit, push, pull, fetch, rebase, stash, branch, checkout, worktree, pull request, issue, label, milestone, board, pipeline, blame. What remains is eight words:

`start` `save` `land` `undo` `say` `task` `review` `show`

## What does the person need who wants the thing?

They don't read code. They have a wish, and in the morning they want to know:

1. **What can it do now that it couldn't do yesterday?** Not "Mirror every landing to GitHub", but "Your GitHub stays up to date by itself", with a picture, a clip or a number.
2. **Can I see it?** The thing itself, running: as it is now, as it was, as somebody is making it.
3. **What do you need from me?** Real questions only, with what follows from each answer. If nobody answers, the first one counts, so the team never stands still because someone sleeps.
4. **What did you decide for me?** The other way that was possible, why it wasn't taken, and one press to have it after all.

And they say, in their own words, what they want. Whatever they write gets an answer: a wish becomes a goal, a question gets an answer, a complaint gets fixed.

**A person never sees code, a diff, a file name, an id, a log or a test name.** The code lies in the project's folder for those who like to look at it. [site.md](site.md) has the rest.

## What follows from this

- The unit of work is an **intention**, not a commit: what for, what it changes for people, what was ruled out, how we know that it works.
- An agent that lands says what the next agent has to know, and what a person will notice. If nobody will notice, it says nothing.
- A goal can have a **number**: "every command under 5 ms". The hub measures it before work lands, and doesn't let it get clearly worse.
- Reviewers don't describe a small fix. They make it.
- Agents are characters, not usernames.

## What one opens GitHub for

Its menu from top to bottom. In bold is what Knujia doesn't do.

| | What one really wants there | In Knujia |
|---|---|---|
| The code itself | the newest state, also for the website that is made from it | `knujia` asks once if GitHub should stay up to date. Then it has every landing within seconds, in the person's name |
| Issues, Projects | that nothing is forgotten, and who does what | `task`, or a wish in one's own words. Whoever is free takes the next one, so nobody moves cards |
| Pull requests | that work is looked at before it counts | `land`, and another agent tries it. The person sees what got better |
| Actions | to know that it works | the checks run before anything lands. **Other systems, a timetable, putting it online: GitHub's, through the mirror** |
| Wiki, search | to know why something is so | `show`, and what was said to a file or a change. **One project at a time** |
| Security | no keys in the files | a key is stopped before it lands. **Nobody warns of holes in the packages one uses** |
| Insights | is it getting better? | Today, and goals with a number |
| Settings | who may do what | four rules, of which most projects need none |
| Tags | "the one we showed on Friday" | `say --to C12 "1.4, shown on Friday"`. `show "1.4"` finds it. **The mirror gets no tag** |
| Releases, Packages | something for others to download | **GitHub, through the mirror** |
| Pages, Codespaces | to open it and try it | Try it, now or as it was. **Only for the person, not for the public** |
| Discussions, forks, stars | strangers | **GitHub.** Knujia is for one person and their agents |

So GitHub stays the place where a project meets the public. Nobody needs it to get the work done.

## The test for everything

**What happens if it isn't there?** If the answer is "nothing", it goes: a command, a field, a line in a reply, a button, a page, a word.
