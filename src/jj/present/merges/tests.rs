use super::*;
use crate::jj::present::blobs;

/// Every set of these files a tree can hold: a file, one beside its
/// directory's place, and directories one and two deep.
fn trees() -> Vec<Vec<&'static str>> {
    let paths = ["a", "d", "d/x", "d/y", "d/e/z", "e/x"];
    let sets = (0..1 << paths.len()).map(|set: usize| {
        let held = paths.iter().enumerate();
        held.filter(|(n, _)| set & (1 << n) != 0)
            .map(|(_, path)| *path)
            .collect::<Vec<_>>()
    });
    sets.filter(|held| !(held.contains(&"d") && held.iter().any(|path| path.starts_with("d/"))))
        .collect()
}

#[test]
fn what_the_sides_changed_never_hides_a_rename_the_whole_trees_show() {
    let tmp = crate::tempdir().unwrap();
    let git = gix::init_bare(tmp.path()).unwrap();
    let trees: Vec<_> = trees()
        .into_iter()
        .map(|held| {
            let file = |path: &str| {
                let id = git.write_blob(path).unwrap().detach();
                (path.to_owned(), (Mode::FILE, id))
            };
            let entries: index::Entries = held.into_iter().map(file).collect();
            let id = index::write_tree(&git, &entries).unwrap();
            (entries, id)
        })
        .collect();
    let (mut met, mut passed_over) = (0, 0);
    for (was, base) in &trees {
        let sides: Vec<_> = trees
            .iter()
            .map(|(held, id)| (held, blobs::changes(&git, Some(*base), *id).unwrap()))
            .collect();
        for (our, by_us) in &sides {
            for (their, by_them) in &sides {
                let asked = may_have_moved(by_us, by_them);
                let meets = may_meet_a_rename([was, our, their]);
                let names = [was, our, their].map(|held| held.keys().collect::<Vec<_>>());
                assert!(asked || !meets, "{names:?}");
                met += usize::from(meets);
                passed_over += usize::from(!asked);
            }
        }
    }
    assert!(met > 0 && passed_over > 0, "{met} {passed_over}");
}
