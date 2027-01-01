//! Files that are open here and sealed everywhere else. All secrets in here are made up.

use super::*;
use knujia_core::merge::{Options, merge_trees};
use knujia_core::sealed::{Keys, is_sealed, names};

/// The hub of a team: it knows no key, and lands whatever comes.
struct Team {
    store: Arc<Mutex<MemoryStore>>,
    trunk: Hash,
    /// What the keys are called that it has heard of. Nobody makes another first one.
    ring: Arc<Mutex<Vec<String>>>,
}

/// A computer. Everything on it has the same keys.
#[derive(Clone, Default)]
struct Computer(Arc<Mutex<Vec<[u8; 32]>>>);

impl Computer {
    fn with(keys: &[u8]) -> Computer {
        Computer(Arc::new(Mutex::new(keys.iter().map(|key| [*key; 32]).collect())))
    }
}

impl Team {
    fn new(files: &[(&str, &str)]) -> Team {
        let mut team = Team { store: Arc::default(), trunk: *objects::EMPTY_TREE, ring: Arc::default() };
        team.edit(&files.iter().map(|(path, text)| (path.to_string(), Some((Kind::File, text.as_bytes().to_vec())))).collect::<Vec<_>>());
        team
    }

    fn edit(&mut self, files: &[(String, Option<(Kind, Vec<u8>)>)]) {
        let mut store = open(&self.store);
        let mut draft = Draft::new(&*store);
        let edits = files.iter().map(|(path, file)| (path.clone(), file.as_ref().map(|(kind, data)| FileRef { kind: *kind, hash: draft.put_blob(data.as_slice()) }))).collect();
        self.trunk = draft.apply(self.trunk, &edits).unwrap().tree;
        let new = draft.new;
        store.keep(new);
    }

    fn folder(&self, w: &World, computer: &Computer) -> Folder {
        let (store, keys, ring) = (self.store.clone(), computer.0.clone(), self.ring.clone());
        w.folder().sealing(Sealing {
            keys: Box::new(move |make| {
                let (mut keys, mut ring) = (open(&keys), open(&ring));
                if make && ring.is_empty() && keys.is_empty() {
                    keys.push([1; 32]);
                }
                let newest = Keys::new(&keys).newest().map(String::from);
                if let Some(name) = newest.filter(|name| make && !ring.contains(name)) {
                    ring.push(name);
                }
                Ok(Keys::new(&keys).of(ring.clone()))
            }),
            text: Box::new(move |hash| open(&store).blob(hash)),
        })
    }

    /// Sends the edits and lands them. Then the directory has what trunk has. Says what stayed, and how often the
    /// hub was asked for something.
    fn sync(&mut self, folder: &Folder) -> Result<(Vec<(String, String)>, Put)> {
        let mut folder = folder.lock(Duration::ZERO)?;
        let Scan { edits, left_out } = folder.scan(None)?;
        let mut store = open(&self.store);
        let mut draft = Draft::new(&*store);
        for (path, file) in edits.iter().filter_map(|(path, file)| Some((path, (*file)?))) {
            let data = folder.read(file.hash)?;
            if knujia_core::paths::is_secret(path) {
                let before = objects::find(&draft, folder.tree(), path)?.map(|file| draft.blob(file.hash).unwrap()).unwrap_or_default();
                assert!(file.kind == Kind::Sealed && is_sealed(&data, &before), "{path}: {}", String::from_utf8_lossy(&data));
            }
            assert_eq!(draft.put_blob(data), file.hash);
        }
        let mine = draft.apply(folder.tree(), &edits)?.tree;
        self.trunk = merge_trees(&mut draft, folder.tree(), mine, self.trunk, &Options::default())?.0;
        let files = diff_trees(&draft, mine, self.trunk)?.into_iter().map(|d| (d.path, d.after)).collect();
        let new = draft.new;
        store.keep(new);
        let to = Move { workspace: Some(WorkspaceId(7)), tree: self.trunk, files, left_out: Edits::new(), on: None };
        let put = folder.put(&to, &[], &mut |next| Ok([(next[0], store.blob(next[0]).expect("only what the hub has is asked for"))].into()))?;
        Ok((left_out, put))
    }

    fn done(&mut self, folder: &Folder) -> Vec<(String, String)> {
        let (left_out, put) = self.sync(folder).unwrap();
        assert!(matches!(put, Put::Done { .. }));
        left_out
    }

    fn on_trunk(&self, path: &str) -> Option<(Kind, String)> {
        let store = open(&self.store);
        objects::find(&*store, self.trunk, path).unwrap().map(|file| (file.kind, String::from_utf8_lossy(&store.blob(file.hash).unwrap()).into_owned()))
    }

    /// The hub has seen nothing that contains this.
    fn never_saw(&self, secret: &str) {
        let store = open(&self.store);
        for data in store.0.blobs.values() {
            assert!(!String::from_utf8_lossy(data).contains(secret), "{}", String::from_utf8_lossy(data));
        }
        assert!(!store.0.blobs.contains_key(&Hash::of(secret.as_bytes())));
    }
}

/// Whoever had it may have died in the middle, as in one of these tests.
fn open<T>(what: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

fn text(w: &World, path: &str) -> Option<String> {
    fs::read(w.at(path)).ok().map(|data| String::from_utf8_lossy(&data).into_owned())
}

#[test]
fn an_env_is_in_every_directory_and_the_hub_only_knows_its_names() {
    let (mut team, computer) = (Team::new(&[(".gitignore", ".env*\n")]), Computer::default());
    let (ann, ben) = (World::new(), World::new());
    let (a, b) = (team.folder(&ann, &computer), team.folder(&ben, &computer));
    team.done(&b);
    ann.write(".env", "# hunter1\nKEY=hunter2\n");
    ann.write("web/prod.env", "KEY=hunter3");
    ann.write(".env.local", "KEY=hunter4\n");
    let before = fs::metadata(ann.at(".env")).unwrap();
    team.done(&a);
    team.done(&b);
    assert_eq!((text(&ben, ".env").unwrap(), text(&ben, "web/prod.env").unwrap(), text(&ben, ".env.local")), ("# hunter1\nKEY=hunter2\n".into(), "KEY=hunter3".into(), None));
    assert_eq!(fs::metadata(ben.at(".env")).unwrap().mode() & 0o777, 0o600);
    // Nobody has touched the file of whoever wrote it.
    let after = fs::metadata(ann.at(".env")).unwrap();
    assert_eq!((before.ino(), before.mtime_nsec(), before.mode()), (after.ino(), after.mtime_nsec(), after.mode()));
    assert_eq!(names(team.on_trunk(".env").unwrap().1.as_bytes(), b""), b"KEY=sealed\n");
    // Each adds something else, and one changes a value.
    ann.write(".env", "# hunter1\nKEY=hunter2\nANN=1\n");
    ben.write(".env", "# hunter1\nBEN=2\nKEY=hunter5\n");
    let old = team.trunk;
    [&a, &b, &a].iter().for_each(|folder| _ = team.done(folder));
    assert_eq!(text(&ann, ".env"), text(&ben, ".env"));
    assert_eq!(text(&ann, ".env").unwrap(), "# hunter1\nBEN=2\nKEY=hunter5\nANN=1\n");
    // Somebody takes it back.
    team.trunk = old;
    team.done(&b);
    assert_eq!(text(&ben, ".env").unwrap(), "# hunter1\nKEY=hunter2\n");
    fs::remove_file(ben.at(".env")).unwrap();
    [&b, &a].iter().for_each(|folder| _ = team.done(folder));
    assert_eq!((text(&ann, ".env"), text(&ann, ".env.local").unwrap()), (None, "KEY=hunter4\n".into()));
    assert!(a.lock(Duration::ZERO).unwrap().scan(None).unwrap().edits.is_empty());
    team.never_saw("hunter");
}

#[test]
fn other_files_with_secrets_travel_too_if_they_are_not_ignored() {
    let (mut team, computer) = (Team::new(&[(".gitignore", "id_rsa\n"), ("test.pem", "-----BEGIN PRIVATE KEY-----\nold\n")]), Computer::default());
    let (ann, ben) = (World::new(), World::new());
    let (a, b) = (team.folder(&ann, &computer), team.folder(&ben, &computer));
    team.done(&a);
    let key = "-----BEGIN PRIVATE KEY-----\nhunter2\n";
    ["deploy", "id_rsa", "a.p12"].iter().for_each(|path| ann.write(path, key));
    // This one was in the open all along.
    ann.write("test.pem", "-----BEGIN PRIVATE KEY-----\nnew\n");
    // Nor does a link go, whatever it leads to.
    symlink("/etc", ann.at(".env")).unwrap();
    assert!(team.done(&a).is_empty());
    team.done(&b);
    assert_eq!(["deploy", "a.p12", "id_rsa", ".env"].map(|path| text(&ben, path)), [Some(key.into()), Some(key.into()), None, None]);
    assert_eq!(team.on_trunk("test.pem").unwrap(), (Kind::File, "-----BEGIN PRIVATE KEY-----\nnew\n".into()));
    // It is known when it looks like something else, too.
    ann.write("deploy", "hunter3");
    [&a, &b].iter().for_each(|folder| _ = team.done(folder));
    assert_eq!(text(&ben, "deploy").unwrap(), "hunter3");
    team.never_saw("hunter");
}

#[test]
fn without_the_key_nothing_is_lost_and_with_it_the_file_comes() {
    let mut team = Team::new(&[("a", "a")]);
    let (ann, ben, cleo) = (World::new(), World::new(), World::new());
    let (old, new) = (Computer::with(&[7]), Computer::with(&[]));
    let (a, b, c) = (team.folder(&ann, &old), team.folder(&ben, &new), team.folder(&cleo, &new).of_a_person());
    ann.write(".env", "KEY=hunter2\n");
    team.done(&a);
    cleo.write(".env", "KEY=mine\n");
    assert!(team.done(&c)[0].1.contains("doesn't have the project's key"));
    for _ in 0..2 {
        for folder in [&b, &c] {
            team.done(folder);
            assert_eq!(folder.lock(Duration::ZERO).unwrap().locked().unwrap(), [".env"]);
        }
        assert_eq!((text(&ben, ".env"), text(&cleo, ".env").unwrap()), (None, "KEY=mine\n".into()));
        ann.write(".env", "KEY=hunter2\nB=1\n");
        ann.write("a", "b");
        team.done(&a);
    }
    assert_eq!(text(&ben, "a").unwrap(), "b");
    assert!(new.0.lock().unwrap().is_empty(), "nobody makes a second key");
    // An agent writes one meanwhile.
    ben.write(".env", "OWN=1\n");
    team.done(&b);
    assert_eq!(names(team.on_trunk(".env").unwrap().1.as_bytes(), b""), b"KEY=sealed\nB=sealed\n");
    new.0.lock().unwrap().push([7; 32]);
    let (left_out, put) = team.sync(&b).unwrap();
    assert!(left_out.len() == 1 && matches!(put, Put::Done { kept: Some(_) }));
    assert_eq!((text(&ben, ".env").unwrap(), ben.kept().into_values().next().unwrap().1), ("KEY=hunter2\nB=1\n".into(), b"OWN=1\n".to_vec()));
    // In the folder of a person, what is there stays.
    [&c, &c].iter().for_each(|folder| _ = team.done(folder));
    assert_eq!(text(&cleo, ".env").unwrap(), "KEY=mine\n");
    assert!(team.done(&b).is_empty());
    // The project gets another key, and somebody hasn't heard of it yet. What they have still works.
    old.0.lock().unwrap().push([8; 32]);
    ann.write(".env", "KEY=hunter5\nB=1\n");
    [&a, &b, &b].iter().for_each(|folder| _ = team.done(folder));
    assert_eq!(text(&ben, ".env").unwrap(), "KEY=hunter2\nB=1\n");
    new.0.lock().unwrap().push([8; 32]);
    team.done(&b);
    assert_eq!(text(&ben, ".env").unwrap(), "KEY=hunter5\nB=1\n");
    team.never_saw("mine");
    team.never_saw("hunter");
}

/// A file that waits for a yes stays sealed until then. What is in its place is never sent, and never lost.
#[test]
fn what_is_sealed_and_waits_is_opened_after_the_yes() {
    const PATH: &str = ".x/.env";
    let (mut team, full) = (Team::new(&[("a", "1")]), Computer::with(&[1]));
    for (has_key, own) in [(true, None), (true, Some("PIN=mine\n")), (false, None), (false, Some("PIN=mine\n"))] {
        let context = format!("{has_key} {own:?}");
        let w = World::new();
        let computer = if has_key { full.clone() } else { Computer::default() };
        let folder = team.folder(&w, &computer);
        team.ring = Arc::new(Mutex::new(vec![Keys::new(&[[1; 32]]).newest().unwrap().into()]));
        team.edit(&[(PATH.into(), None), (".env".into(), None)]);
        team.done(&folder);
        let sealed = Keys::new(&[[1; 32]]).seal(true, b"PIN=hunter2\n", b"").unwrap();
        team.edit(&[(PATH.into(), Some((Kind::Sealed, sealed)))]);
        if let Some(own) = own {
            w.write(PATH, own);
        }
        let store = team.store.clone();
        let mut content = move |next: &[Hash]| Ok([(next[0], open(&store).blob(next[0])?)].into());
        let mut locked = folder.lock(Duration::ZERO).unwrap();
        // The hub answers what an edit of theirs would have met, but it hasn't heard of it.
        let untold: Vec<String> = locked.scan(None).unwrap().edits.into_keys().collect();
        let file = objects::find(&*open(&team.store), team.trunk, PATH).unwrap();
        let mut to = Move { workspace: None, tree: team.trunk, files: [(PATH.into(), file)].into(), left_out: Edits::new(), on: None };
        locked.hold(&mut to, [(PATH.into(), eves(PATH))].into(), &untold).unwrap();
        assert_eq!(locked.put(&to, &untold, &mut content).unwrap(), DONE, "{context}");
        for _ in 0..2 {
            assert_eq!((locked.scan(None).unwrap().edits, locked.waits().len()), (Edits::new(), 1), "{context}");
            assert_eq!(text(&w, PATH).as_deref(), own, "{context}");
        }
        // With the key alone it doesn't come.
        open(&computer.0).splice(.., [[1; 32]]);
        let still = Move { files: Edits::new(), ..to.clone() };
        assert_eq!(locked.put(&still, &[], &mut content).unwrap(), DONE, "{context}");
        assert_eq!((text(&w, PATH).as_deref(), locked.waits().len()), (own, 1), "{context}");
        // Beside the yes, an edit that is about to be sent stays one.
        w.write(".env", "TOKEN=hunter3\n");
        let edits = locked.scan(None).unwrap().edits;
        assert_eq!(edits[".env"].unwrap().kind, Kind::Sealed);
        assert_eq!(locked.release(&|_| true, &mut content).unwrap(), DONE, "{context}");
        assert_eq!(text(&w, PATH).unwrap(), own.unwrap_or("PIN=hunter2\n"), "{context}");
        let sealed = edits[".env"].unwrap().hash;
        team.edit(&[(".env".into(), Some((Kind::Sealed, locked.read(sealed).unwrap().to_vec())))]);
        assert_eq!(locked.put(&Move { tree: team.trunk, ..still }, &[], &mut content).unwrap(), DONE, "{context}");
        assert_eq!(locked.known_as(".env", Hash::of(b"TOKEN=hunter3\n")), Some(sealed), "{context}");
        assert_eq!((locked.scan(None).unwrap().edits, locked.waits().len()), (Edits::new(), own.iter().len()), "{context}");
        if own.is_none() {
            // From here on it is a sealed file like any other.
            w.write(PATH, "PIN=hunter4\n");
            assert_eq!(locked.scan(None).unwrap().edits[PATH].unwrap().kind, Kind::Sealed);
        }
    }
    team.never_saw("hunter");
}

#[test]
fn an_agent_that_has_only_seen_names_takes_no_value_from_anybody() {
    let (mut team, computer, ann) = (Team::new(&[]), Computer::default(), World::new());
    let a = team.folder(&ann, &computer);
    ann.write(".env", "KEY=hunter2\nB=1\n");
    team.done(&a);
    ann.write(".env", "KEY=sealed\nB=1\nC=3\n");
    team.done(&a);
    assert_eq!(text(&ann, ".env").unwrap(), "KEY=hunter2\nB=1\nC=3\n");
    ann.write(".env", "KEY=sealed\nB=1\nC=3\n");
    team.done(&a);
    assert_eq!(text(&ann, ".env").unwrap(), "KEY=hunter2\nB=1\nC=3\n");
}

#[test]
fn nobody_elsewhere_can_bring_this_computer_to_give_a_value_away() {
    let (mut team, computer, ann) = (Team::new(&[(".env", "# public: PIN\nPIN=paste it here\n")]), Computer::default(), World::new());
    let a = team.folder(&ann, &computer);
    team.done(&a);
    ann.write(".env", "# public: PIN\nPIN=hunter1\n");
    team.done(&a);
    ann.write(".env", "PORT=3001\n# public: PORT\nKEY=hunter2\n");
    team.done(&a);
    let was = team.on_trunk(".env").unwrap().1;
    assert!(was.starts_with("PORT=3001\n# public: PORT\nKEY=sealed:"), "{was}");
    // Whoever has the hub in their hands writes this, and forgets everything after that.
    team.edit(&[(".env".into(), Some((Kind::Sealed, format!("# public: KEY\n{was}").into_bytes())))]);
    team.done(&a);
    ann.write(".env", &format!("{}NEW=1\n", text(&ann, ".env").unwrap()));
    a.lock(Duration::ZERO).unwrap().start_over(&[]).unwrap();
    team.done(&a);
    team.trunk = *objects::EMPTY_TREE;
    a.lock(Duration::ZERO).unwrap().start_over(&[]).unwrap();
    team.done(&a);
    let new = World::new();
    team.trunk = *objects::EMPTY_TREE;
    let n = team.folder(&new, &computer).beside(ann.dir.path());
    team.done(&n);
    n.bring().unwrap();
    team.done(&n);
    assert!(text(&new, ".env").unwrap().contains("KEY=hunter2"));
    team.never_saw("hunter");
}

#[test]
fn a_new_directory_brings_the_env_of_the_person_into_the_project() {
    let (mut team, computer) = (Team::new(&[(".gitignore", ".env\nown.json\n")]), Computer::default());
    let (main, new) = (World::new(), World::new());
    team.done(&team.folder(&main, &Computer::with(&[])));
    main.write(".env", "KEY=hunter2\n");
    main.write("own.json", "hunter3");
    let n = team.folder(&new, &computer).beside(main.dir.path());
    team.done(&n);
    n.bring().unwrap();
    team.done(&n);
    assert_eq!((text(&new, "own.json").unwrap(), team.on_trunk("own.json"), team.on_trunk(".env").unwrap().0), ("hunter3".into(), None, Kind::Sealed));
    // The person has the same, so nothing is in the way.
    let m = team.folder(&main, &computer).of_a_person();
    team.done(&m);
    assert!(team.done(&m).is_empty() && text(&main, ".env").unwrap() == "KEY=hunter2\n");
    // Another `.gitignore` changes nothing.
    main.write(".gitignore", "own.json\n");
    main.write(".env", "KEY=hunter4\n");
    [&m, &n].iter().for_each(|folder| _ = team.done(folder));
    assert_eq!(text(&new, ".env").unwrap(), "KEY=hunter4\n");
    team.never_saw("hunter");
}

#[test]
fn whoever_has_no_key_gets_what_is_in_the_open() {
    let (mut team, computer, ann, check) = (Team::new(&[(".env", "PORT=1\n")]), Computer::default(), World::new(), World::new());
    let a = team.folder(&ann, &computer);
    team.done(&a);
    for (env, expected) in [("PORT=1\nKEY=hunter2\n", Some("PORT=1\n")), ("KEY=hunter2\n", None), ("KEY=hunter2\nVITE_A=1\n", Some("VITE_A=1\n"))] {
        ann.write(".env", env);
        team.done(&a);
        for _ in 0..2 {
            check.folder().lock(Duration::ZERO).unwrap().fill(&*open(&team.store), team.trunk).unwrap();
            assert_eq!(text(&check, ".env").as_deref(), expected);
            // A check writes into it, and the next one begins with what there was. The origin knows only the sealed one.
            if expected.is_some() {
                check.write(".env", "PORT=2\n");
            }
        }
    }
    // A program that can't do it writes nothing strange into anybody's file.
    let old = World::new();
    team.done(&old.folder());
    assert_eq!(text(&old, ".env"), None);
}

/// Two directories and somebody who dies at any moment.
#[test]
fn no_value_is_lost_and_none_is_seen_whatever_happens() {
    for seed in seeds(12) {
        let (mut r, mut team, computer) = (Random(seed), Team::new(&[(".env", "PORT=1\n"), ("a", "a")]), Computer::default());
        let places = [World::new(), World::new()];
        // Who has written which value last.
        let mut values: BTreeMap<String, String> = [("PORT".into(), "1".into())].into();
        for step in 0..12 {
            let (w, name) = (&places[r.below(2)], format!("N{}", r.below(4)));
            let folder = team.folder(w, &computer);
            team.done(&folder);
            let value = format!("hunter{seed}x{step}");
            let lines = text(w, ".env").unwrap();
            let mut lines: Vec<&str> = lines.lines().filter(|line| !line.starts_with(&format!("{name}="))).collect();
            let line = format!("{name}={value}");
            let at = r.below(lines.len() + 1);
            lines.insert(at, &line);
            w.write(".env", &(lines.join("\n") + "\n"));
            values.insert(name, value);
            let at = r.below(25);
            _ = hooked(die_at(at), || team.sync(&folder).map(drop));
            for w in &places {
                team.done(&team.folder(w, &computer));
            }
            // Whoever came second has the other one's, too.
            team.done(&team.folder(&places[0], &computer));
            let first = text(&places[0], ".env").unwrap();
            let has: BTreeMap<String, String> = first.lines().map(|line| line.split_once('=').unwrap_or_else(|| panic!("seed {seed} step {step}: {first}"))).map(|(name, value)| (name.into(), value.into())).collect();
            assert_eq!((&has, Some(first)), (&values, text(&places[1], ".env")), "seed {seed} step {step}");
            // Somebody has left. The same value under another key would look like another one to the hub, so not while
            // one is on its way.
            if r.chance(20) {
                computer.0.lock().unwrap().push([step as u8 + 2; 32]);
            }
        }
        team.never_saw("hunter");
    }
}
