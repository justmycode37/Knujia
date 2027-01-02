//! Nothing that an agent or a folder sends has a secret in it. Everything of theirs goes through here right
//! before it leaves: files, what somebody says, why something lands, and what proves it.

use crate::keeper::folders;
use crate::project_of;
use knujia_core::leaks::{Leaks, Value};
use knujia_core::{Error, Result, err};
use knujia_folder::secrets;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The home of the process that looks after all folders on this computer. Only that one can go to those of other
/// projects without a question to the person, and all files go through it.
pub static ALL: OnceLock<PathBuf> = OnceLock::new();

/// What has to stay here, for somebody who works in `dir`. It is read every time: these are a few small files.
pub fn leaks(dir: Option<&Path>) -> Result<Leaks> {
    leaks_with_home(dir, ALL.get().map(PathBuf::as_path))
}

fn leaks_with_home(dir: Option<&Path>, home: Option<&Path>) -> Result<Leaks> {
    let own: BTreeSet<&Path> = dir.into_iter().chain(dir.and_then(project_of)).collect();
    let mut leaks = Leaks::default();
    for dir in &own {
        secrets(dir)?.iter().for_each(|(path, text)| leaks.add(path, text));
    }
    for (dir, _) in home.map(folders).unwrap_or_default() {
        if !own.contains(&*dir) {
            // What is wrong in another project is said there.
            secrets(&dir).unwrap_or_default().iter().for_each(|(path, text)| leaks.add(&dir.join(path).display().to_string(), text));
        }
    }
    Ok(leaks)
}

/// `what` has a secret in it.
pub fn gives_away(what: &str, value: &Value) -> Error {
    let Value { path, name } = value;
    let Some(name) = name else {
        return err!("gives_away", "{what} has a part of {path} in it, and that never leaves this computer.").next(format!("Name the file instead of what is in it: {path}."));
    };
    err!("gives_away", "{what} has the value of {name} in it, and that never leaves this computer.")
        .next(format!("Write {name} instead. Code reads it from the environment, and {path} has it in every directory."))
        .next(format!("If everybody may read it, write \"# public: {name}=value\" into {path} as a line of its own, with the value itself for \"value\"."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Config;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::time::{Duration, Instant};

    /// Deterministic high-entropy secret without `+`/`/` so it stays one whole token.
    fn secret_value(mut state: u64) -> String {
        let mut letter = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            b"ABCDEFGHijklmnopqrSTUVWXyz0123456789abcdefghIJKLMNOPQRstuvwxYZ90"[(state >> 58) as usize] as char
        };
        let mut out = String::from("sk");
        for _ in 0..38 {
            out.push(letter());
        }
        out
    }

    fn write_sealed(dir: &Path, paths: &[&str]) {
        let desk = dir.join(".knujia/desk");
        fs::create_dir_all(&desk).unwrap();
        let content: String = paths.iter().map(|path| format!("- - {path}\n")).collect();
        fs::write(desk.join("sealed"), content).unwrap();
    }

    fn register_project(home: &Path, id: &str, dir: &Path) {
        Config { hub: "http://127.0.0.1:7420".into(), project: id.into(), agent: None, token: None }.write(dir).unwrap();
        let places = home.join("places");
        fs::create_dir_all(&places).unwrap();
        fs::write(places.join(id), serde_json::to_vec(dir).unwrap()).unwrap();
    }

    fn make_env(seed_base: u64, count: usize) -> (String, Vec<String>) {
        let mut text = String::new();
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            let val = secret_value(seed_base + i as u64 + 1);
            text.push_str(&format!("SECRET_{i}={val}\n"));
            values.push(val);
        }
        (text, values)
    }

    fn found_in(leaks: &Leaks, secret: &str) -> Option<(String, Option<String>)> {
        leaks.find(secret.as_bytes()).next().map(|(v, ..)| (v.path.clone(), v.name.clone()))
    }

    #[test]
    fn editing_a_secret_in_own_or_other_project_is_detected_immediately() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        let agent = own_proj.join(".knujia/agents/ann");
        fs::create_dir_all(&agent).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let (s1, s2, s3, s4) = (secret_value(10), secret_value(20), secret_value(30), secret_value(40));
        assert_eq!(s1.len(), s2.len());
        assert_eq!(s3.len(), s4.len());

        write_sealed(&agent, &[".env"]);
        fs::write(agent.join(".env"), format!("OWN_KEY={s1}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("OTHER_KEY={s3}\n")).unwrap();

        let first = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert_eq!(found_in(&first, &s1), Some((".env".into(), Some("OWN_KEY".into()))));
        assert_eq!(found_in(&first, &s3), Some((other_proj.join(".env").display().to_string(), Some("OTHER_KEY".into()))));
        assert_eq!(found_in(&first, &s2), None);

        // Same-length in-place overwrite in own dir (zero stale window, even within same tick).
        fs::write(agent.join(".env"), format!("OWN_KEY={s2}\n")).unwrap();
        let second = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert_eq!(found_in(&second, &s2), Some((".env".into(), Some("OWN_KEY".into()))));
        assert_eq!(found_in(&second, &s1), None);

        // Same-length in-place overwrite in another project (zero stale window).
        fs::write(other_proj.join(".env"), format!("OTHER_KEY={s4}\n")).unwrap();
        let third = leaks_with_home(Some(&agent), Some(&home)).unwrap();
        assert_eq!(found_in(&third, &s4), Some((other_proj.join(".env").display().to_string(), Some("OTHER_KEY".into()))));
        assert_eq!(found_in(&third, &s3), None);
    }

    #[test]
    fn adding_secret_to_sealed_and_adding_or_removing_projects_is_detected_immediately() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let extra_proj = root.path().join("extra");
        fs::create_dir_all(&own_proj).unwrap();
        fs::create_dir_all(&extra_proj).unwrap();
        register_project(&home, "own", &own_proj);

        let (s1, s2, s3) = (secret_value(100), secret_value(200), secret_value(300));
        write_sealed(&own_proj, &[".env"]);
        fs::write(own_proj.join(".env"), format!("A={s1}\n")).unwrap();
        fs::write(own_proj.join(".env.local"), format!("B={s2}\n")).unwrap();

        let l1 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l1, &s1).is_some());
        assert!(found_in(&l1, &s2).is_none());

        // Adding a new secret file to `.knujia/desk/sealed` is detected immediately.
        write_sealed(&own_proj, &[".env", ".env.local"]);
        let l2 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l2, &s2), Some((".env.local".into(), Some("B".into()))));

        // Adding a project in `places/` is detected immediately.
        write_sealed(&extra_proj, &[".env"]);
        fs::write(extra_proj.join(".env"), format!("C={s3}\n")).unwrap();
        register_project(&home, "extra", &extra_proj);
        let l3 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l3, &s3), Some((extra_proj.join(".env").display().to_string(), Some("C".into()))));

        // Removing the project from `places/` is detected immediately.
        fs::remove_file(home.join("places/extra")).unwrap();
        let l4 = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&l4, &s3).is_none());
    }

    #[test]
    fn atomic_replacement_deletion_and_recreation_of_secret_file_are_detected_immediately() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let proj = root.path().join("proj");
        fs::create_dir_all(&proj).unwrap();
        register_project(&home, "proj", &proj);

        let (s1, s2, s3) = (secret_value(400), secret_value(500), secret_value(600));
        assert_eq!(s1.len(), s2.len());
        write_sealed(&proj, &[".env", "missing.env"]);
        fs::write(proj.join(".env"), format!("K={s1}\n")).unwrap();
        let ino1 = fs::symlink_metadata(proj.join(".env")).unwrap().ino();

        let l1 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l1, &s1).is_some());
        assert!(found_in(&l1, &s3).is_none());

        // Atomic replacement (same byte length, new inode via rename).
        let tmp = proj.join(".env.tmp");
        fs::write(&tmp, format!("K={s2}\n")).unwrap();
        fs::rename(&tmp, proj.join(".env")).unwrap();
        let ino2 = fs::symlink_metadata(proj.join(".env")).unwrap().ino();
        assert_ne!(ino1, ino2);
        let l2 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l2, &s2).is_some());
        assert!(found_in(&l2, &s1).is_none());

        // Deletion of `.env`.
        fs::remove_file(proj.join(".env")).unwrap();
        let l3 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l3, &s2).is_none());

        // Previously missing file listed in `sealed` now created on disk without touching `sealed`.
        fs::write(proj.join("missing.env"), format!("M={s3}\n")).unwrap();
        let l4 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l4, &s3), Some(("missing.env".into(), Some("M".into()))));
    }

    #[test]
    fn errors_in_own_dir_propagate_while_broken_other_project_is_skipped() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        fs::create_dir_all(&own_proj).unwrap();
        fs::create_dir_all(&other_proj).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let (s_own, s_other) = (secret_value(700), secret_value(800));
        write_sealed(&own_proj, &[".env"]);
        fs::write(own_proj.join(".env"), format!("OWN={s_own}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("OTH={s_other}\n")).unwrap();

        // Warm both projects.
        let ok = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&ok, &s_own).is_some());
        assert!(found_in(&ok, &s_other).is_some());

        // Corrupt other project's `sealed`: skipped cleanly without failing `own`.
        fs::write(other_proj.join(".knujia/desk/sealed"), "not a valid sealed line\n").unwrap();
        let skipped = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&skipped, &s_own).is_some());
        assert!(found_in(&skipped, &s_other).is_none());

        // Unreadable other project's `sealed`: also skipped cleanly.
        write_sealed(&other_proj, &[".env"]);
        fs::set_permissions(other_proj.join(".knujia/desk/sealed"), fs::Permissions::from_mode(0o000)).unwrap();
        let unread = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&unread, &s_own).is_some());
        assert!(found_in(&unread, &s_other).is_none());
        fs::set_permissions(other_proj.join(".knujia/desk/sealed"), fs::Permissions::from_mode(0o600)).unwrap();

        // Repairing other project brings its secret back immediately.
        let repaired = leaks_with_home(Some(&own_proj), Some(&home)).unwrap();
        assert!(found_in(&repaired, &s_other).is_some());

        // Corrupting `own` project's `sealed` MUST return Err.
        fs::write(own_proj.join(".knujia/desk/sealed"), "broken\n").unwrap();
        assert!(leaks_with_home(Some(&own_proj), Some(&home)).err().unwrap().is("damaged"));

        // Replacing `own`'s `.knujia/desk` with a symlink MUST return Err.
        let real_desk = root.path().join("elsewhere");
        fs::create_dir_all(&real_desk).unwrap();
        fs::remove_dir_all(own_proj.join(".knujia/desk")).unwrap();
        symlink(&real_desk, own_proj.join(".knujia/desk")).unwrap();
        assert!(leaks_with_home(Some(&own_proj), Some(&home)).is_err());
    }

    #[test]
    fn own_dirs_take_priority_over_other_projects_for_matching_secrets() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let own_proj = root.path().join("own");
        let other_proj = root.path().join("other");
        let agent = own_proj.join(".knujia/agents/ann");
        fs::create_dir_all(&agent).unwrap();
        register_project(&home, "own", &own_proj);
        register_project(&home, "other", &other_proj);

        let shared = secret_value(900);
        write_sealed(&own_proj, &[".env"]);
        fs::write(own_proj.join(".env"), format!("MY_KEY={shared}\n")).unwrap();
        write_sealed(&other_proj, &[".env"]);
        fs::write(other_proj.join(".env"), format!("THEIR_KEY={shared}\n")).unwrap();

        // Own project's relative path + name must win over other project's full path + name.
        for _ in 0..3 {
            let leaks = leaks_with_home(Some(&agent), Some(&home)).unwrap();
            assert_eq!(found_in(&leaks, &shared), Some((".env".into(), Some("MY_KEY".into()))));
        }
    }

    #[test]
    fn nested_secret_paths_and_symlinked_intermediate_dirs_are_validated() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let proj = root.path().join("proj");
        fs::create_dir_all(proj.join("sub/a")).unwrap();
        register_project(&home, "proj", &proj);

        let s1 = secret_value(1000);
        write_sealed(&proj, &["sub/a/.env"]);
        fs::write(proj.join("sub/a/.env"), format!("NESTED={s1}\n")).unwrap();

        let l1 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert_eq!(found_in(&l1, &s1), Some(("sub/a/.env".into(), Some("NESTED".into()))));

        // Swapping intermediate dir `sub` for a symlink makes `Way::to` ignore it immediately.
        let outside = root.path().join("outside");
        fs::create_dir_all(outside.join("a")).unwrap();
        fs::write(outside.join("a/.env"), format!("NESTED={s1}\n")).unwrap();
        fs::remove_dir_all(proj.join("sub")).unwrap();
        symlink(&outside, proj.join("sub")).unwrap();

        let l2 = leaks_with_home(Some(&proj), Some(&home)).unwrap();
        assert!(found_in(&l2, &s1).is_none());
    }

    #[test]
    #[ignore]
    fn bench_guard_leaks_20_projects() {
        crate::it::home();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let mut projects = Vec::with_capacity(20);
        let mut sample_secrets = Vec::new();
        for i in 0..20usize {
            let dir = root.path().join(format!("project-{i:02}"));
            fs::create_dir_all(&dir).unwrap();
            register_project(&home, &format!("project-{i:02}"), &dir);
            write_sealed(&dir, &[".env"]);
            let (env, values) = make_env(10_000 + i as u64 * 100, 20);
            fs::write(dir.join(".env"), env).unwrap();
            sample_secrets.push(values[0].clone());
            projects.push(dir);
        }
        let agent_dir = projects[0].join(".knujia/agents/ann");
        fs::create_dir_all(&agent_dir).unwrap();
        write_sealed(&agent_dir, &[".env"]);
        let (agent_env, agent_values) = make_env(50_000, 20);
        fs::write(agent_dir.join(".env"), agent_env).unwrap();

        // Let filesystem timestamps settle past coarse tick window (steady-state production condition).
        std::thread::sleep(Duration::from_millis(40));

        // Sanity check that all projects' secrets and agent secrets are indexed.
        let check = leaks_with_home(Some(&agent_dir), Some(&home)).unwrap();
        assert!(found_in(&check, &agent_values[0]).is_some());
        for s in &sample_secrets {
            assert!(found_in(&check, s).is_some());
        }

        let iterations = 200u32;
        let start = Instant::now();
        let mut hits = 0usize;
        for _ in 0..iterations {
            let leaks = leaks_with_home(Some(&agent_dir), Some(&home)).unwrap();
            if leaks.find(sample_secrets[19].as_bytes()).next().is_some() {
                hits += 1;
            }
        }
        let elapsed = start.elapsed();
        assert_eq!(hits, iterations as usize);
        let per_call_us = elapsed.as_secs_f64() * 1e6 / iterations as f64;
        eprintln!(
            "bench_guard_leaks_20_projects: {iterations} calls in {:.2} ms ({:.1} us/call, {:.3} ms/call)",
            elapsed.as_secs_f64() * 1e3,
            per_call_us,
            per_call_us / 1e3,
        );
    }
}
