//! What a run that was cut short left half written, met before any other
//! command reads the weave.

use crate::plan::afterwards::Does;
use crate::plan::Left;
use crate::vcs::Vcs;
use crate::workspace::{every_manifest, project_dir, scan_projects, WeaveRoot};
use crate::writer::afterwards::{After, Did, GoesOn};
use crate::writer::effects::{Unwatched, Watch};
use crate::writer::entry::Needs;
use crate::writer::{Became, ByWord, Ended, NotWritten, Way, Writer};
use anyhow::Context;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn writer<'a>(root: WeaveRoot, vcs: &'a dyn Vcs, watch: &'a dyn Watch) -> Writer<'a> {
    Writer {
        root,
        untouched: vcs.untouched(),
        refs: crate::git::ref_writes(),
        remotes: crate::git::remote_writes(),
        files: crate::git::checkouts(),
        config: crate::git::config_file(),
        watch,
        stopped: &|| false,
    }
}

/// All is told of the run that `goes_on`, and nothing more is written of it.
pub(crate) fn is_through(root: WeaveRoot, vcs: &dyn Vcs, goes_on: GoesOn) {
    // Where its file can't go, the next command names it once more.
    let _ = writer(root, vcs, &Unwatched).through(goes_on);
}

/// End what stands open in the way of the workspace at `workspace`, for a
/// command that `writes`; name it for one that only reads. Until then a file
/// may be missing that was only being replaced. What stands open elsewhere in
/// the weave is named, and stays.
pub(crate) fn meet(workspace: &Path, writes: bool) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let vcs = vcs.as_ref();
    let writer = writer(WeaveRoot::of(workspace), vcs, &Unwatched);
    let open = writer
        .open()
        .context("failed to read what earlier runs left open")?;
    if open.entries.is_empty() && open.unreadable.is_empty() {
        return Ok(());
    }
    let weave = true;
    let ours = stores_here(vcs, workspace).map(|stores| Needs { weave, stores });
    let is_ours = |needs: &Needs| ours.as_ref().is_none_or(|ours| ours.meet(needs));
    let (in_the_way, elsewhere): (Vec<_>, Vec<_>) = open
        .entries
        .iter()
        .partition(|entry| is_ours(&entry.head.needs));
    for entry in elsewhere {
        eprintln!(
            "rwv: {} is still writing elsewhere in this weave or was cut short there; nothing \
             here waits for it",
            entry.run()
        );
    }
    let mut unreadable = open.unreadable;
    unreadable.retain(|it| ours.as_ref().is_none_or(|ours| it.stands_in(ours)));
    if !writes {
        for entry in in_the_way {
            let owed = writer.owed_by(entry);
            if !owed.is_empty() {
                tell_owed(&entry.run(), &owed.iter().collect::<Vec<_>>());
                continue;
            }
            eprintln!(
                "rwv: {} is still writing here or was cut short, so what is read now may be half \
                 of it; the next command that writes ends it",
                entry.run()
            );
        }
        for entry in unreadable {
            eprintln!(
                "rwv: what an earlier run left open here can't be read, so what is read now may \
                 be half of it:\n{entry}"
            );
        }
        return Ok(());
    }
    let mut needs = Needs::default();
    for entry in &in_the_way {
        needs.add(&entry.head.needs);
    }
    for head in unreadable.iter().filter_map(|it| it.why.head.as_ref()) {
        needs.add(&head.needs);
    }
    if in_the_way.is_empty() && unreadable.is_empty() {
        return Ok(());
    }
    let ended = writer.end_open_in(&needs).map_err(not_written)?;
    tell_all_ended(&writer, &ended);
    Ok(())
}

/// Stop, before it is shown what `verb`, called `what`, would do in the workspace at
/// `root`, where an entry stands open in what it needs.
pub(crate) fn stop_showing_over_open(
    writer: &Writer<'_>,
    needs: &Needs,
    root: &Path,
    [what, verb]: [&str; 2],
) -> anyhow::Result<()> {
    let open = writer.open()?;
    let mut entries = open.entries.iter();
    if !entries.any(|it| it.head.needs.meet(needs))
        && !open.unreadable.iter().any(|it| it.stands_in(needs))
    {
        return Ok(());
    }
    eprintln!(
        "rwv {verb}: what {what} would do can't be shown until that has ended. The next one ends \
         it before it begins:\n    {}\nNothing is written.",
        crate::workspace::rwv_line(root, verb)
    );
    Err(crate::exit_status::CompletedWithRemainder.into())
}

/// End the open entry `id` of the weave at `root` where it stands, and say what
/// was left. It does not meet the other entries first: the entry it ends may be
/// the one that stops them.
pub(crate) fn end_where_it_stands(root: &Path, id: &str) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let writer = writer(WeaveRoot::of(root), vcs.as_ref(), &Unwatched);
    match writer.end_by_word(id).map_err(not_written)? {
        ByWord::Whole(ended) => {
            tell_all_ended(&writer, &[ended]);
            Ok(())
        }
        ByWord::Stays(stays) => {
            eprintln!("rwv: {stays}");
            Err(crate::exit_status::CompletedWithRemainder.into())
        }
    }
}

pub(crate) fn not_written(why: NotWritten) -> anyhow::Error {
    let again = match &why {
        NotWritten::Moved(_) => "; another command was faster, and the same line does it now",
        _ => "",
    };
    crate::untokened!(Owed, "{why}{again}")
}

/// The stores that the workspace has a checkout of, `None` where that can't be
/// told: a manifest may be the very file that a killed run was replacing.
fn stores_here(vcs: &dyn Vcs, workspace: &Path) -> Option<BTreeSet<PathBuf>> {
    let scan = scan_projects(workspace);
    if !scan.projectless.is_empty() {
        return None;
    }
    let mut stores = BTreeSet::new();
    for (project, manifest) in every_manifest(workspace).ok()? {
        let members = manifest.iter_repo_paths();
        let members = members.map(|member| workspace.join(member.as_path()));
        let project = project_dir(workspace, &project);
        for checkout in std::iter::once(project).chain(members) {
            if !checkout.exists() {
                continue;
            }
            let store = crate::whose::removal::store_at(vcs, &checkout).ok()?;
            if let Some(store) = store {
                stores.insert(crate::path_spelling::resolve(&store.0).ok()?);
            }
        }
    }
    Some(stores)
}

/// Say how each run that was cut short was ended, and what it owes, which nobody
/// names again after this.
pub(crate) fn tell_all_ended(writer: &Writer<'_>, all: &[Ended]) {
    for ended in all {
        tell_ended(ended);
        // Where its file can't go, the next command names it once more.
        let _ = writer.told(ended);
    }
}

fn tell_owed(run: &str, owed: &[&After]) {
    eprintln!("rwv: {run} was cut short; what it wrote stands, and not all that comes after it:");
    for After { act, did } in owed {
        let (Did::Not(why) | Did::Unknown(why)) = did else {
            continue;
        };
        eprintln!("  {act}: {why}");
    }
    tell_lines(owed);
}

fn tell_lines(owed: &[&After]) {
    let lines: BTreeSet<&str> = owed.iter().map(|it| it.act.by_hand.as_str()).collect();
    for line in lines {
        eprintln!("  to have it done:\n    {line}");
    }
}

/// Say which hooks of a command that is through didn't do what they were run for, and
/// answer whether git would have ended with an error for one of them.
pub(crate) fn tell_hooks(ended: &Ended) -> bool {
    let hook = |after: &&After| matches!(after.act.does, Does::Hook(_));
    let owed: Vec<&After> = ended.owed().filter(hook).collect();
    for After { act, did } in &owed {
        let (Did::Not(why) | Did::Unknown(why)) = did else {
            continue;
        };
        eprintln!("[warning] core: {act}: {why}; what the command did stands");
    }
    tell_lines(&owed);
    let counts = |it: &&After| matches!(&it.act.does, Does::Hook(hook) if hook.call.counts());
    owed.iter().any(counts)
}

/// Say how a run that was cut short was ended.
pub(crate) fn tell_ended(ended: &Ended) {
    let owed: Vec<&After> = ended.owed().collect();
    if !owed.is_empty() {
        tell_owed(&ended.run, &owed);
        tell_left(ended);
        return;
    }
    let how = match ended.way {
        Way::On => "is carried out now",
        Way::Back | Way::Neither => "is taken back now",
    };
    eprintln!("rwv: {} was cut short and {how}", ended.run);
    tell_left(ended);
}

pub(crate) fn tell_left(ended: &Ended) {
    for told in &ended.told {
        if let Became::Left(why) = &told.became {
            tell_stays(&Left {
                thing: told.thing.clone(),
                why: why.clone(),
            });
        }
    }
    for text in &ended.still_aside {
        eprintln!(
            "[warning] core: a file that isn't rwv's was moved aside to {}",
            text.display()
        );
        crate::exit_status::something_stays();
    }
}

pub(crate) fn tell_stays(Left { thing, why }: &Left) {
    eprintln!("[warning] core: {thing}: left as it stands: {why}");
    crate::exit_status::something_stays();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::afterwards::Tool;
    use crate::plan::{Bytes, Commit, Content, FileAt, Planned};
    use crate::vcs::RawRefName;
    use crate::whose::change::{BranchAt, EntryAt, RefAt, RootAt, StoreAt};
    use crate::writer::on_disk::sample::git;
    use crate::writer::Typed;

    const LIB: &str = "github/acme/lib";

    /// Ends the run right before it does this.
    struct Dies(&'static str);

    impl crate::writer::effects::SeesEach for Dies {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            assert_ne!(what, self.0);
        }

        fn after(&self, _: usize) {}
    }

    struct Weave {
        _tmp: tempfile::TempDir,
        root: PathBuf,
    }

    impl Weave {
        /// A run was cut short that moves a branch of `lib`.
        fn with_an_open_entry(listed: bool) -> Self {
            let tmp = crate::tempdir().unwrap();
            let root = crate::path_spelling::resolve(tmp.path()).unwrap();
            let (project, lib) = (root.join("projects/demo"), root.join(LIB));
            for repo in [&project, &lib] {
                std::fs::create_dir_all(repo).unwrap();
                git(repo, &["init", "-q", "-b", "main"]);
                git(repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
            }
            let member = if listed { LIB } else { "github/acme/other" };
            let manifest = format!(
                "history = \"linear\"\n\n[repositories.\"{member}\"]\ntype = \"git\"\nurl = \
                 \"https://example.invalid/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n"
            );
            std::fs::write(project.join("rwv.toml"), manifest).unwrap();
            let weave = Self { _tmp: tmp, root };
            let store = StoreAt(lib.join(".git"));
            let to = crate::vcs::CommitId::parse(&git(&lib, &["rev-parse", "HEAD"])).unwrap();
            let typed = Typed {
                verb: "a verb".to_owned(),
                args: Vec::new(),
                workspace: weave.root.clone(),
                kept_in: Some(store.clone()),
                takes_back: None,
                goes_on_from: None,
            };
            let vcs = crate::vcs::project_vcs();
            let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let watch = Dies("move the refs");
                let writer = writer(WeaveRoot::of(&weave.root), vcs.as_ref(), &watch);
                writer.write_planned::<Commit>(
                    &|_, mut draft| {
                        let branch = RawRefName::new("new");
                        let (store, to) = (store.clone(), Commit::There(to.clone()));
                        draft.moves(RefAt::Branch(BranchAt { store, branch }), Some(to));
                        Ok(Planned::Plan(draft))
                    },
                    &typed,
                )
            }));
            assert!(died.is_err());
            assert_eq!(weave.open(), 1);
            weave
        }

        fn open(&self) -> usize {
            let vcs = crate::vcs::project_vcs();
            let writer = writer(WeaveRoot::of(&self.root), vcs.as_ref(), &Unwatched);
            writer.open().unwrap().entries.len()
        }
    }

    #[test]
    fn a_run_cut_short_in_a_store_that_the_workspace_has_a_member_of_is_ended() {
        let weave = Weave::with_an_open_entry(true);
        meet(&weave.root, false).unwrap();
        assert_eq!(weave.open(), 1, "a reading command only names it");

        meet(&weave.root, true).unwrap();

        assert_eq!(weave.open(), 0);
    }

    #[test]
    fn a_run_cut_short_in_a_store_that_the_workspace_has_nothing_of_stays_open() {
        let weave = Weave::with_an_open_entry(false);

        meet(&weave.root, true).unwrap();

        assert_eq!(weave.open(), 1);
    }

    #[test]
    fn a_tool_that_a_killed_run_owes_is_named_once_by_a_command_that_writes() {
        let weave = Weave::with_an_open_entry(true);
        meet(&weave.root, true).unwrap();
        let store = StoreAt(weave.root.join(LIB).join(".git"));
        let typed = Typed {
            verb: "a verb".to_owned(),
            args: Vec::new(),
            workspace: weave.root.clone(),
            kept_in: Some(store),
            takes_back: None,
            goes_on_from: None,
        };
        let made = FileAt::AtRoot(EntryAt {
            root: RootAt(weave.root.clone()),
            name: "made".to_owned(),
        });
        let tool = Tool {
            program: "a-tool".to_owned(),
            args: Vec::new(),
            dir: weave.root.clone(),
        };
        let vcs = crate::vcs::project_vcs();
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let watch = Dies("run a tool");
            let writer = writer(WeaveRoot::of(&weave.root), vcs.as_ref(), &watch);
            writer.write_planned::<Commit>(
                &|_, mut draft| {
                    draft.writes(made.clone(), Some(Content::Text(Bytes(b"made".to_vec()))));
                    draft.runs(tool.clone(), "rwv a verb", Vec::new());
                    Ok(Planned::Plan(draft))
                },
                &typed,
            )
        }));
        assert!(died.is_err());
        assert_eq!(weave.open(), 1);

        meet(&weave.root, false).unwrap();
        assert_eq!(weave.open(), 1, "a reading command only names it");

        meet(&weave.root, true).unwrap();
        assert_eq!(weave.open(), 0);
    }

    #[test]
    fn a_run_is_ended_where_a_manifest_is_missing_and_nobody_can_say_whom_it_stops() {
        let weave = Weave::with_an_open_entry(false);
        std::fs::remove_file(weave.root.join("projects/demo/rwv.toml")).unwrap();

        meet(&weave.root, true).unwrap();

        assert_eq!(weave.open(), 0);
    }
}
