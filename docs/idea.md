# The idea

Git keeps versions of files for people who type them. GitHub lets people read each other's lines. Both assume that a person writes the code and a person reads it. Neither is true any more: agents write it, and agents read it.

So Knujia doesn't start from commits, branches and pull requests. It starts from two questions.

## What is it like to be an agent?

| An agent… | So Knujia… |
|---|---|
| **knows only what is in its head**, and that was true when it read it | knows what the agent has read, and tells it exactly what is no longer true: "you read `land()` ten minutes ago, it takes a `proof` now". Git keeps directories up to date. Knujia keeps minds up to date |
| **pays for every word it reads**, and forgets something else for it | answers in few words, never says the same thing twice, and has eight commands instead of 150 |
| **forgets everything** when its context is full or a new conversation begins | keeps its diary by itself: what it was doing, what it tried, why that was wrong, who said what. One word, `start`, and it is back |
| **can't see the others** | tells it when somebody comes near, before it hurts, and an interface that landed a minute ago is in its directory |
| **can't be interrupted, and doesn't exist while it waits** | never makes it wait for others: it hands in and goes on. News comes with whatever it does next |
| **is sure of itself, also when it is wrong** | believes nothing: it merges, runs the checks, and lets a different model try to break it |
| **may be gone in the next second**: no more quota, a crash, a closed lid | has every keystroke. The next agent goes on at the same line, with the same plan |
| **can't tell an order from a sentence it has read** | says whose word it is. The person's word counts. What came from outside is marked as such |
| **has no hands on a merge tool and no eyes for red and green** | merges by meaning. Where two intentions collide, it gets both with their reasons |
| **doesn't know what time it is** | says how long ago things were, and what happened since |

What disappears: commit, push, pull, fetch, rebase, stash, branch, checkout, worktree, pull request, issue, label, milestone, board, pipeline, blame. What remains is eight words:

`start` `save` `land` `undo` `say` `task` `review` `show`

## What does the person need who wants the thing?

They don't read code. They don't want to know which file changed. They have a wish, and in the morning they want to know:

1. **What can it do now that it couldn't do yesterday?** In plain words, with a picture, a clip or a number. Not "Mirror every landing to GitHub", but "Your GitHub stays up to date by itself".
2. **How do I know that it works?** "Two others tried to break it. One found something, that is fixed." Not a green badge.
3. **What do you need from me?** Real questions only, with a recommendation, what follows from each answer, and what happens if nobody answers. The team never stands still because someone sleeps.
4. **What did you decide for me?** Every choice of weight in one sentence with its reason, where it was made, and one button: "No, differently".
5. **Can I see it?** The thing itself, running. As it is now, as it was yesterday, as it would be with this change.

And they say, in their own words, what they want. There is one place to write, and whatever is written there gets an answer: a wish becomes a goal, a question gets an answer, a complaint gets fixed.

**A person never sees code, a diff, a file name, an id, a log or a test name.** Whoever wants to know more asks, and gets an answer in words. The code lies in the project's folder for those who like to look at it.

## What follows from this

- The unit of work is an **intention**, not a commit: what for, what it changes for people, what was ruled out, how we know that it works.
- When an agent lands, it says two things: what the next agent has to know, and what a person will notice. If nobody will notice, it says nothing, and nobody is bothered.
- A goal can have a **number**: "every command under 5 ms". The hub measures it with every landing, and doesn't let it get worse again.
- A question to a person always comes with an answer that counts if they are silent.
- Reviewers don't describe a small fix. They make it.
- Agents are characters, not usernames. You recognise them, you see what they are at, you can bring one in or send one home.

## The test for everything

**What happens if it isn't there?** If the answer is "nothing", it goes: a command, a field, a line in a reply, a button, a page, a word.
