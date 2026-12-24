//! What a landing asks consent for, compared with what merging the two
//! `rwv.toml` by meaning changes of the target's entries.

use super::*;
use crate::verbs::meaning::{self, Reach, Terms};

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const NO_PINS: &str = "{\"repositories\": {}}";

struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

struct Nowhere;

impl Reach for Nowhere {
    fn reaches(&self, _: &RepoPath, _: &CommitId, _: &CommitId) -> Option<bool> {
        None
    }
}

/// The lines of an entry below its `type`, by key.
type Entry = BTreeMap<&'static str, String>;

#[derive(Debug, Clone)]
struct Listed {
    history: &'static str,
    members: BTreeMap<String, Entry>,
}

const HISTORIES: [&str; 3] = ["\"linear\"", "\"merge\"", "\"ff-only\""];

fn value(rng: &mut Rng, key: &str) -> String {
    match key {
        "url" => format!("\"https://{}.org/m.git\"", rng.pick(&["x", "y", "z"])),
        "branch" => format!("\"{}\"", rng.pick(&["main", "dev", "next"])),
        "role" => format!("\"{}\"", rng.pick(Role::ALL)),
        "history" => rng.pick(&HISTORIES).to_owned(),
        _ => rng.pick(&["true", "false"]).to_owned(),
    }
}

fn entry(rng: &mut Rng) -> Entry {
    let held = ["url", "branch", "role"].map(|key| (key, value(rng, key)));
    held.into()
}

fn edit(rng: &mut Rng, listed: &mut Listed) {
    for _ in 0..1 + rng.below(4) {
        let name = format!("x/{}", rng.pick(&["a", "b", "c", "d", "e", "f"]));
        let key = rng.pick(&["url", "branch", "role", "history", "recurse-submodules"]);
        let to = value(rng, key);
        match (rng.below(8), listed.members.get_mut(&name)) {
            (0, _) => listed.history = rng.pick(&HISTORIES),
            (1, Some(_)) => drop(listed.members.remove(&name)),
            (2, Some(held)) if ["history", "recurse-submodules"].contains(&key) => {
                held.remove(key);
            }
            (_, Some(held)) => drop(held.insert(key, to)),
            (_, None) => drop(listed.members.insert(name, entry(rng))),
        }
    }
}

fn text(listed: &Listed) -> String {
    let mut text = format!("history = {}\n", listed.history);
    for (name, held) in &listed.members {
        text.push_str(&format!("\n[repositories.\"{name}\"]\ntype = \"git\"\n"));
        for (key, value) in held {
            text.push_str(&format!("{key} = {value}\n"));
        }
    }
    text
}

fn read(text: &str) -> Manifest {
    Manifest::from_toml_str(text).unwrap_or_else(|e| panic!("{e:#}\n{text}"))
}

/// What a landing says it changes of the target's: each entry's fields, or
/// that it goes.
fn asked(base: &str, feature: &str, target: &str) -> BTreeMap<String, Vec<&'static str>> {
    let project = ProjectName::new("p").unwrap();
    let sides = Sides {
        ours: read(feature),
        theirs: read(target),
        base: Some(read(base)),
        our_lock: None,
        their_lock: None,
        base_lock: None,
        unsettled: Unsettled::default(),
        history: PinHistory::default(),
        relocked: BTreeMap::new(),
    };
    let views = crate::views::Views::new();
    let changes = entry_changes(&views, &project, &sides, Path::new("nowhere"), None);
    let of = |change: Changed| {
        let fields = change.fields.iter().map(|field| field.name);
        let gone = change.removed.map(|_| "removed");
        (change.repo.to_string(), fields.chain(gone).collect())
    };
    changes.into_iter().map(of).collect()
}

/// How `composed` differs from the target, in the same terms.
fn changed(target: &Manifest, composed: &Manifest) -> BTreeMap<String, Vec<&'static str>> {
    let mut found = BTreeMap::new();
    for (path, theirs) in target.iter_entries() {
        let fields: Vec<_> = match composed.get_entry(path) {
            Some(now) => changed_fields(theirs, now).iter().map(|f| f.name).collect(),
            None => vec!["removed"],
        };
        if !fields.is_empty() {
            found.insert(path.to_string(), fields);
        }
    }
    if target.history != composed.history {
        found.insert("projects/p".to_owned(), vec!["history"]);
    }
    found
}

#[test]
fn a_merge_by_meaning_changes_of_the_targets_entries_what_the_landing_asks_for_and_no_more() {
    let mut rng = Rng(SEED);
    let (mut clean, mut with_changes) = (0, 0);
    for case in 0..2000 {
        let names = ["x/a", "x/b", "x/c", "x/d"];
        let members = names.map(|name| (name.to_owned(), entry(&mut rng))).into();
        let base = Listed {
            history: rng.pick(&HISTORIES),
            members,
        };
        let [feature, target] = [0, 1].map(|_| {
            let mut side = base.clone();
            edit(&mut rng, &mut side);
            text(&side)
        });
        let base = text(&base);
        let side = |manifest: &str| meaning::Side {
            manifest: Some(manifest.to_owned()),
            lock: NO_PINS.to_owned(),
        };
        let asks = asked(&base, &feature, &target);
        for (first, second) in [(&feature, &target), (&target, &feature)] {
            let terms = Terms::three_way(side(&base), side(first), side(second));
            let merged = meaning::merge(&terms, &Nowhere).unwrap();
            if !merged.questions.is_empty() {
                continue;
            }
            let composed = read(&merged.manifest.unwrap());
            let what = format!("case {case}\n{base}\n== feature\n{feature}\n== target\n{target}");
            assert_eq!(changed(&read(&target), &composed), asks, "{what}");
            let added = |path: &&RepoPath| !read(&target).contains_repo(path);
            for path in composed.iter_repo_paths().filter(added) {
                assert!(read(&feature).contains_repo(path), "{path} in {what}");
                assert!(!read(&base).contains_repo(path), "{path} in {what}");
            }
            clean += 1;
            with_changes += usize::from(!asks.is_empty());
        }
    }
    assert!(clean > 500, "{clean} merged");
    assert!(with_changes > 300, "{with_changes} changed the target's");
}
