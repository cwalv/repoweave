//! What a run that was cut short left half written, met before any other
//! command reads the weave.

use crate::address;
use crate::path_spelling::{command_word, shell_word};
use crate::plan::afterwards::Does;
use crate::plan::Left;
use crate::vcs::Vcs;
use crate::whose::change::Thing;
use crate::workspace::{every_manifest, project_dir, scan_projects, WeaveRoot};
use crate::writer::afterwards::{After, GoesOn};
use crate::writer::effects::{Unwatched, Watch};
use crate::writer::entry::Needs;
use crate::writer::{Became, ByWord, Ended, NotWritten, RootIsBack, Way, Writer};
use anyhow::Context;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn writer<'a>(root: WeaveRoot, vcs: &'a dyn Vcs, watch: &'a dyn Watch) -> Writer<'a> {
    Writer {
        root,
        untouched: vcs.untouched(),
        refs: crate::git::ref_writes(),
        remotes: crate::git::remote_writes(),
        sends_at_once: 1,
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
            let how = match writer.is_to_go_back(entry) {
                true => "takes it back",
                false => "ends it",
            };
            eprintln!(
                "rwv: {} is still writing here or was cut short, so what is read now may be half \
                 of it; the next command that writes {how}",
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
    if !workspace.exists() {
        crate::refuse!(
            crate::refusal::RefusalKind::NoSuchWorkweave,
            "{} is gone: what was carried out now took that workweave away, and nothing of it is \
             left to do. Go on in {}",
            workspace.display(),
            crate::workspace::quoted(writer.root.as_path())
        );
    }
    Ok(())
}

/// Whether the in-use mark is gone from the checkout at `dir` that a run laid which
/// was cut short before its entry came, so that [`meet`] found nothing of it.
pub(crate) fn ends_a_mark_in(workspace: &Path, vcs: &dyn Vcs, dir: &Path) -> bool {
    let store = crate::whose::removal::store_at(vcs, dir);
    let store = store.ok().flatten();
    let store = store.and_then(|it| crate::path_spelling::resolve(&it.0).ok());
    let writer = writer(WeaveRoot::of(workspace), vcs, &Unwatched);
    let stores = writer.left_locked(store.as_deref());
    let weave = false;
    !stores.is_empty() && writer.end_open_in(&Needs { weave, stores }).is_ok()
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
    eprint!("{}", said_of_owed(run, owed));
}

fn said_of_owed(run: &str, owed: &[&After]) -> String {
    let mut said = format!(
        "rwv: {run} was cut short; what it wrote stands, and not all that comes after it:\n"
    );
    for After { act, did, .. } in owed {
        let Some(why) = did.why() else {
            continue;
        };
        said += &format!("  {act}: {}\n", address::hidden(why));
    }
    said + &said_to_type(owed)
}

fn said_to_type(owed: &[&After]) -> String {
    let lines: BTreeSet<&str> = owed.iter().map(|it| it.act.by_hand.as_str()).collect();
    let line = |line| format!("  to have it done:\n    {}\n", address::hidden(line));
    lines.into_iter().map(line).collect()
}

/// Say which hooks of a command that is through didn't do what they were run for, and
/// answer whether git would have ended with an error for one of them.
pub(crate) fn tell_hooks(ended: &Ended) -> bool {
    let hook = |after: &&After| matches!(after.act.does, Does::Hook(_));
    let owed: Vec<&After> = ended.owed().filter(hook).collect();
    eprint!("{}", said_of_hooks(&owed));
    let counts = |it: &&After| matches!(&it.act.does, Does::Hook(hook) if hook.call.counts());
    owed.iter().any(counts)
}

fn said_of_hooks(owed: &[&After]) -> String {
    let mut said = String::new();
    for After { act, did, .. } in owed {
        let Some(why) = did.why() else {
            continue;
        };
        let why = address::hidden(why);
        said += &format!("[warning] core: {act}: {why}; what the command did stands\n");
    }
    said + &said_to_type(owed)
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
    if let Some(back) = &ended.root_is_back {
        tell_root_is_back(back, left_by(ended).is_empty());
    }
    tell_left(ended);
}

/// What stands in the root by now may be somebody else's, unless it `is_whole`.
fn tell_root_is_back(back: &RootIsBack, is_whole: bool) {
    let root = &back.root;
    let is_landing = back.verb == "land";
    if is_landing {
        let back = crate::op_state::abort_rolls_back_at(root);
        eprintln!("  what it landed stands; {back}");
        if let Err(marked) = crate::op_state::mark_retire_stopped(root, true) {
            eprintln!("warning: {marked:#}");
        }
    }
    if !is_whole {
        return;
    }
    let line = match is_landing {
        true => crate::op_state::resume_retire_of(root),
        false => {
            let args = back.args.iter().map(|arg| shell_word(arg));
            let args: Vec<_> = args.collect();
            let typed = format!("{} {}", back.verb, args.join(" "));
            crate::workspace::rwv_line(&back.workspace, &typed)
        }
    };
    eprintln!(
        "  the workweave at {} is back with all that was in it; to delete it after all:\n    {line}",
        root.display()
    );
}

pub(crate) fn tell_left(ended: &Ended) {
    for Stays { named, why, .. } in left_by(ended) {
        eprintln!("[warning] core: {named}: {why}");
        crate::exit_status::something_stays();
    }
}

pub(crate) fn tell_stays(left: &Left) {
    let Stays { named, why, .. } = Stays::of(left);
    eprintln!("[warning] core: {named}: left as it stands: {why}");
    crate::exit_status::something_stays();
}

/// Something that isn't as a run was to have it, with what a person can do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stays {
    /// Where it stands or stood, `None` of what isn't a file or a folder.
    pub(crate) at: Option<PathBuf>,
    pub(crate) named: String,
    pub(crate) why: String,
}

impl Stays {
    pub(crate) fn of(Left { thing, why }: &Left) -> Self {
        Self {
            at: match thing {
                Thing::Path(at) => Some(at.as_told()),
                Thing::Checkout(at) | Thing::Inside(at) => Some(at.0.clone()),
                _ => None,
            },
            named: thing.to_string(),
            why: address::hidden(why).into_owned(),
        }
    }

    fn aside(stood: &Path, lies: &Path) -> Self {
        let [there, here] = [stood, lies].map(command_word);
        let by_hand = match stood.symlink_metadata() {
            _ if !lies.is_file() => String::new(),
            Err(_) => format!("\nTo have it back: mv {here} {there}"),
            Ok(is) if is.is_file() => {
                format!("\nTo compare the two: git diff --no-index {there} {here}")
            }
            Ok(_) => String::new(),
        };
        Self {
            at: Some(stood.to_path_buf()),
            named: stood.display().to_string(),
            why: format!(
                "what somebody had or wrote there meanwhile lies at {} \
                 now{by_hand}\nOnce you need nothing from it, remove it",
                lies.display()
            ),
        }
    }

    /// Of a run that no store keeps the record of, by which it would be taken back.
    pub(crate) fn is_for_good(ended: &Ended) -> Option<Self> {
        let why = ended.kept.as_ref().err()?;
        Some(Self {
            at: None,
            named: "the note of what was done".to_owned(),
            why: format!(
                "it couldn't be kept, so nothing can be taken back by it: {}",
                address::hidden(why)
            ),
        })
    }

    /// As a line under that of the repo at `dir`, `None` where it isn't in there.
    pub(crate) fn within(&self, dir: &Path) -> Option<String> {
        let inside = self.at.as_ref()?.strip_prefix(dir).ok()?.components();
        let inside: Vec<_> = inside
            .map(|part| part.as_os_str().to_string_lossy())
            .collect();
        let why = self.why.replace('\n', "\n    ");
        Some(match inside.is_empty() {
            true => why,
            false => format!("`{}`: {why}", inside.join("/")),
        })
    }
}

/// All that isn't as a run that has ended was to have it, but for what it owes.
pub(crate) fn left_by(ended: &Ended) -> Vec<Stays> {
    let told = ended.told.iter().filter_map(|told| match &told.became {
        Became::Left(why) => Some(Stays::of(&Left {
            thing: told.thing.clone(),
            why: format!("left as it stands: {why}"),
        })),
        Became::Written | Became::AlreadySo => None,
    });
    let left = ended.left.iter().map(Stays::of);
    let aside = ended
        .aside()
        .map(|(stood, lies)| Stays::aside(&stood, lies));
    told.chain(left).chain(aside).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::afterwards::{Act, Hook, HookCall, Tool};
    use crate::plan::back::{NotBack, WhyNotBack};
    use crate::plan::{Between, Bytes, Change, Commit, Content, FileAt, Planned};
    use crate::tree_path::TreePath;
    use crate::vcs::{RawRefName, Said};
    use crate::whose::change::{BranchAt, CheckoutAt, EntryAt, PathAt, RefAt, RootAt, StoreAt};
    use crate::writer::afterwards::Did;
    use crate::writer::on_disk::sample::git;
    use crate::writer::{Kept, Typed};

    const LIB: &str = "github/acme/lib";

    #[test]
    fn the_line_that_brings_a_file_back_has_no_separator_twice() {
        let tmp = crate::tempdir().unwrap();
        let lies = tmp.path().join("aside");
        std::fs::write(&lies, "theirs").unwrap();
        let why = Stays::aside(&tmp.path().join("gone"), &lies).why;
        assert!(why.contains("To have it back: mv "), "{why}");
        assert!(!why.contains(r"\\"), "{why}");
    }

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
    fn a_mark_that_a_run_killed_before_its_entry_left_is_ended_where_it_is_met() {
        let weave = Weave::with_an_open_entry(true);
        meet(&weave.root, true).unwrap();
        let mut gone = crate::test_env::command("git");
        let gone = gone.arg("--version").stdout(std::process::Stdio::null());
        let mut gone = gone.spawn().unwrap();
        gone.wait().unwrap();
        let (lib, vcs) = (weave.root.join(LIB), crate::vcs::project_vcs());
        let lock = lib.join(".git/index.lock");
        let of = |process| {
            format!(
                "rwv 0-0\n{}",
                crate::liveness::body_of(process, &crate::liveness::host())
            )
        };
        for (text, ends) in [
            (String::new(), false),
            (of(std::process::id()), false),
            (of(gone.id()), true),
        ] {
            std::fs::write(&lock, &text).unwrap();
            meet(&weave.root, true).unwrap();
            assert_eq!(ends_a_mark_in(&weave.root, &*vcs, &lib), ends, "{text}");
            assert_eq!(lock.exists(), !ends, "{text}");
        }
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
    fn all_that_a_run_left_is_named_with_where_it_lies_and_what_puts_it_right() {
        let tmp = crate::tempdir().unwrap();
        let dir = crate::path_spelling::resolve(tmp.path()).unwrap();
        let old = dir.join(".rwv-0000000000001-0badcafe/old");
        std::fs::create_dir_all(old.join("folder")).unwrap();
        for file in ["there", ".rwv-0000000000001-0badcafe/old/there"] {
            std::fs::write(dir.join(file), "1\n").unwrap();
        }
        std::fs::write(old.join("gone"), "1\n").unwrap();
        let checkout = CheckoutAt(dir.clone());
        let at = |path: &str| {
            let (checkout, path) = (checkout.clone(), TreePath::of_text(path));
            Thing::Path(PathAt { checkout, path })
        };
        let told = |path: &str, became| crate::writer::Told {
            thing: at(path),
            became,
            blocked: None,
        };
        let ended = Ended {
            id: String::new(),
            run: String::new(),
            way: Way::On,
            why: Vec::new(),
            told: vec![
                told("written", Became::Written),
                told("changed", Became::Left("it was changed".to_owned())),
            ],
            others_on_it: Vec::new(),
            kept: Err("the disk is full".to_owned()),
            file_stays: None,
            still_aside: ["gone", "there", "folder"].map(|it| old.join(it)).into(),
            restore_points: Default::default(),
            left: vec![Left {
                thing: at("sub"),
                why: "the submodule isn't filled: why\nTo fill it: line".to_owned(),
            }],
            afterwards: Vec::new(),
            placed: std::collections::BTreeMap::new(),
            moved: std::collections::BTreeMap::new(),
            root_is_back: None,
        };

        let left = left_by(&ended);

        let lies = |name: &str, by_hand: &str| {
            let (stood, lies) = (dir.join(name), old.join(name));
            let [stood, lies] = [stood, lies].map(|at| at.display().to_string());
            let by_hand = by_hand.replace("<old>", &lies).replace("<at>", &stood);
            format!(
                "`{name}`: what somebody had or wrote there meanwhile lies at {lies} \
                 now{by_hand}\n    Once you need nothing from it, remove it"
            )
        };
        let within: Vec<_> = left.iter().map(|it| it.within(&dir).unwrap()).collect();
        assert_eq!(
            within,
            [
                "`changed`: left as it stands: it was changed".to_owned(),
                "`sub`: the submodule isn't filled: why\n    To fill it: line".to_owned(),
                lies("gone", "\n    To have it back: mv <old> <at>"),
                lies(
                    "there",
                    "\n    To compare the two: git diff --no-index <at> <old>"
                ),
                lies("folder", ""),
            ]
        );
        assert_eq!(left[0].within(&dir.join("elsewhere")), None);
        let for_good = Stays::is_for_good(&ended).unwrap();
        assert!(for_good.why.ends_with(": the disk is full"), "{for_good:?}");
    }

    #[test]
    fn a_run_is_ended_where_a_manifest_is_missing_and_nobody_can_say_whom_it_stops() {
        let weave = Weave::with_an_open_entry(false);
        std::fs::remove_file(weave.root.join("projects/demo/rwv.toml")).unwrap();

        meet(&weave.root, true).unwrap();

        assert_eq!(weave.open(), 0);
    }

    #[test]
    fn nothing_that_is_said_of_a_run_has_a_password_in_it() {
        const SAID: &str = "git can't reach https://a:made-up-password@h/x";
        const HIDDEN: &str = "git can't reach https://***@h/x";
        let store = StoreAt("lib/.git".into());
        let branch = RawRefName::new("new");
        let at = RefAt::Branch(BranchAt { store, branch });
        let (from, to) = (None, None);
        let not_back = NotBack {
            change: Change::Ref(Between { at, from, to }),
            why: WhyNotBack::Stays(SAID.to_owned()),
        };
        let stays = crate::writer::Stays {
            id: "an-id".to_owned(),
            was: None,
            why: vec![SAID.to_owned()],
            locked: None,
            kept: Kept::AsFile {
                file: "an-id.json".into(),
                why: "no room".to_owned(),
            },
            still_aside: Vec::new(),
        };
        let left = Left {
            thing: Thing::Checkout(CheckoutAt("lib".into())),
            why: SAID.to_owned(),
        };
        let hook = |why: &str, by_hand: &str| After {
            act: Act {
                does: Does::Hook(Hook {
                    at: CheckoutAt("lib".into()),
                    call: HookCall::PostCommit,
                }),
                by_hand: by_hand.to_owned(),
            },
            did: Did::Not(why.to_owned()),
            said: Said::default(),
        };
        let (fails, to_type) = (hook(SAID, "a line"), hook("it failed", SAID));
        let all = [
            ("what can't go back", not_back.to_string()),
            ("what a person ended", stays.to_string()),
            ("what was left", Stays::of(&left).why),
            ("what a plan leaves", left.to_string()),
            ("what is owed", said_of_owed("a run", &[&fails])),
            ("a hook", said_of_hooks(&[&fails])),
            ("what to type", said_to_type(&[&to_type])),
        ];
        let bare = all.iter().filter(|(_, said)| !said.contains(HIDDEN));
        assert_eq!(bare.collect::<Vec<_>>(), Vec::<&(&str, String)>::new());
    }
}
