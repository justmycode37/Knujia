# Looking things up

Ten questions that `opus-show` really had while it built `show`, on Knujia itself (260 files, 36 changes). With `show`: what comes back. Without: `grep -rn` for the name, then reading the file it is in, as agents do. Tokens are characters divided by four.

| Question | `show …` | Tokens | Without | Calls without |
|---|---|---:|---:|---:|
| Whose workspace does a directory follow? | `current` | 351 | 7,812 | 2 |
| What does Reply do with long texts? | `render` | 443 | 2,343 | 2 |
| What do I get from outline()? | `Symbol` | 210 | 4,167 | 3 |
| Who finds renames, and how do I call it? | `renames` | 1,320 | 24,075 | 2 |
| What is in paths.rs? | `crates/core/src/paths.rs` | 710 | 3,028 | 1 |
| What does the hub do every few seconds? | `Project::tick` | 404 | 3,513 | 3 |
| Why are promises gone? | `why are promises gone` | 469 | 7,600 | 2 |
| Who else calls add_change? | `add_change` | 711 | 4,441 | 2 |
| How are edits kept when an answer gets lost? | `where edits go when an answer gets lost` | 508 | 4,141 | 2 |
| What does Pattern cover? | `Pattern::covers` | 421 | 3,067 | 2 |
| **All of them** | 10 calls | **5,550** | **64,190** | 21 |

The answers with `show` also say why it is that way, and who is changing it. Grep doesn't.

## In a big project

`cargo test --release -p knujia-hub --test numbers -- --ignored --nocapture lookups`: 100,000 small files, 100,000 changes, on an M-series laptop with 10 cores and a load of 45, median of 21:

| | |
|---|---:|
| the project at a glance | 0.1 ms |
| a function, with its users and reasons | 7.6 ms |
| a word, a question, text in quotes | 2.6 to 8.5 ms |
| a file, a directory | 0.1 to 2.1 ms |
| nothing found, with what is near | 0.4 ms |
| making the index, once, in the background | 64 s |

The index has 28 MB, the project 79 MB. With 110,000 files of real code (1.4 GB, the Rust crates of this laptop five times) it has 92 MB, a search takes 3 to 26 ms of processor time, and a function that half of the crates use 70 ms, spread over the cores: reading a file closely takes 3 ms.

Tried and left out: trigrams (three times the size, for parts of words that nobody asks for), and scanning all files (seconds). [speed.md](speed.md) has newer numbers for what `show` costs.
