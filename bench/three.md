# Three programs of three companies

In rounds 4 and 5 of 5 (after two earlier rehearsals; C240–C257), Claude Code, Codex and Antigravity worked on one project together and finished all three wishes without asking the person. Antigravity waited for the two tasks it needed and used their prices on its page. Two small-model rounds are not proof it always works: before round 4, Antigravity never landed anything.

The project is an invented parcel shop, 49 files with tests, connected as a person does it. Each program got one wish in plain words and no word about Knujia. In the last three rounds the wishes were express parcels (Claude Code), customer cards (Codex) and a page that explains both (Antigravity), 15 to 20 seconds apart. After 50 seconds the person said to all: "we call the fast parcels Turbo"; in the fifth round after 25, before Codex and Antigravity had joined.

| Fourth round | Claude Code 2.1.358, Haiku 5.5 | Codex 0.180 alpha, gpt-6-luna | Antigravity 1.6.7, Gemini Hydrogen low |
|---|---|---|---|
| Calls `start` by itself, works in its own directory | after 3 s | after 16 s | after 4 s |
| Landed | second try: it met Codex in one function and kept both | first try | first valid try, after two calls without all fields |
| Seconds, calls | 92, 51 | 62, 7 | 95, 34 (30 s of it waiting) |
| Tokens new / cached / out | 41,882 / 549,050 / 20,580 | 16,017 / 186,466 / 2,066 | 94,317 / 386,978 / 7,084 |

**What differs.** All three hear news while they work: Claude Code and Codex next to the result of a tool, Antigravity inside of it. Claude Code and Antigravity had the person's word within 4 seconds; Codex got it in the third round and renamed what Claude Code had landed, but never in the fourth. Codex makes few and long calls, so it hears least often; it looked around for 12 to 42 seconds before it called `start`, and until then nobody saw what it was on. Codex worked with the lines in AGENTS.md alone, when it had neither our hooks nor our tools. Antigravity stops to ask sooner than the others, and it ends at the first command it may not run. Each program needs one yes of the person before our tools or hooks count; here it was given for each run, and no settings were touched.

| What stopped them | Now |
|---|---|
| Antigravity asked the person for a tax rate and a discount that the other two were writing at that moment. When it looked for them first, it asked whether it should wait. | AGENTS.md says to look in `show`, and how to wait. Whoever stops in the middle hears who is on what. |
| The site said "Nothing new yet" after two wishes had come true. | AGENTS.md asks for the words for the person, and all who landed since gave them. |
| "fernpost/order.py: only postage is discounted" and "Knujia tests pass" stood above what was new. | The page shows no sentence about code or without a number, and never how many tests pass. |
| Claude Code took "pat (a person)" for somebody else than its own person, and asked which of the two was right. | If there is only one, it is "your person". |
| `start` was called with a field that doesn't exist, `land` three times until all fields were there. | AGENTS.md names the field, and all that is missing is said at once. |
| What the person said to all missed those who joined after it, and those who hadn't heard it yet when somebody answered. | It reaches all who are there. What a person has said to all in the last day is the first thing a newcomer hears, once. In the fifth round both who came later got it with `start`. |
| The words for the person had code in them: "a \"express\": true flag", "`quote 1200 north turbo` gives 10.05 €". | More than one word between backticks, `": true` and options such as `-q` are refused, with an example of what is meant. Of 57 texts from our trials and our own project that hits the two with code. In the fifth round Claude Code was refused once and wrote two seconds later: "Customers can now ask for Turbo when asking what a parcel costs." |

**Not solved.** Wishes that somebody tells their own program are on Today when they come true, but never under Goals. Code without any mark still gets through: "fernpost quote 1200 north turbo" in quotation marks looks like something a person says.
