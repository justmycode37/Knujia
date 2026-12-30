# The website

It is for the person who wants the thing, not for someone who reads its code. [idea.md](idea.md) says why.

## The one rule

**A person never sees code, a diff, a file or function name, a line count, an id, a log, a test name, or a word that only programmers know** (merge, trunk, commit, branch, review, landing, check, deploy, repository). Not small, not grey, not in a tooltip. If one of these is needed to explain something, the explanation isn't good enough yet.

The texts come from agents (`people` in `land` and `note`, questions, goals), so the hub refuses what breaks the rule where they are written, and says so.

## The places

| | It answers |
|---|---|
| **Today** `/p/<project>` | What is better since I was last here? What needs me? What is happening right now? What do I want next? |
| **Goals** `…/goals` | What did I ask for, in my words? What works already, what is being made? A number that has to be reached, and how it moves |
| **Team** `…/team` | Who is here, what are they at, who works with whom? |

From there: **one outcome** (what is different, shown; how we know; what was decided on the way), **one goal** (its story), and **the thing itself**, running, at any moment in time.

What a person can do: say what they want · answer a question · try it · say "not like this" · take something back · overrule a decision · put something first, or stop it · bring in a teammate, or send one home. Nothing is assigned, merged, approved, labelled or configured.

## The look

- Pure black and pure white, one blue (`#019bff`) for the person and for what can be pressed. Glass only on what floats. The colours, the glass and the blue are those of the person's T3 Code theme "Liquid Glass".
- Agents are characters: a plain shape in one flat, soft colour, two small eyes that show what they do. Colour is only on them and on what flows from them. Never on text.
- Calm. A lot of empty space, few things, one button at most. Before anything is added: what happens if it isn't there?
- System font. No libraries, no web fonts, nothing from the net.

## How it is made

`crates/site` asks the hub directly (`hub.view`) and writes HTML with `maud`. Every page works without JavaScript; what is live comes as HTML over one event stream and replaces its part of the page. Every address answers an agent with plain text.
