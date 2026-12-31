//! Runs a line of shell behind the wall of a check, in a directory with copies of some files. Our own
//! tests skip the wall when they run as a check, so whoever changes it tries them this way. What they
//! need from here has to be on the PATH, everything else in a home is closed:
//!
//! `PATH=$PWD/target/debug:$PWD/crates/hub/tests/it:$PATH target/debug/examples/wall "./it-* crew::" target/debug/build/knujia-hub/…/out/it-…`

use knujia_checks::{Slots, Stop, run};
use knujia_core::objects::{EMPTY_TREE, MemoryStore};
use knujia_core::policy::Check;

fn main() -> knujia_core::Result<()> {
    let mut words = std::env::args().skip(1);
    let line = words.next().unwrap_or_default();
    let dir = tempfile::tempdir()?;
    let slots = Slots::new(dir.path(), 1, &std::env::home_dir().unwrap_or_default(), &[])?;
    slots.keep_free(0);
    let slot = slots.take(&MemoryStore::default(), *EMPTY_TREE, |_| false, &Stop::default())?;
    for file in words.map(std::path::PathBuf::from) {
        std::fs::copy(&file, slot.files().join(file.file_name().unwrap_or_default()))?;
    }
    // As gently as the hub's own check: others work here too. Only what fails is shown.
    let line = format!("export RUST_TEST_THREADS=4; renice 19 $$ > /dev/null; ({line}) 2>&1; echo \"exit code $?\"; exit 9");
    let outcome = run(&slot, &Check { timeout_s: 3000, ..Check::new("line", &line) }, &Stop::default());
    println!("{}\n{:.0} s", outcome.output, outcome.seconds);
    Ok(())
}
