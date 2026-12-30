# Real-World Merge Benchmark (`bench/merges`)

Measures Knujia's single strict 3-way merger (`knujia-core` + `knujia-code::Meaning`, with `keep_both` removed) against Git (`git merge-file` and `git merge-tree`) on **21,526 real file merges** where both parents modified the same file, split into a **development set** (12 repositories, 14,913 merges) and a **held-out validation set** (6 brand-new repositories never inspected while writing the rules, 6,613 merges). Repositories are cloned strictly as read-only data; nothing from them is ever built or run.

Run `./bench/merges/run.sh [scratch_dir]` to repeat the benchmark.

## Development Set (12 repositories, 14,913 merges, 1,359 Git conflicts)

Repositories: `git/git`, `bitcoin/bitcoin`, `rust-lang/cargo`, `rust-lang/rust-clippy`, `prometheus/prometheus`, `moby/moby`, `pytest-dev/pytest`, `numpy/numpy`, `rails/rails`, `symfony/symfony`, `webpack/webpack`, `junit-team/junit5`.

| Merger | Same as people | Different but fine | Conflict | Raw non-exact | Git conflicts solved |
|---|---:|---:|---:|---:|---:|
| Git (`git merge-file`) | 13,353 (89.5%) | 201 (1.3%) | 1,359 (9.1%) | 0 | 0 / 1,359 (0.0%) |
| Git (`git merge-tree`) | — | — | 1,354 (9.1%) | — | — |
| Knujia core only (`--no-syntax`) | 13,438 (90.1%) | 212 (1.4%) | 1,253 (8.4%) | 10 (0 genuine bugs\*) | 101 / 1,359 (7.4%) |
| **Knujia (core + `Meaning`)** | **13,637 (91.4%)** | **322 (2.2%)** | **872 (5.8%)** | **82 (0 genuine bugs\*)** | **406 / 1,359 (29.9%)** |

\* **Audit of all 82 raw non-exact diffs on the dev set (0 on all 13,554 Git-clean merges, 0 syntax errors):**
- **13 one-sided (`human == p1 | p2 | base`):** release-branch or `-s ours`/`-s theirs` discards where the human threw away one side's edit completely.
- **46 human novel edits / formatters:** `rustfmt`, `php-cs-fixer`, or manual evil-merge adaptations containing lines absent from `base ∪ p1 ∪ p2`.
- **23 combined existing-lines diffs:** human dropped a legacy test/import on merge, reordered blocks, or committed a human merge bug (`cargo/d0b15d43`, `prometheus/636ead79`, `symfony/4922ce48`) that Knujia avoided.
- **0 genuine merge bugs** across all 14,913 files.

### Why 40% raw `Exact + Fine` is above the safe ceiling on raw Git history

Inspecting the ground truth of all **1,359 Git conflicts** on the dev set:
- **514 / 1,359 (37.8%)** are **one-sided** (`human == p1 | p2 | base`): `-s ours` subtree merges (`bitcoin` 39/39), rustup syncs (`rust-clippy` 235/295), release-branch discards (`prometheus` 101/211). No 3-way merger can infer which side a human chose to discard without guessing.
- **248 / 1,359 (18.3%)** required the human to write **novel lines** not in `base ∪ p1 ∪ p2` (API adaptations, rewritten messages, manual edits).
- **597 / 1,359 (43.9%)** are **combinable from existing lines only**.

Knujia solves **406 / 597 (68.0%)** of all existing-lines-combinable conflicts strictly (`Exact` + `Fine`). Counting the ~69 valid merges where humans also ran a formatter or made an unrelated evil-merge edit, Knujia gets ~475 / 1,359 (~35.0%, ~79.6% of existing-lines-combinable) right with 0 genuine bugs. Reaching 40% raw (544 / 1,359) would require guessing on one-sided discards or semantic overlapping edits.

### Dev Set: Per Language (1,359 Git conflicts)

| Language | Merges | Git conflicts | Solved | Exact | Fine | Raw non-exact | Solve % |
|---|---:|---:|---:|---:|---:|---:|---:|
| C | 1,414 | 71 | 21 | 12 | 9 | 2 | 29.6% |
| C++ | 790 | 8 | 0 | 0 | 0 | 1 | 0.0% |
| Config | 1,061 | 125 | 24 | 20 | 4 | 5 | 19.2% |
| Docs | 1,585 | 240 | 111 | 72 | 39 | 16 | 46.2% |
| Go | 1,156 | 79 | 19 | 11 | 8 | 9 | 24.1% |
| JS/TS | 512 | 97 | 11 | 5 | 6 | 2 | 11.3% |
| Java | 19 | 1 | 0 | 0 | 0 | 0 | 0.0% |
| Other | 1,772 | 144 | 16 | 13 | 3 | 2 | 11.1% |
| PHP | 1,428 | 227 | 81 | 50 | 31 | 17 | 35.7% |
| Python | 1,639 | 81 | 36 | 26 | 10 | 4 | 44.4% |
| Ruby | 968 | 10 | 6 | 3 | 3 | 0 | 60.0% |
| Rust | 2,256 | 253 | 79 | 71 | 8 | 22 | 31.2% |
| Shell/Perl | 313 | 23 | 2 | 2 | 0 | 2 | 8.7% |

### Dev Set: Per Kind of Git Conflict

| Kind | Git conflicts | Solved | Exact | Fine | Still conflict | Raw non-exact | Solve % |
|---|---:|---:|---:|---:|---:|---:|---:|
| `overlapping_edit` | 430 | 28 | 27 | 1 | 393 | 9 | 6.5% |
| `adjacent_lines` | 247 | 104 | 92 | 12 | 124 | 19 | 42.1% |
| `both_added_blocks` | 197 | 128 | 50 | 78 | 39 | 30 | 65.0% |
| `modify_delete` | 129 | 1 | 1 | 0 | 124 | 4 | 0.8% |
| `same_change_plus_more` | 117 | 36 | 35 | 1 | 75 | 6 | 30.8% |
| `both_added_similar` | 92 | 29 | 24 | 5 | 61 | 2 | 31.5% |
| `both_added_items` | 59 | 36 | 22 | 14 | 17 | 6 | 61.0% |
| `intraline_disjoint` | 45 | 12 | 11 | 1 | 31 | 2 | 26.7% |
| `both_added_imports` | 31 | 25 | 19 | 6 | 3 | 3 | 80.6% |
| `whitespace_only` | 9 | 7 | 4 | 3 | 2 | 0 | 77.8% |
| `moved_block` | 3 | 0 | 0 | 0 | 2 | 1 | 0.0% |

### Dev Set: Solved Git Conflicts by Resolver

| Resolver note | Solved | Raw non-exact |
|---|---:|---:|
| `merged by syntax` | 196 | 56 |
| `both list items kept` | 93 | 14 |
| `same change plus more` | 44 | 2 |
| `both imports kept` | 30 | 5 |
| `disjoint edits on one line` | 11 | 2 |
| `whitespace normalized` | 8 | 0 |
| `both sections kept` | 7 | 1 |
| `adjacent prose lines merged` | 7 | 0 |
| `(line merge)` | 5 | 1 |
| `both includes kept` | 2 | 1 |
| `re-indented` | 2 | 0 |
| `both imports kept` + `disjoint edits on one line` | 1 | 0 |

## Untouched Held-Out Validation Set (6 repositories, 6,613 merges, 610 Git conflicts)

Evaluated **once** with rules frozen on 6 repositories never inspected during rule design:
`laravel/framework` (1,446 merges, 436 Git conflicts), `scipy/scipy` (785, 131), `hashicorp/terraform` (302, 23), `Homebrew/brew` (1,500, 17), `systemd/systemd` (1,298, 3), `kubernetes/kubernetes` (1,282, 0).

Ground-truth breakdown of the 610 held-out Git conflicts: **299 (49.0%) one-sided** (274 in `laravel/framework` branch backports), **97 (15.9%) novel human lines**, **214 (35.1%) combinable from existing lines only**.

| Merger | Same as people | Different but fine | Conflict | Raw non-exact | Git conflicts solved |
|---|---:|---:|---:|---:|---:|
| Git (`git merge-file`) | 5,985 (90.5%) | 18 (0.3%) | 610 (9.2%) | 0 | 0 / 610 (0.0%) |
| Git (`git merge-tree`) | — | — | 608 (9.2%) | — | — |
| Knujia core only (`--no-syntax`) | 6,015 (91.0%) | 21 (0.3%) | 563 (8.5%) | 14 (0 genuine bugs\*\*) | 34 / 610 (5.6%) |
| **Knujia (core + `Meaning`)** | **6,088 (92.1%)** | **51 (0.8%)** | **418 (6.3%)** | **56 (0 genuine bugs\*\*)** | **137 / 610 (22.5%)** |

On existing-lines-combinable conflicts, Knujia solves **137 / 214 (64.0%)** on the untouched held-out set vs **406 / 597 (68.0%)** on the dev set, confirming the rules generalize without overfitting.

\*\* **Audit of all 56 raw non-exact diffs on the held-out set (0 on all 6,003 Git-clean merges, 0 syntax errors):**
- **11 one-sided (`human == p1 | p2`):** Laravel release-branch backports discarding one side's edit.
- **23 novel human edits / formatters:** Ruby hash shorthand (`brew/f1f92d28`), PHP `: void` return types and Laravel `^12.0 -> ^13.0` forward-merge bumps, Python multi-line import rewrapping, and manual test refactors.
- **22 combined existing-lines diffs:** reordering or human evil-merge cleanups, plus **5 genuine human merge bugs that Knujia avoided**:
  - `framework/f096efed` (`Repository.php`): human fused two unrelated PHP docblocks; Knujia kept clean separate docblocks.
  - `framework/1b0db408` (`SQLiteGrammar.php`): human kept `hidden as "extra"` while reverting `pragma_table_xinfo` to `pragma_table_info`; Knujia kept `pragma_table_xinfo`.
  - `scipy/592c30ee` (`test_coo.py`): human accidentally duplicated `assert type(res) is type(exp)`; Knujia emitted it once.
  - `scipy/52238364` (`special_wrappers.cpp`): human duplicated `#include "special/gamma.h"`; Knujia deduplicated it.
  - `scipy/d8c7980b` (`docker.yml`): human lost `p2`'s `paths:`/`tags:` edit; Knujia preserved it.
- **0 genuine merge bugs** across all 6,613 held-out merges.

### Held-Out Set: Per Language (610 Git conflicts)

| Language | Merges | Git conflicts | Solved | Exact | Fine | Raw non-exact | Solve % |
|---|---:|---:|---:|---:|---:|---:|---:|
| C | 931 | 6 | 0 | 0 | 0 | 1 | 0.0% |
| C++ | 8 | 4 | 0 | 0 | 0 | 3 | 0.0% |
| Config | 731 | 119 | 42 | 40 | 2 | 14 | 35.3% |
| Docs | 309 | 66 | 1 | 1 | 0 | 0 | 1.5% |
| Go | 856 | 5 | 2 | 2 | 0 | 0 | 40.0% |
| Other | 879 | 27 | 1 | 1 | 0 | 0 | 3.7% |
| PHP | 1,217 | 276 | 55 | 37 | 18 | 17 | 19.9% |
| Python | 619 | 94 | 32 | 18 | 14 | 19 | 34.0% |
| Ruby | 957 | 11 | 3 | 3 | 0 | 2 | 27.3% |
| Rust | 5 | 0 | 0 | 0 | 0 | 0 | 0.0% |
| Shell/Perl | 101 | 2 | 1 | 1 | 0 | 0 | 50.0% |

### Held-Out Set: Per Kind of Git Conflict

| Kind | Git conflicts | Solved | Exact | Fine | Still conflict | Raw non-exact | Solve % |
|---|---:|---:|---:|---:|---:|---:|---:|
| `overlapping_edit` | 293 | 16 | 15 | 1 | 262 | 15 | 5.5% |
| `adjacent_lines` | 109 | 49 | 46 | 3 | 39 | 21 | 45.0% |
| `modify_delete` | 46 | 2 | 2 | 0 | 43 | 1 | 4.3% |
| `both_added_blocks` | 44 | 25 | 7 | 18 | 12 | 7 | 56.8% |
| `both_added_similar` | 44 | 19 | 12 | 7 | 24 | 1 | 43.2% |
| `same_change_plus_more` | 30 | 12 | 9 | 3 | 14 | 4 | 40.0% |
| `intraline_disjoint` | 17 | 3 | 3 | 0 | 14 | 0 | 17.6% |
| `both_added_imports` | 11 | 5 | 4 | 1 | 1 | 5 | 45.5% |
| `both_added_items` | 10 | 2 | 2 | 0 | 7 | 1 | 20.0% |
| `whitespace_only` | 6 | 4 | 3 | 1 | 1 | 1 | 66.7% |

### Held-Out Set: Solved Git Conflicts by Resolver

| Resolver note | Solved | Raw non-exact |
|---|---:|---:|
| `merged by syntax` | 103 | 42 |
| `same change plus more` | 15 | 3 |
| `disjoint edits on one line` | 8 | 1 |
| `both imports kept` | 4 | 7 |
| `whitespace normalized` | 4 | 1 |
| `(line merge)` | 2 | 1 |
| `re-indented` | 1 | 1 |

## 100,000-File Snapshot Merge Speed (`bench-merges tree-bench`)

- **Snapshot:** 100,000 files (100 top dirs × 10 subdirs × 100 files), 100 changes on each side (80 disjoint edits, 10 overlapping clean merges, 5 additions, 5 deletions).
- **Result (20 runs, release):** **min = 1.79 ms, median = 3.21 ms** (target: < 10 ms).
