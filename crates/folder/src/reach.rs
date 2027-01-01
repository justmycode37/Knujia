//! What programs find when they go to a place that they know by name, such as `.claude`, through every link
//! on the way. Links that are here lead where the disk says. Those of others, which aren't here yet, have to
//! say it plainly.

use knujia_core::objects::Edits;
use knujia_core::paths::{fold_name, is_reserved_name, only_tells, runs_as_a_link};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A link that isn't here yet, and where it leads in the project.
#[derive(Clone, Debug)]
pub struct Link {
    pub path: String,
    /// None for one that never comes, so nobody goes any further through it.
    pub to: Option<String>,
}

/// Where programs come to, by [`fold_name`].
#[derive(Debug, Default)]
pub struct Reach {
    /// A file, or a directory with everything in it, and whether that is under a name that isn't a text's: then
    /// it doesn't matter that its own is one.
    places: HashMap<String, bool>,
    passed: HashSet<String>,
    /// Somebody tries to hold us up, so all files count.
    is_cut: bool,
}

/// Nobody has links that are this much work.
const MOST: usize = 200_000;
/// So many links after each other, and the system goes no further either.
pub const IN_A_ROW: usize = 40;

impl Reach {
    /// Whether programs come to this file or link, and if so, whether they may run it whatever its own name says.
    pub fn get(&self, path: &str) -> Option<bool> {
        if self.is_cut {
            return Some(true);
        }
        let path = fold_name(path);
        let is_below = || path.rmatch_indices('/').any(|(end, _)| self.places.contains_key(&path[..end])) || self.places.contains_key("");
        self.places.get(&*path).copied().or_else(|| (self.passed.contains(&*path) || is_below()).then_some(false))
    }
}

/// Where a link leads, if it says so plainly: `../` only at the beginning, and then names, and never out of the
/// project or into what isn't part of it. Any other way can turn into another one when something else comes.
pub fn plainly(path: &str, to: &str) -> Option<String> {
    let mut above: Vec<&str> = path.split('/').collect();
    above.pop();
    let mut rest = to.strip_suffix('/').unwrap_or(to);
    rest = rest.strip_prefix("./").unwrap_or(rest);
    while let Some(after) = rest.strip_prefix("../").or((rest == "..").then_some("")) {
        above.pop()?;
        rest = after;
    }
    if !matches!(rest, "" | ".") {
        above.extend(rest.split('/'));
    }
    // What isn't UTF-8 leads to another name than the one that we see.
    let is_plain = |name: &&str| !matches!(*name, "" | "." | "..") && !is_reserved_name(name) && !name.contains('\u{fffd}');
    (!to.is_empty() && above.iter().all(is_plain)).then(|| above.join("/"))
}

#[derive(Clone, Debug)]
enum At {
    /// In the project, and whether no link was passed since its root, so that the disk can be asked.
    In(String, bool),
    Out(PathBuf),
}

/// Somebody on the way.
struct Going {
    at: At,
    rest: String,
    is_run: bool,
    /// How many links were passed.
    links: usize,
}

struct Walk<'a> {
    root: &'a Path,
    without: &'a Edits,
    hidden: &'a dyn Fn(&str) -> Vec<String>,
    /// Every directory from the root of the disk to that of the project, as the disk knows them: there are several ways
    /// to write them down.
    above: Vec<(u64, u64)>,
    coming: HashMap<String, Vec<&'a Link>>,
    /// All links that are known, by [`fold_name`].
    all: BTreeSet<(String, &'a str)>,
    begun: HashSet<String>,
    todo: Vec<Going>,
    found: Reach,
    left: usize,
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()))
}

/// `here` are the links on the disk, and whether programs follow them because of their names. In the directories `from`,
/// wherever they are, programs look too. Links in `without` count as if they weren't here. `hidden` gives the links in a
/// directory that nobody else knows of.
pub fn reach(root: &Path, here: &BTreeMap<String, bool>, coming: &[Link], from: &[PathBuf], without: &Edits, hidden: &dyn Fn(&str) -> Vec<String>) -> Reach {
    reach_within(root, here, coming, from, without, hidden, MOST)
}

fn reach_within(root: &Path, here: &BTreeMap<String, bool>, coming: &[Link], from: &[PathBuf], without: &Edits, hidden: &dyn Fn(&str) -> Vec<String>, most: usize) -> Reach {
    let here = || here.iter().filter(|(path, _)| !without.contains_key(*path));
    let first: Vec<&str> = here().filter(|(_, runs)| **runs).map(|(path, _)| path.as_str()).chain(coming.iter().map(|link| link.path.as_str()).filter(|path| runs_as_a_link(path))).collect();
    if first.is_empty() && from.is_empty() {
        return Reach::default();
    }
    let all = here().map(|(path, _)| path.as_str()).chain(coming.iter().map(|link| link.path.as_str())).map(|path| (fold_name(path).into(), path)).collect();
    let above = root.ancestors().filter_map(identity).collect();
    let mut walk = Walk { root, without, hidden, above, coming: HashMap::new(), all, begun: HashSet::new(), todo: vec![], found: Reach::default(), left: most };
    coming.iter().for_each(|link| walk.coming.entry(fold_name(&link.path).into()).or_default().push(link));
    first.into_iter().for_each(|path| walk.begin(path));
    for dir in from {
        let inside = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink())).map(|entry| entry.path());
        for path in inside.chain([dir.clone()]) {
            walk.todo.push(Going { at: At::Out("/".into()), rest: path.to_string_lossy().into(), is_run: true, links: 0 });
        }
    }
    while let Some(going) = walk.todo.pop() {
        walk.go(going);
        if walk.left == 0 {
            walk.found.is_cut = true;
            break;
        }
    }
    walk.found
}

impl<'a> Walk<'a> {
    /// Programs follow this link.
    fn begin(&mut self, path: &str) {
        if self.begun.insert(path.into()) {
            let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
            self.todo.push(Going { at: At::In(above.into(), true), rest: name.into(), is_run: !only_tells(path, b""), links: 0 });
        }
    }

    fn go(&mut self, Going { mut at, rest, is_run, links }: Going) {
        let mut rest = rest.as_str();
        while !rest.is_empty() {
            self.left = self.left.saturating_sub(1);
            let (name, after) = rest.split_once('/').unwrap_or((rest, ""));
            rest = after;
            if self.left == 0 || links > IN_A_ROW {
                return;
            }
            // Through a link it goes on from the directory in which that lies.
            let mut follow = |from: At, to: &str| self.todo.push(Going { at: if to.starts_with('/') { At::Out("/".into()) } else { from }, rest: format!("{to}/{after}"), is_run, links: links + 1 });
            at = match (name, at) {
                ("" | ".", at) => at,
                ("..", At::In(dir, _)) if dir.is_empty() => self.place(self.root.parent().unwrap_or(self.root).into()),
                ("..", At::In(dir, is_sure)) => At::In(dir.rsplit_once('/').map_or("", |(above, _)| above).into(), is_sure),
                ("..", At::Out(dir)) => self.place(dir.parent().unwrap_or(&dir).into()),
                (_, At::In(dir, mut is_sure)) => {
                    let path = if dir.is_empty() { name.into() } else { format!("{dir}/{name}") };
                    let key = fold_name(&path);
                    for link in self.coming.get(&*key).into_iter().flatten() {
                        self.found.passed.insert(key.clone().into());
                        if let Some(to) = &link.to {
                            follow(At::In(dir.clone(), is_sure), to);
                        }
                    }
                    if is_sure && !self.without.contains_key(&path) && let Ok(to) = std::fs::read_link(self.root.join(&path)) {
                        self.found.passed.insert(key.into());
                        follow(At::In(dir, true), &to.to_string_lossy());
                        // Something else may be about to take its place.
                        is_sure = false;
                    }
                    At::In(path, is_sure)
                }
                (_, At::Out(dir)) => {
                    let path = dir.join(name);
                    if let Ok(to) = std::fs::read_link(&path) {
                        follow(At::Out(dir), &to.to_string_lossy());
                        return;
                    }
                    self.place(path)
                }
            };
        }
        let path = match at {
            At::In(path, _) => path,
            // What lies above the project has all of it inside.
            At::Out(dir) if identity(&dir).is_some_and(|dir| self.above.contains(&dir)) => String::new(),
            At::Out(_) => return,
        };
        let key: String = fold_name(&path).into();
        let (below, is_new) = (if key.is_empty() { String::new() } else { format!("{key}/") }, !self.found.places.contains_key(&key));
        *self.found.places.entry(key).or_default() |= is_run;
        if is_new {
            let mut links = (self.hidden)(&path);
            links.extend(self.all.range((below.clone(), "")..).take_while(|(link, _)| link.starts_with(&below)).map(|(_, path)| path.to_string()));
            self.left = self.left.saturating_sub(links.len());
            links.iter().for_each(|path| self.begin(path));
        }
    }

    fn place(&self, path: PathBuf) -> At {
        if identity(&path).is_some_and(|dir| self.above.first() == Some(&dir)) { At::In(String::new(), true) } else { At::Out(path) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A project on the disk, with these links in it.
    fn on_disk(dirs: &[&str], links: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf, BTreeMap<String, bool>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("Shop");
        std::fs::create_dir(&root).unwrap();
        dirs.iter().for_each(|dir| std::fs::create_dir_all(root.join(dir)).unwrap());
        for (path, to) in links {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            symlink(to.replace("ROOT", root.to_str().unwrap()), root.join(path)).unwrap();
        }
        (dir, root, links.iter().filter(|(path, _)| !path.starts_with("unknown")).map(|(path, _)| (path.to_string(), runs_as_a_link(path))).collect())
    }

    const FILES: [&str; 7] = ["tools/a.json", "tools/deep/b.json", "deep/cfg/c.json", "deep/dir/x", "cfg/d.json", "src/main.rs", "a/y"];

    fn found(reach: &Reach) -> Vec<&'static str> {
        FILES.into_iter().filter(|path| reach.get(path).is_some()).collect()
    }

    #[test]
    fn every_way_through_links_is_found() {
        let tools = &["tools/a.json", "tools/deep/b.json"][..];
        for (links, there, passed) in [
            (&[(".cursor", "tools")][..], tools, &[".cursor"][..]),
            // A part on the way is a link itself, and what is above it is where that leads.
            (&[("l", "deep/dir"), (".claude", "l/../cfg")], &["deep/cfg/c.json", "cfg/d.json"], &[".claude", "l"]),
            (&[(".claude", "./b/"), ("b", "c"), ("c", "Tools//deep/.")], &["tools/deep/b.json"], &[".claude", "b", "c"]),
            // To one file, in a place that runs, and by a link that lies in there.
            (&[(".mcp.json", "tools/a.json")], &["tools/a.json"], &[".mcp.json"]),
            (&[(".x/y", "../tools"), ("other", "cfg")], tools, &[".x/y"]),
            (&[(".x", "tools"), ("tools/more", "../cfg")], &["tools/a.json", "tools/deep/b.json", "cfg/d.json"], &[".x", "tools/more"]),
            (&[("mise", "cfg")], &["cfg/d.json"], &["mise"]),
            // Out of the project and back, and through what the project doesn't know.
            (&[(".x", "../Shop/cfg")], &["cfg/d.json"], &[".x"]),
            (&[(".x", "ROOT/cfg")], &["cfg/d.json"], &[".x"]),
            (&[(".x", "ROOT/../Shop/src/../cfg")], &["cfg/d.json"], &[".x"]),
            (&[(".x", ".knujia/../cfg")], &["cfg/d.json"], &[".x"]),
            (&[(".x", "unknown/l"), ("unknown/l", "../cfg")], &["cfg/d.json"], &[".x"]),
            (&[(".x", "../../shop/cfg"), (".y", "/cfg"), (".z", "nowhere/..")], &FILES, &[".x", ".y", ".z"]),
            (&[(".x", "../nothing/cfg"), (".y", "/cfg")], &[], &[".x", ".y"]),
            // In a circle there is no end.
            (&[(".x", "y"), ("y", ".x"), (".z", ".z/a"), ("src/up", "..")], &[], &[".x", ".z", "y"]),
            (&[("l", "tools"), ("src/l", "../cfg")], &[], &[]),
        ] {
            let (_dir, root, here) = on_disk(&["tools/deep", "deep/dir", "deep/cfg", "cfg", "src", ".knujia"], links);
            let reach = reach(&root, &here, &[], &[], &Edits::new(), &|_| vec![]);
            assert_eq!((found(&reach), links.iter().map(|(path, _)| *path).filter(|path| !path.starts_with("unknown") && reach.passed.contains(*path)).collect::<BTreeSet<_>>()), (there.to_vec(), passed.iter().copied().collect()), "{links:?}");
        }
        for all in [".", "..", "/", "src/..", "ROOT", "../..", ".knujia/.."] {
            let (_dir, root, here) = on_disk(&["src", ".knujia"], &[(".claude", all)]);
            assert_eq!(found(&reach(&root, &here, &[], &[], &Edits::new(), &|_| vec![])), FILES, "{all}");
        }
    }

    /// The system has more than one name for the same directory.
    #[test]
    #[cfg(target_os = "macos")]
    fn another_name_for_the_directory_leads_there_too() {
        let (_dir, root, _) = on_disk(&["tools"], &[]);
        for root_too in [format!("/System/Volumes/Data{}", root.display()), root.to_str().unwrap().trim_start_matches("/private").into(), root.to_str().unwrap().to_uppercase()] {
            let link = root.join(".x");
            symlink(format!("{root_too}/tools"), &link).unwrap();
            assert_eq!(found(&reach(&root, &[(".x".to_string(), true)].into(), &[], &[], &Edits::new(), &|_| vec![])), ["tools/a.json", "tools/deep/b.json"], "{root_too}");
            std::fs::remove_file(link).unwrap();
        }
    }

    #[test]
    fn links_that_come_count_together_with_those_that_are_here() {
        let (_dir, root, here) = on_disk(&["cfg", "deep/dir"], &[(".x", "a/../cfg")]);
        let coming = |to: Option<&str>| [Link { path: "a".into(), to: to.map(String::from) }];
        assert_eq!(found(&reach(&root, &here, &[], &[], &Edits::new(), &|_| vec![])), ["cfg/d.json"]);
        assert_eq!(found(&reach(&root, &here, &coming(Some("deep/dir")), &[], &Edits::new(), &|_| vec![])), ["deep/cfg/c.json", "cfg/d.json"]);
        let reach = reach(&root, &here, &coming(None), &[], &Edits::new(), &|_| vec![]);
        assert_eq!((found(&reach), reach.get("a"), reach.get("b")), (vec!["cfg/d.json"], Some(false), None));
    }

    #[test]
    fn programs_also_look_where_git_has_its_hooks() {
        let (_dir, root, here) = on_disk(&["tools", "cfg"], &[("unknown/pre-commit", "../tools/a.json")]);
        for (from, there) in [("unknown", &["tools/a.json"][..]), ("cfg", &["cfg/d.json"]), ("nothing", &[])] {
            assert_eq!(found(&reach(&root, &here, &[], &[root.join(from)], &Edits::new(), &|_| vec![])), there, "{from}");
        }
    }

    #[test]
    fn a_text_is_one_only_under_the_name_by_which_it_is_found() {
        let links = [(".claude/CLAUDE.md", "../AGENTS.md"), (".claude/settings.json", "../tools/a.md"), (".claude/skills", "../skills")];
        let (_dir, root, here) = on_disk(&[], &links);
        let found = reach(&root, &here, &[], &[], &Edits::new(), &|_| vec![]);
        assert_eq!(["agents.md", "tools/a.md", "skills/x/SKILL.md"].map(|path| found.get(path)), [Some(false), Some(true), Some(false)]);
    }

    #[test]
    fn a_link_of_others_says_plainly_where_it_leads() {
        for (path, to, leads) in [
            (".claude", "tools", Some("tools")), (".claude", "./tools/x/", Some("tools/x")), ("a/b/.claude", "../../tools", Some("tools")), ("a/.claude", "..", Some("")), (".claude", ".", Some("")),
            (".claude", "..", None), (".claude", "../shop/tools", None), (".claude", "a/../tools", None), (".claude", "a//tools", None), (".claude", "./../tools", None), ("a/.claude", "../../shop", None),
            (".claude", "/tmp", None), (".claude", "", None), (".claude", ".knujia/x", None), (".claude", "a/.GIT/hooks", None), (".claude", "a\u{fffd}", None), ("a/.claude", "b/./c", None),
        ] {
            assert_eq!(plainly(path, to).as_deref(), leads, "{path} -> {to}");
        }
    }

    /// Whoever wants to hold somebody up lands many links.
    #[test]
    fn too_much_work_means_that_everything_counts() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let link = |path: String, to: String| Link { path, to: Some(to) };
        // Each goes through the next one twice.
        let many: Vec<Link> = (0..39).flat_map(|n| [link(format!("l{n}"), format!("l{}", n + 1)), link(format!("l{n}"), format!("m{}", n + 1)), link(format!("m{n}"), format!("l{}", n + 1))]).chain([link(".x".into(), "l0".into())]).collect();
        assert_eq!(reach(&root, &BTreeMap::new(), &many, &[], &Edits::new(), &|_| vec![]).get("src/main.rs"), Some(true));
        let many: Vec<Link> = (0..5000).map(|n| link(format!(".x/{n}"), format!("../tools/{n}"))).collect();
        let found = reach(&root, &BTreeMap::new(), &many, &[], &Edits::new(), &|_| vec![]);
        assert_eq!((found.get("tools/4999/a"), found.get("src/main.rs")), (Some(false), None));
        assert_eq!(reach_within(&root, &BTreeMap::new(), &many, &[], &Edits::new(), &|_| vec![], 1000).get("src/main.rs"), Some(true));
    }
}
