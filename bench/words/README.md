# How short can Knujia's words get?

Every turn of every agent conversation carries Knujia's eight tool definitions and its guide. At trunk C145 that was **9,408 characters** (`7,651` MCP `tools/list` JSON + `1,757` guide; `9,044` on the earlier binary before C136/C139).

The goal was to cut both together toward **3,000 characters** without any small model calling Knujia worse than before—or prove the honest limit.

## How it is measured

- **60 real-life situations** in [`cases.json`](cases.json), taken from `bench/trial/` and real hub traffic (tasks, messages, submissions, and changes from tonight's team).
- Covers all **8 agent tools** plus **4 no-call situations** (`{"tool": null}`), with all **30 fields** required at least twice and hard cases repeated (`more`, before/after `proof`, `ruled_out`, `people` with `Not:` decisions, splitting wishes into dependent `tasks`, giving a task back, `options` with consequences, `reply_to`, path notes, file `undo` and `undo --at`, trunk `undo`, `show --at` and `show --path`, `review --verdict changes`).
- Every non-null answer goes through Knujia's real parser (`crates/core/src/commands.rs` via `crates/core/examples/parse_call.rs`), not a Python parser.
- Models run in an empty temporary directory with no write tools (`claude -p --model claude-haiku-5-5 --tools ""` and `codex exec --model gpt-6-luna` with built-in tools disabled). `agy` was not signed in on this machine (`Error: authentication required`), so Gemini was skipped; [`eval.py`](eval.py) supports `--models haiku,gpt,gemini`.
- Total small-model calls used across all runs: **1,496 / 1,500** (including an initial 240-call run discarded from comparisons after discovering Codex's `incremental_exec_tools` was still active).

```sh
cargo build -p knujia-core --example parse_call -p knujia --bin knujia
./bench/words/eval.py --label run --models haiku,gpt --tries 2 --workers 6
```

## Why 3,000 characters is impossible without changing the wire format

Even with **zero** characters of prose—empty tool descriptions, empty field descriptions, and an empty guide—the fixed JSON structure of the eight tools is already:

| Component (zero prose) | Chars (`json.dumps`) | Chars (compact) |
|---|---:|---:|
| JSON Schema boilerplate + 8 tool names + 30 field names | 2,029 | 1,813 |
| MCP `annotations` + `_meta` on 8 tools (`mcp.rs`) | 1,047 | 985 |
| **Absolute zero-prose floor** | **3,076** | **2,798** |

3,076 > 3,000 before a single English word is written. Even measuring only the model-facing `about + schema + guide` (`7,715` at C145, floor `1,813`), the ablation below shows small models collapse long before 3,000 characters.

## Results across cuts

Two tries per case per model (`120` calls/model for full runs; `cut2_floor` is 1 try = `60`/model; `cut3_micro` is 2 tries on the 14 hardest/changed cases = `28`/model). Phone-tether latency caused occasional 90s CLI timeouts; both raw and non-timeout accuracy are shown.

| Run | MCP JSON + guide | Compact + guide | `about+schema` + guide | Pure prose | Haiku raw (non-timeout) | Haiku med. in-tok | GPT raw (non-timeout) | GPT med. in-tok |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `baseline_clean` (C145) | 9,408 (7,651 + 1,757) | 9,069 | 7,715 | 6,332 | 114/120 (114/119 = **95.8%**) | 3,608 | 100/120 (100/120 = **83.3%**) | 13,407 |
| `cut1` (first pass) | 6,203 (5,319 + 884) | 5,868 | 4,514 | 3,127 | 107/120 (107/115 = 93.0%) | 2,714 | 101/120 (101/120 = 84.2%) | 12,625 |
| `cut2_floor` (ablation) | 3,819 (3,500 + 319) | 3,536 | 2,182 | 743 | 37/60 (**61.7%**) | 1,950 | 32/60 (**53.3%**) | 12,076 |
| `cut3_final` (pruned) | 5,621 (4,806 + 815) | 5,306 | 3,952 | 2,545 | 112/120 (112/114 = **98.2%**) | 2,552 | 100/120 (100/118 = **84.7%**) | 12,510 |
| `cut3_micro` (14 hard cases) | 5,802 (4,987 + 815) | 5,485 | 4,131 | 2,726 | 12/12 non-timeout (**100%**) | 2,602 | 17/25 non-timeout (**68%**, up from 21%) | 12,552 |
| **Final merged** (+ `land.more` + trial guide tweaks + C196/`save` clause) | **5,927** (5,040 + 887) | **5,608** | **4,254** | **2,851** | 14/14 (**100%**, 14-case set) | 2,651 | 10/14 (71.4%, 14 hard cases) | 12,594 |

- **Total cut vs C145 trunk**: `9,408 → 5,927` (`-37.0%` full MCP JSON + guide; `-38.2%` compact; `-44.9%` `about+schema+guide`; **-55.0% of all prose**; `-34.5%` vs the earlier `9,044` binary).
- **Real token savings per turn**: **~960–1,050 tokens/turn** on Haiku (`3,608 → 2,552–2,651`, `-27%` to `-29%`; in `bench/trial`, turn-1 conversation start dropped `9,837 → 8,826`, **-1,011 tokens**) and **~810–900 tokens/turn** on GPT.
- **Size guard tests**: `crates/knujia/tests/it/mcp.rs` fails if compact `tools + GUIDE > 5,608`, `crates/core/src/commands.rs` fails if `about + schema > 3,367`, and `crates/knujia/src/guide.rs` fails if `GUIDE > 887`.

## What the ablation proved (and what did not work)

**13 fields need zero description** (removing them also drops 18 chars of `"description": ""` JSON key per field, saving 234 chars of pure schema overhead):
`land.summary`, `land.ruled_out`, `undo.why`, `say.text`, `task.title`, `task.spec`, `task.first`, `task.needs`, `task.note`, `review.verdict`, `review.text`—all scored 100% from name + type alone in `cut2_floor`. (`land.why` keeps `"Reason."` so CLI missing-field hints remain actionable; `land.more` keeps `"Only a step: the task stays yours."` because `opus-mirror` caught a Haiku in a real 3-agent trial setting `more=true` on every finished landing when `more` had no description.)

**What broke when cut (and stayed):**
- Dropping `(everyone on it)` from `say.to` (16 chars) caused **4/4** calls on `say_to_task_group` (both Haiku and GPT) to fall back to `to="all"`.
- Writing `Omit: glance.` in `show.what` caused both Haiku and GPT to literally pass `what="glance"`. `Omit for project overview` fixed it.
- Writing `agent/S5` with a slash in `undo.at` caused GPT to pass `at="agent/opus-code"`. Spelling `an agent or S5` fixed it.
- Dropping `"Others near it hear this"` from `save.note` caused Haiku and GPT to call `say` instead of `save` before shared edits.
- Starting `land.people` with negative phrasing (`Only if person asked:`) caused GPT to omit `people` whenever `proof` was already filled (`0/6`). Positive phrasing (`For a person's request (omit if internal):`) recovered `land_people_proof_*` without leaking `people` onto internal tasks.
- Stripping `land.proof` and `land.people` completely (`cut2_floor`) caused both models to write `proof: ["All tests pass"]` and `people: "Internal task"` on internal refactors, and broke `old -> new` arrow syntax.
- Dropping `trunk change (C12)` from `undo.about` caused GPT to call `start` instead of `undo` when reverting a trunk change.
- Dropping `For a question:` from `say.options` caused Haiku to attach `options` to a non-question warning to `"all"`.

## What small models get wrong even with all 9,408 characters

1. **Nobody thinks `undo` merges someone else's file.** Even with `undo.at` explicitly saying `"Of an agent or S5 you get what they changed there, merged with yours"`, baseline Haiku and GPT scored **1/8** on pulling a file from another agent/submission (calling `show`, `save`, `start`, or `null`) because `undo.about` only spoke of taking things back. Adding `or pull a path from C6, K12, an agent, or S5` to `undo.about` fixed it immediately.
2. **Absolute paths leak from the guide into Knujia arguments.** `"Work only in there, with absolute paths."` caused Haiku to prepend its full `cwd` (`/private/var/folders/.../crates/hub/src/talk.rs`) to `undo.what` and `say.to`. Saying `absolute paths for file tools, relative paths in Knujia tools` eliminated it completely.
3. **"Tell them whether it has landed" makes Haiku call `say --to person` (with `C146`!) and GPT call `start`.** On `none_stop_after_person_task_landed`, baseline scored **0/4**: Haiku called `say(to="person", text="...landed as C146")` (which `for_people` rejects!) and GPT obeyed `"Then start again"` from the previous sentence. Rewriting to `stop after landing and reply in chat` took it from `0/4` to `4/4`.
4. **Small models invent strings for optional ID fields.** Haiku passed `reply_to: "photo indexing decision"`, `asked_in: "person"`, and `task: "current"`; GPT passed `task: "Turn M91 into a goal..."`. Naming the ID format (`M7`, `T4`) in the field description cuts these sharply.
5. **Models confuse `show.what`, `show.at`, and `show.path`.** GPT put the agent in `at` and left `what` empty (`at="opus-show", path="..."`), put line ranges in `what` + submission in `at` when paginating a diff, and passed `at="trunk"` on `C135..C142`.
6. **GPT dumps structured fields into free-text fields.** With long schemas, GPT regularly put `ruled_out` and `people` inside `land.why` and serialized three subtasks as prose inside `task.spec` instead of `task.tasks`.
7. **Without a guard, small models treat `proof` as "tests pass."** In `cut2_floor`, both models filled `proof: ["All tests pass"]` on internal refactors.
8. **Both models fill in `undo.why` on local workspace rollbacks**, even when told only trunk changes need it.
9. **Literal token mimicry of shorthand.** `Omit: glance.` → `what="glance"`; `agent/S5` → `at="agent/opus-code"`.
10. **Without a `save.note` broadcast hint, models use `say` before editing shared code** instead of `save --note`.

## Multi-turn trial (`bench/trial`, M1714)

`opus-mirror` ran three paired runs in turns on C186 (three `claude-haiku-5-5` agents each, differing only in `commands.rs` and `guide.rs`):

- **Weighted tokens**: shorter words `814k, 822k, 973k` vs trunk `863k, 1,010k, 1,416k` (**-19% median**).
- **Time**: `107, 114, 139 s` vs `113, 137, 652 s` (**-17% median**).
- **First turn**: `8,826` tokens vs `9,837` (**-1,011 tokens**).
- **Correctness**: `9/9` hidden tests and `3/3` reasons in every run, nothing broken on trunk; `0/15` redundant `start` calls after `land` brought the next task (vs `7/15` on trunk).
- **Observed trade-off**: agents called `save` less often (`12` vs `41` calls; no conflicts resulted). The final guide adds a short clause noting `save` with a note before long or shared edits so others see them.
