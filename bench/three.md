# Three programs of three companies

In the last of four rounds (and two rehearsals with an older version) Claude Code, Codex and Antigravity worked on one project at the same time, and all three wishes came true without a question to the person. Antigravity waited for exactly the two tasks it needed, and its page takes the prices from what the other two had just made (the percentages stand there as text). That is one round with the smallest models, not a proof that it always goes this way: before it, Antigravity never landed anything.

The project is an invented parcel shop, 49 files with tests, connected as a person does it. Each program got one wish in plain words and no word about Knujia. In the last two rounds the wishes were express parcels (Claude Code), customer cards (Codex) and a page that explains both (Antigravity), 15 seconds apart. After 50 seconds the person said to all: "we call the fast parcels Turbo".

| Last round | Claude Code 2.1.358, Haiku 5.5 | Codex 0.180 alpha, gpt-6-luna | Antigravity 1.6.7, Gemini Hydrogen low |
|---|---|---|---|
| Calls `start` by itself, works in its own directory | after 3 s | after 16 s | after 4 s |
| Landed | second try: it met Codex in one function and kept both | first try | first valid try, after two calls without all fields |
| Seconds, calls | 92, 51 | 62, 7 | 95, 34 (30 s of it waiting) |
| Tokens new / cached / out | 41,882 / 549,050 / 20,580 | 16,017 / 186,466 / 2,066 | 94,317 / 386,978 / 7,084 |

**What differs.** All three hear news while they work: Claude Code and Codex next to the result of a tool, Antigravity inside of it. Claude Code and Antigravity had the person's word within 4 seconds; Codex got it in the third round, renamed what Claude Code had landed, and not at all in the last, as somebody had answered by then. Codex makes few and long calls, so it hears least often; it looked around for 12 to 42 seconds before it called `start`, and until then nobody saw what it was on. Codex worked with the lines in AGENTS.md alone, when it had neither our hooks nor our tools. Antigravity stops to ask sooner than the others, and it ends at the first command it may not run. Each program needs one yes of the person before our tools or hooks count; here it was given for each run, and no settings were touched.

| What stopped them | Now |
|---|---|
| Antigravity asked the person for a tax rate and a discount that the other two were writing at that moment. When it looked for them first, it asked whether it should wait. | AGENTS.md says to look in `show`, and how to wait. Whoever stops in the middle hears who is on what. |
| The site said "Nothing new yet" after two wishes had come true. | AGENTS.md asks for the words for the person, and all who landed since gave them. |
| "fernpost/order.py: only postage is discounted" and "Knujia tests pass" stood above what was new. | A sentence about code, or without a number, is no proof. |
| Claude Code took "pat (a person)" for somebody else than its own person, and asked which of the two was right. | If there is only one, it is "your person". |
| `start` was called with a field that doesn't exist, `land` three times until all fields were there. | AGENTS.md names the field, and all that is missing is said at once. |

**Not solved.** The words for the person still have code in them ("a \"express\": true flag"). Wishes that somebody tells their own program are on Today when they come true, but never under Goals. Whoever begins after something was said to all doesn't hear it; on the site one agent gets it and sees to it.
