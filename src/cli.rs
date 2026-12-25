//! CLI type definitions for the `rwv` binary.
//!
//! The [`Cli`] struct and every [`clap::Subcommand`]-derived enum live here so
//! they are reachable from integration tests and other binaries (e.g.
//! `generate-explain`) via `repoweave::cli::Cli`.  The argument dispatch that
//! consumes them is [`dispatch`], also in this module tree — `main.rs` is a
//! shim over [`dispatch::run`] and contains no logic. See [`dispatch`]'s and
//! [`consent`]'s doc comments for why the split falls there.

pub mod consent;
pub mod dispatch;
pub mod during_op;
pub mod operand;

use std::ffi::OsString;

use clap::{Args, Parser, Subcommand};
use clap_complete::Shell;

use crate::manifest;
use operand::Operand;

#[derive(Parser)]
#[command(name = "rwv", bin_name = "rwv", version = crate::rwv_version_with_build(), about = "A cross-repo workspace manager")]
pub struct Cli {
    /// Run as if rwv were started in <PATH>
    #[allow(rustdoc::invalid_html_tags)]
    #[arg(
        short = 'C',
        long = "cwd",
        value_name = "PATH",
        global = true,
        help_heading = "Global options"
    )]
    pub cwd_override: Option<Operand>,

    /// Address a workweave by name (<project>--<name>)
    #[allow(rustdoc::invalid_html_tags)]
    #[arg(
        short = 'w',
        long = "workweave",
        value_name = "PROJECT--NAME",
        global = true,
        help_heading = "Global options"
    )]
    pub workweave_flag: Option<String>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Args)]
pub struct ContinueConsent {
    /// With `--continue`, accept the conflict-marker lines a file marked resolved holds in this path of a repo, as a file that holds such lines on purpose does; repeat per path. Without it, a file marked resolved that still holds a marker refuses the resume
    #[arg(
        long = "allow-conflict-markers",
        value_name = "PATH",
        requires = "do_continue"
    )]
    pub allow_conflict_markers: Vec<String>,
    /// With `--continue`, end each write this operation began that a kill
    /// or a failed step cut short and that can no longer be finished (the
    /// checkout moved since): leave the checkout as it stands, keep what the
    /// write held as a restore point (`rwv restore-point list`), and go on.
    #[arg(long, requires = "do_continue")]
    pub abandon_interrupted: bool,
}

#[derive(Args)]
pub struct RepoSelectorArgs {
    /// Select the repos with this role. Repeat to union multiple roles. Combined as a union with --repo.
    #[arg(long = "role")]
    pub roles: Vec<String>,
    /// Select the repos matching this selector. Bare strings match exactly; `re:<pat>` matches as regex; `glob:<pat>` matches as glob. Repeat for union. Combined as a union with --role.
    #[arg(long = "repo")]
    pub repos: Vec<String>,
}

impl RepoSelectorArgs {
    pub fn parse_filter(
        &self,
    ) -> Result<crate::selector::RepoFilter, crate::selector::FilterError> {
        crate::selector::RepoFilter::parse(&self.roles, &self.repos)
    }
}

/// Every `<noun> <verb>` spelling a top-level command offers for `verb`: the
/// places a bare `rwv <verb>` was probably meant.
pub fn noun_spellings_of(verb: &str) -> Vec<String> {
    use clap::CommandFactory;
    Cli::command()
        .get_subcommands()
        .filter(|noun| noun.get_subcommands().any(|sub| sub.get_name() == verb))
        .map(|noun| format!("{} {verb}", noun.get_name()))
        .collect()
}

/// Where a project is set up, for a reader who typed `project` as a verb: rwv
/// has no project verb group, and the three places that create or configure
/// a project are named instead.
pub fn project_verb_pointer(name: &str) -> Option<String> {
    if let Some(removed) = crate::migrate::removed_spellings::verb_pointer(name) {
        return Some(removed);
    }
    let pointer = match name {
        "project" => Some(
            "rwv has no `project` verb: `rwv init` creates a project, `rwv clone \
             --init-manifest` starts one from a repo, and `rwv integration` sets its \
             integrations",
        ),
        "restore-point" => Some(
            "rwv has no `restore_point` verb: `rwv restore-point` lists, shows, restores, drops \
             and prunes the copies rwv keeps",
        ),
        "publish" => Some(
            "rwv has no `publish` verb: `rwv push` publishes the checked-out weave branch, \
             its members' branches and its record",
        ),
        "record" => Some(
            "rwv has no `record` verb: `rwv lock --commit` records the commits the members \
             stand at, and `rwv branch set-mode` records how a branch is used",
        ),
        _ => None,
    };
    pointer.map(str::to_owned)
}

/// The verbs `rwv --help` lists, under the workflow step each serves, in the
/// order the introduction walks them. The `rwv explain` index and
/// `docs/reference/cli.md` list the verbs in this order too.
pub const VERB_GROUPS: &[(&str, &[&str])] = &[
    ("Join a project", &["clone", "init", "adopt"]),
    ("Work", &["workweave", "status", "log", "branch", "switch"]),
    (
        "Take in newer work",
        &["pull", "sync", "fetch", "update", "cherry-pick"],
    ),
    ("Land", &["land", "lock"]),
    ("Publish", &["push"]),
    ("When an operation stops", &["abort", "restore-point"]),
    ("Take back a finished one", &["undo"]),
    ("Check the weave", &["doctor"]),
    (
        "Configure a project",
        &["member", "integration", "activate", "materialize"],
    ),
    ("Stop using rwv", &["leave"]),
    (
        "Agents and scripting",
        &["prime", "explain", "resolve", "completions", "setup"],
    ),
];

/// The `rwv` command as the binary runs it: the verbs listed under
/// [`VERB_GROUPS`], and `external` (the plugins found on `PATH`) after them.
pub fn command(external: Option<String>) -> clap::Command {
    use clap::CommandFactory;
    let base = Cli::command();
    let header = base.get_styles().get_header();
    let literal = base.get_styles().get_literal();
    let width = VERB_GROUPS
        .iter()
        .flat_map(|(_, verbs)| verbs.iter())
        .map(|verb| verb.len())
        .max()
        .unwrap_or(0);
    let mut groups = String::new();
    for (heading, verbs) in VERB_GROUPS {
        groups.push_str(&format!("{header}{heading}:{header:#}\n"));
        for verb in *verbs {
            let about = base
                .find_subcommand(verb)
                .and_then(clap::Command::get_about)
                .map(ToString::to_string)
                .unwrap_or_default();
            groups.push_str(&format!("  {literal}{verb:<width$}{literal:#}  {about}\n"));
        }
        groups.push('\n');
    }
    let template = format!(
        "{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{groups}{header}Options:{header:#}\n{{options}}\n\nRun `rwv <verb> --help` for a verb's options, or `rwv explain <verb>` for its reference page.{{after-help}}"
    );
    let cmd = base.help_template(template);
    match external {
        Some(section) => cmd.after_help(section),
        None => cmd,
    }
}

#[derive(Subcommand)]
pub enum Commands {
    /// Clone a project and each member at the commit `rwv.lock` pins
    ///
    /// A member the lock does not pin, or pins at a commit no ref reaches, is cloned at its
    /// declared branch's tip and listed; the exit status is then 3.
    Clone {
        /// Project to clone: a URL (`file://` for a local remote) or `<registry>/<owner>/<repo>` shorthand
        source: String,
        /// The directory to make the weave in, created when absent. Omitted, the weave is made in the working directory itself, not in a new directory named after the project as git's own clone makes one. A directory holding anything is refused
        dir: Option<std::path::PathBuf>,
        /// The repository holds no `rwv.toml`: write the skeleton one and the lock merge driver's attribute line, and commit those as one commit (the first, for an empty repository), then clone as usual. Refused for a repository that has an `rwv.toml`
        #[arg(long)]
        init_manifest: bool,
        /// With --init-manifest, the `history` the written `rwv.toml` records: linear, merge or ff-only, as `rwv init --history` takes it
        #[arg(
            long,
            value_enum,
            value_name = "linear|merge|ff-only",
            requires = "init_manifest",
            required_if_eq("init_manifest", "true")
        )]
        history: Option<crate::manifest::History>,
        /// Clone into a non-empty directory that is not a workspace
        #[arg(long)]
        allow_non_empty_dir: bool,
        /// The members to clone, for this run only: a member left out is recorded nowhere, so the next `rwv update` clones it. Every member when none is given
        #[command(flatten)]
        select: RepoSelectorArgs,
        /// Number of parallel per-repo workers. Default: min(nproc, 8). `-j 1` is explicit serial.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Emit per-repo outcomes, and the members left without a pin, as one JSON envelope once every repo is done, whatever `-j` is. See `rwv explain clone`.
        #[arg(long)]
        json: bool,
        /// Skip the integration install hooks (e.g., `npm install`, `uv sync`) of the activation a clone performs when no project is active; `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },

    /// Create a new project
    Init {
        /// Project name
        project: String,
        /// How a repo holding new work takes in when it lands: rebased (linear), merged (merge), or refused unless it fast-forwards (ff-only). Recorded as the project's top-level `history` in its first commit
        #[arg(long, value_enum, value_name = "linear|merge|ff-only")]
        history: crate::manifest::History,
        /// Provider in registry/owner format (e.g., github/myorg)
        #[arg(long)]
        provider: Option<String>,
        /// Create the project without selecting it: `.rwv-active` and the weave-root links stay with the project they present, and `rwv activate <project>` selects the new one later
        #[arg(long)]
        no_activate: bool,
        /// Make the repository already at `projects/<project>`, which holds no `rwv.toml`, the project: write the skeleton `rwv.toml` and the lock merge driver's attribute line into it and commit those, as `rwv clone --init-manifest` does for a cloned one
        #[arg(long, conflicts_with = "provider")]
        adopt_project_repo: bool,
    },

    /// Move a project of another weave, with its clones, into this one
    ///
    /// Its workweaves are re-pointed at this weave. A member this weave already holds a clone of keeps that clone, which must lack nothing the incoming one holds; the incoming clone stays where it is, for you to remove. `rwv abort` puts everything back.
    #[command(arg_required_else_help = true)]
    Adopt {
        /// Each project to adopt, by its directory in the other weave: `<weave>/projects/<name>`. Projects that share a member are adopted in one run
        #[arg(required_unless_present = "do_continue", value_name = "PROJECT_DIR")]
        dirs: Vec<std::path::PathBuf>,
        /// Finish the adoption in progress, from the plan its record holds
        #[arg(long = "continue", conflicts_with = "dirs")]
        do_continue: bool,
        /// Emit one `{ "$schema": ..., "source": ..., "projects": [...], "members": [...], "workweaves": [...] }` JSON envelope once the adoption is done. See `rwv explain adopt`.
        #[arg(long)]
        json: bool,
    },

    /// Stop using rwv and jj on repositories, and keep all work that stands
    ///
    /// Takes each repository with every checkout of it: a commit that only jj lists gets a
    /// branch, and then jj's own store and what rwv keeps beside git are removed. jj's log of
    /// operations goes for good, and so do the edits you threw away that jj still had. Run again, it finishes a run that was cut short.
    #[command(arg_required_else_help = true)]
    Leave {
        /// Each repository to leave: a member by its path below the weave root, or `projects/<name>` for a project repo
        #[arg(
            value_name = "REPO",
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        repos: Vec<crate::manifest::RepoOperand>,
        /// Leave every repository of the weave, those of all its projects, and remove rwv's log of operations and the lock's merge driver
        #[arg(long)]
        all: bool,
        /// Emit one JSON envelope once every repository is left. See `rwv explain leave`.
        #[arg(long)]
        json: bool,
    },

    /// Create, delete, or list workweaves
    #[command(arg_required_else_help = true)]
    Workweave {
        /// Hook mode: print only the workweave path to stdout (for Claude Code WorktreeCreate hook). An install hook that fails in the created workweave is a warning here, not a failure
        #[arg(long)]
        hook_mode: bool,
        /// Claude Code hook mode: read JSON from stdin, handle create/remove automatically. An install hook that fails in a created workweave is a warning, not a failure
        #[arg(long, conflicts_with = "hook_mode")]
        claude_hook: bool,
        #[command(subcommand)]
        action: Option<WorkweaveAction>,
    },

    /// Show each repo's state in this workspace
    Status {
        /// Output as JSON
        #[arg(long)]
        json: bool,
        /// List the repos `rwv.toml` names and whether each checkout is on disk, and read no checkout, lock or branch record: every repo's relation is `not-read` or `missing`
        #[arg(long)]
        manifest_only: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        selector: RepoSelectorArgs,
    },

    /// Show each repo's log, or what a weave branch's pins lack
    ///
    /// A bare `rwv log` is the VCS's log of HEAD in each repo. A RANGE is read
    /// in the VCS's own syntax in every repo, each endpoint resolving there as
    /// the VCS would resolve it: a repo where an endpoint names nothing prints
    /// `name no-such-branch` in its section, the others are still listed, and
    /// the exit is non-zero.
    ///
    /// `--against W` reads a weave branch's pins instead: per member, the
    /// commits HEAD reaches that W's pin for it does not, and in the project
    /// repo those W lacks. Run it from a feature to list what it has not
    /// landed, or address the workweave with `-w`.
    Log {
        /// A range in the VCS's own syntax (`feat-x..`, `main..feat-x`, `v1.2...`); with none, HEAD
        #[arg(
            value_parser = clap::builder::NonEmptyStringValueParser::new(),
            conflicts_with = "against"
        )]
        range: Option<String>,
        /// List the commits HEAD reaches that this weave branch's pins do not, per member, and in the project repo those the branch lacks
        #[arg(
            long,
            value_name = "BRANCH",
            value_parser = clap::builder::NonEmptyStringValueParser::new()
        )]
        against: Option<String>,
        /// Show each repo's diff from the common ancestor of its pin and HEAD instead of the commit listing, so a pin that moved on after HEAD forked is not shown as reversals
        #[arg(long, requires = "against")]
        diff: bool,
        /// Emit one `{ "$schema": ..., "repos": [...] }` JSON envelope. See `rwv explain log`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },

    /// Create, record, list, rename or delete weave branches
    ///
    /// Create a weave branch, record how one is used, list the weave branches with their
    /// records, rename one, or delete one.
    #[command(arg_required_else_help = true)]
    Branch {
        #[command(subcommand)]
        action: BranchAction,
    },

    /// Put the workspace on a weave branch, or detach it at a revision
    ///
    /// The project repo moves onto the branch and the members align to it. A recorded branch
    /// reopens bare; an unrecorded one is refused until `rwv branch set-mode` records it; one
    /// checked out in another workspace is refused. Aligning for the checked-out branch is `rwv
    /// update`.
    ///
    /// The project repo moves as the VCS moves it, carrying edits that the move
    /// does not overwrite, and every member it would move is judged first:
    /// nothing moves while any is refused. An uncommitted `rwv.toml` or
    /// `rwv.lock` is refused, and a checkout mid-operation. From a detached
    /// project repo, what it holds that no branch reaches is kept as a restore point
    /// first. `--detach` makes the workspace a detached one: every repo at the
    /// pins of the revision, and no record is written. A branch whose `rwv.toml`
    /// an earlier release wrote is switched onto and stops before the members
    /// (`rwv doctor --migrate`).
    #[command(arg_required_else_help = true)]
    Switch {
        /// The branch to switch to, local or on a remote as last fetched
        #[arg(value_name = "BRANCH", conflicts_with = "detach")]
        branch: Option<String>,
        /// Detach the workspace at this revision instead: every repo sits at the pins of its lock, and no record is written
        #[arg(long, value_name = "REV", conflicts_with = "branch")]
        detach: Option<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },

    /// Fetch, fast-forward the project branch, and update the members
    ///
    /// The project branch fast-forwards to its upstream and the members update to the lock it
    /// holds. A diverged branch is refused unless `--merge-upstream` merges it or `--reset-to-
    /// upstream` moves it to its upstream.
    Pull {
        /// Merge a diverged project branch with its upstream, first parent the upstream, merging each member whose pin both sides changed first, and recording the merged pins in the commit. Runs under an operation record: a conflict stops it, `--continue` resumes it, and `rwv abort` puts everything back
        #[arg(long)]
        merge_upstream: bool,
        /// Move the project branch to its upstream, keeping the tip it leaves in a restore point. Refused where the upstream is gone, a record lands into the branch, or the checkout has edits. A member's branch moves with `rwv update --remote --reset-to-upstream <repo>`
        #[arg(long)]
        reset_to_upstream: bool,
        /// With `--continue`, how to settle the `rwv.toml` the stop left, marking it resolved; refused where it was edited since
        #[arg(long, value_name = "SIDE", value_enum, requires = "do_continue")]
        keep: Option<crate::manifest_conflict::Side>,
        /// Resume the pull a conflict stopped, from the workspace it runs in
        #[arg(long = "continue")]
        do_continue: bool,
        #[command(flatten)]
        consent: ContinueConsent,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        selector: RepoSelectorArgs,
        /// Number of parallel per-repo workers. Default: min(nproc, 8). `-j 1` is explicit serial.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Emit one JSON envelope once every step is done, whatever `-j` is. See `rwv explain pull`.
        #[arg(long)]
        json: bool,
        /// Skip the integration install hooks (e.g., `npm install`, `uv sync`) of the activation an update performs when it selects the weave's only project; `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },

    /// Take the target's new work into this feature
    ///
    /// In a feature, each member takes in the branch it lands on, then the project branch
    /// takes in the target's tip, with the relock. A member with no new work follows forward;
    /// one holding new work is rebased or merged as the target's `history` setting says;
    /// work built on another lineage is refused before anything moves. `--from <branch>`
    /// merges that branch's history instead, in any weave branch.
    ///
    /// Examples:
    ///
    ///   rwv sync
    ///
    ///   rwv sync --history merge
    ///
    ///   rwv sync --from stable
    ///
    ///   rwv sync --reset-to-target github/o/app
    Sync {
        /// Merge this weave branch's history in for one run, as a merge commit, whatever the setting
        #[arg(long, value_name = "BRANCH", conflicts_with = "target")]
        from: Option<String>,
        /// Take in this branch instead of the record's target, for one run
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
        /// Move this repo's branch to the branch it lands on, keeping a restore point and listing the new work it drops; repeat per repo (`projects/<project>` for the project branch, to the target's tip with its lock)
        #[arg(long = "reset-to-target", value_name = "REPO")]
        reset_to_target: Vec<crate::manifest::RepoOperand>,
        /// What this branch took in of BRANCH by `rwv sync --target <BRANCH>`, or landed into it by `rwv land --target <BRANCH>`, for one run, is this branch's own now: the take is let go, and its commits are replayed as this branch's own. For a branch abandoned, or to land its work with this one's. Repeat per branch; refused for a branch this one shares nothing with so
        #[arg(long = "taken-own", value_name = "BRANCH")]
        taken_own: Vec<String>,
        /// BRANCH, taken in by `rwv sync --target <BRANCH>` or landed into by `rwv land --target <BRANCH>` for one run, has landed in the branch taken in by a way rwv did not see: squashed or rebase-merged on a host, or landed from another machine. Only this branch's own commits beyond what the two share are carried, and the tip that held the others is kept in a restore point. Repeat per branch; refused for a branch this one shares nothing with so
        #[arg(long = "taken-landed", value_name = "BRANCH")]
        taken_landed: Vec<String>,
        /// How a repo holding new work takes in, for this run, where the target records no `history` for it: linear, merge or ff-only. A value differing from a recorded one is refused
        #[arg(long, value_name = "HISTORY", value_enum)]
        history: Option<crate::manifest::History>,
        /// Emit the result as one JSON envelope: outcomes, placements, members, reports, advisories, refusals, and whether the sync completed. See `rwv explain sync`.
        #[arg(long)]
        json: bool,
        /// Align up to N members in parallel once the take-in is done. Default: 1 (serial), unlike the other per-repo verbs' min(nproc, 8): each checkout runs that repo's VCS hooks (for git: post-checkout), which may print to the terminal or prompt on it, so run side by side they would share it.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// With `--continue`, how to settle the `rwv.toml` the stop left, marking it resolved; refused where it was edited since
        #[arg(long, value_name = "SIDE", value_enum, requires = "do_continue")]
        keep: Option<crate::manifest_conflict::Side>,
        /// With `--continue`, take the branch of each repo whose replay result its record cannot account for (a plan edited by hand, a record file deleted, commits the replay did not make) as the integration's result, as it stands: the relock pins it, and no pin is moved by a guess at which commit became which. Journaled per repo with the tip it took
        #[arg(long, requires = "do_continue")]
        take_as_finished: bool,
        /// Resume a sync a conflict stopped, after resolving it; every parameter comes from the op record
        #[arg(long = "continue")]
        do_continue: bool,
        /// Then sync each workspace whose branch lands into this one, depth first, a branch before those landing into it; one that refuses or stops is reported and the branches beneath it are skipped, the rest go on. Each is that workspace's own sync, continued or aborted there
        #[arg(long, conflicts_with_all = ["from", "target", "reset_to_target", "taken_own", "taken_landed", "history", "do_continue", "json", "keep", "take_as_finished"])]
        recurse: bool,
        #[command(flatten)]
        consent: ContinueConsent,
    },

    /// Fetch every remote's branches and tags into each repo
    ///
    /// Remote branches that are gone are dropped. Moves no branch, checkout or lock, and
    /// reports what moved.
    Fetch {
        #[command(flatten)]
        selector: RepoSelectorArgs,
        /// Number of parallel per-repo workers. Default: min(nproc, 8). `-j 1` is explicit serial.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Emit per-repo results as one JSON envelope once every repo is done, whatever `-j` is. See `rwv explain fetch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },

    /// Clone missing members and align every repo to `rwv.lock`
    ///
    /// Writes no lock. With --remote, advance each repo to its branch HEAD on the remote and
    /// record the advanced tips in the lock (network bump; analogous to `cargo update` / `npm
    /// update`).
    Update {
        /// Advance each repo to its branch HEAD on the remote and record the advanced tips in the lock
        #[arg(long)]
        remote: bool,
        /// With --remote, merge each acted-on member branch that has diverged from its upstream, first parent the upstream. A branch no checkout has attached merges as refs, and the lock records the merge, which a checkout detached at a commit the merge holds follows, while a checkout on another branch refuses, naming `rwv update`; a member branch a commit of the project branch's unpushed range declares, which `push` publishes, named `--repo <repo>:<branch>`, merges as refs too, touching no working tree. Runs under an operation record: a conflict stops it, `--continue` resumes it, and `rwv abort` puts everything back
        #[arg(long, requires = "remote")]
        merge_upstream: bool,
        /// With --remote, move this member's branch to its upstream, keeping the tip it leaves in a restore point. `<repo>` moves the branch this workspace expects for that member; `<repo>:<branch>` moves that one other branch, which a commit of the project branch's unpushed range declares and no checkout holds, moved as refs. Repeat the flag per repo; refused where the upstream is gone, a record lands into the branch, or the checkout has edits
        #[arg(long, value_name = "REPO", requires = "remote")]
        reset_to_upstream: Vec<crate::manifest::ResetOperand>,
        /// With --remote, resume the update a conflict stopped, from the workspace it runs in
        #[arg(long = "continue", requires = "remote")]
        do_continue: bool,
        #[command(flatten)]
        consent: ContinueConsent,
        /// Record each member's committed HEAD although it has uncommitted changes to tracked files. The lock then pins a commit that does not hold those edits, so a clone from it reproduces the members without them
        #[arg(long, requires = "remote")]
        dirty: bool,
        /// Commit rwv.lock together with the integration files regenerated against the new tips, and with rwv.toml when it has uncommitted changes
        #[arg(long, requires = "remote")]
        commit: bool,
        /// Commit message for `--commit`, in place of the generated summary of which repos changed
        #[arg(short = 'm', long = "message", value_name = "MSG", requires = "commit")]
        message: Option<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        #[command(flatten)]
        selector: RepoSelectorArgs,
        /// Number of parallel per-repo workers. Default: min(nproc, 8). `-j 1` is explicit serial.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Emit per-repo outcomes as one JSON envelope once every repo is done, whatever `-j` is. See `rwv explain update`.
        #[arg(long)]
        json: bool,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },

    /// Port one project commit onto this feature
    ///
    /// Each member's change is copied, each dependency's pin carried, and the project change
    /// committed with the relock.
    ///
    /// The commit's lock is read against its parent's (`-m`'s parent for a merge). Each
    /// `owned` or `fork` member whose pin it moves gains copies of the commits of that
    /// range its branch lacks, oldest first, each recording the commit it copies; each
    /// `dependency` or `reference` member's new pin is carried by name. Then one project
    /// commit applies the commit's other project files and records the relock and the
    /// commit it mirrors. Changes the commit made to member entries or the top-level
    /// `history` are never ported: each is reported `not-ported` with its setter. Every
    /// refusal is reported before anything moves; a conflict stops the port until
    /// `--continue`, and `rwv abort` puts every repo back.
    ///
    /// Examples:
    ///
    ///   rwv cherry-pick 4f2a9c1
    ///
    ///   rwv cherry-pick 4f2a9c1 -m 1
    ///
    ///   rwv cherry-pick 4f2a9c1 --except github/o/lib
    #[command(name = "cherry-pick")]
    CherryPick {
        /// The project commit to port, as the project repo resolves it
        #[arg(value_name = "PROJECT-REV", required_unless_present = "do_continue")]
        rev: Option<String>,
        /// Pick a merge commit against its parent `<PARENT>` (numbered from 1), as the VCS's cherry-pick does
        #[arg(short = 'm', long = "mainline", value_name = "PARENT")]
        mainline: Option<usize>,
        /// Leave this member out of the port, recording its checked-out tip as `rwv lock` would, forward only; for a member ported by hand. Repeat per member
        #[arg(long = "except", value_name = "REPO")]
        except: Vec<crate::manifest::RepoOperand>,
        /// Emit what the port copied, carried and left as JSON. See `rwv explain cherry-pick`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// With `--continue`, how to settle the `rwv.toml` the check stopped
        #[arg(long, value_name = "SIDE", value_enum, requires = "do_continue")]
        keep: Option<crate::manifest_conflict::CheckedSide>,
        /// Resume a port a conflict stopped, after resolving it; every parameter comes from the op record
        #[arg(long = "continue")]
        do_continue: bool,
        #[command(flatten)]
        consent: ContinueConsent,
    },

    /// Land this feature into the branch its record lands into
    ///
    /// The work is composed in this workspace first: each member that holds work the
    /// branch it lands on lacks is integrated with that branch's tip as the target's
    /// `history` setting says (rebased under `linear`, merged under `merge`, refused under
    /// `ff-only`), the project branch with the target's tip likewise, then the lock records
    /// the result. Then each receiving branch and
    /// the target fast-forward where the target is checked out, that workspace aligns, and
    /// this workspace's members follow the target's new pins. Every refusal is reported
    /// before anything moves.
    ///
    /// Examples:
    ///
    ///   rwv land
    ///
    ///   rwv land --retire
    ///
    ///   rwv land --target stable
    ///
    ///   rwv land --allow-member-change github/o/lib
    Land {
        /// Land into this branch instead of the record's target, for one run
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
        /// Let the landing change the target's entry for this member: any field, its removal, or a backward pin; `projects/<project>` names the target's top-level `history`. Repeat per repo. A name the landing changes nothing for is refused. With `--continue`, adds to the names the landing started with
        #[arg(long = "allow-member-change", value_name = "REPO")]
        allow_member_change: Vec<crate::manifest::RepoOperand>,
        /// What this feature took in of BRANCH by `rwv sync --target <BRANCH>`, or landed into it by `rwv land --target <BRANCH>`, for one run, is this feature's own now, and lands as its own work. Repeat per branch; refused for a branch this one shares nothing with so. Where the branch has landed already by a way rwv did not see, `rwv sync --taken-landed <BRANCH>` first
        #[arg(long = "taken-own", value_name = "BRANCH")]
        taken_own: Vec<String>,
        /// How a repo holding work the branch it lands on lacks lands, for this run, where the
        /// target records no `history` for it: linear, merge or ff-only. A value differing
        /// from a recorded one is refused
        #[arg(long, value_name = "HISTORY", value_enum)]
        history: Option<crate::manifest::History>,
        /// Once the landing is done, remove the workweave and the feature's branches by
        /// the deletion rule: a branch holding anything not landed is kept and listed
        #[arg(long)]
        retire: bool,
        /// Emit per-repo outcomes as JSON. With `--continue`, the envelope carries a
        /// `resumed` field naming the phase the stopped landing had reached. See `rwv
        /// explain land`.
        #[arg(long)]
        json: bool,
        /// Run up to N per-repo steps in parallel. Default: 1 (serial), unlike the other per-repo verbs' min(nproc, 8): each repo's rebase, merge or fast-forward runs that repo's VCS hooks (for git: pre-rebase, post-checkout, post-rewrite, post-merge), which may print to the terminal or prompt on it, so run side by side they would share it.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// With `--continue`, how to settle the `rwv.toml` the stop left, marking it resolved; refused where it was edited since
        #[arg(long, value_name = "SIDE", value_enum, requires = "do_continue")]
        keep: Option<crate::manifest_conflict::Side>,
        /// With `--continue`, retire the workweave even if a checkout of it is detached
        /// holding commits no branch reaches, or a branch of it has not landed, as `rwv
        /// workweave delete --discard-unlanded` does: each is kept as a restore point first
        #[arg(long)]
        discard_unlanded: bool,
        /// With `--continue`, retire the workweave even if a repository nested in one of its
        /// checkouts holds what no remote is confirmed to have, edits included, for good, as
        /// `rwv workweave delete --discard-unpublished` does
        #[arg(long)]
        discard_unpublished: bool,
        /// With `--continue`, retire the workweave even if its root holds entries nothing
        /// declares disposable, as `rwv workweave delete --discard-unrecognized` does; no
        /// restore point is kept
        #[arg(long)]
        discard_unrecognized: bool,
        /// With `--continue`, take the branch of each repo whose replay result its record cannot account for (a plan edited by hand, a record file deleted, commits the replay did not make) as the integration's result, as it stands: the relock pins it, and no pin is moved by a guess at which commit became which. Journaled per repo with the tip it took
        #[arg(long, requires = "do_continue")]
        take_as_finished: bool,
        /// Resume a landing a conflict stopped, after resolving it; every parameter comes
        /// from the op record. `--project` asserts the recorded project and refuses another
        #[arg(long = "continue")]
        do_continue: bool,
        #[command(flatten)]
        consent: ContinueConsent,
    },

    /// Record each member's checkout as its pin, moving pins forward only
    ///
    /// A member with no pin keeps none, and one behind or diverged from its pin is refused,
    /// `--repo` included; `rwv member pin` moves a pin backward by name. No integration hooks
    /// fire; run `rwv materialize` after lock changes the workspace membership to refresh
    /// node_modules / .venv / etc.
    Lock {
        /// Record each member's committed HEAD although it has uncommitted changes to tracked files. The lock then pins a commit that does not hold those edits, so a clone from it reproduces the members without them
        #[arg(long)]
        dirty: bool,
        /// Record only the repos matching this selector; it narrows only, and moves no pin backward. Bare strings match exactly; `re:<pat>` matches as regex; `glob:<pat>` matches as glob. Repeat for union.
        #[arg(long = "repo", value_name = "REPO")]
        repos: Vec<String>,
        /// Commit rwv.lock after writing it, together with rwv.toml when it has uncommitted changes
        #[arg(long)]
        commit: bool,
        /// Commit message for `--commit`, in place of the generated summary of which repos changed
        #[arg(short = 'm', long = "message", value_name = "MSG", requires = "commit")]
        message: Option<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Plumbing: merge three rwv.lock files as the lock merge driver. This is the command `merge.rwv-lock.driver` names, which git runs from the project repo with the base, ours and theirs files it wrote: pins merge three-way, the result is written over OURS and the exit is 0; a merge it has to ask about writes both locks between conflict markers over OURS and exits 3, leaving rwv.lock conflicted. After any other status git merges the text itself
        #[arg(
            long = "merge-driver",
            num_args = 3,
            value_names = ["BASE", "OURS", "THEIRS"],
            conflicts_with_all = ["dirty", "repos", "commit", "message", "project"]
        )]
        merge_driver: Option<Vec<std::path::PathBuf>>,
    },

    /// Publish a weave branch: its members, its record, then the project branch
    ///
    /// Runs from any workspace on a recorded, named branch; never writes the lock. Pushes
    /// `owned` and `fork` members by default and a `dependency` or `reference` member only when
    /// named.
    Push {
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Print the push plan without executing
        #[arg(long)]
        dry_run: bool,
        /// Push this weave branch instead of the checked-out one, judging each member by the branch's record and lock as the refs hold them
        #[arg(long, value_name = "BRANCH")]
        branch: Option<String>,
        /// Replace this repo's diverged push branch, keeping the remote tip as a restore point and leasing the replacement to it. The repo is its workspace-relative path, or `projects/<name>` for the project repo; repeat the flag per repo. Never rewrites a branch some weave branch declares
        #[arg(long, value_name = "REPO")]
        overwrite: Vec<crate::manifest::RepoOperand>,
        /// Limit the push to repos with this role. Repeat to union multiple roles. Combined as a union with --repo. Naming a `dependency` or `reference` role pushes those members. With a selector the project branch and its record are pushed only when `projects/<name>` is named by --repo.
        #[arg(long = "role")]
        roles: Vec<String>,
        /// Limit the push to repos matching this selector. Bare strings match exactly; `re:<pat>` matches as regex; `glob:<pat>` matches as glob. Repeat for union. Combined as a union with --role. `projects/<name>` names the project repo.
        #[arg(long = "repo")]
        repos: Vec<String>,
        /// Number of parallel per-repo workers for the fetches and member pushes. Default: 1 (serial): every push authenticates and runs the repo's pre-push hook, so concurrent pushes would share one terminal's credential prompts and run those hooks side by side, and the default push set is already narrowed to writable roles. Project-repo push always runs serially as the last step.
        #[arg(short = 'j', long = "jobs")]
        jobs: Option<usize>,
        /// Emit the outcomes as one JSON envelope whose records carry a stable per-variant `kind`. See `rwv explain push`.
        #[arg(long)]
        json: bool,
    },

    /// Roll the operation in progress back in every workspace it touched
    ///
    /// A sync, landing, pull or update --remote that merges or resets, a cherry-pick, a member
    /// move or an adopt rolls back to its starting states; run it from any workspace the operation
    /// touched.
    ///
    /// The tip of each branch it resets, where nothing else reaches it, and
    /// the working copy of each checkout it cancels or discards edits in, are
    /// kept first, whoever made them, in one slot per branch and per checkout
    /// that the next abort overwrites, named with the command that shows them;
    /// what a slot held before stays in the VCS's history of the slot.
    Abort {
        /// End a landing whose target something else has moved since (another landing built on it, a commit, a branch deleted or checked out): its source is restored and its whole target left as it stands, each tip the landing wrote there first kept as a restore point where no branch reaches it, its starting states dropped. Refused where abort can restore the target.
        #[arg(long = "leave-target")]
        leave_target: bool,
        /// End the operation whose record this rwv cannot read: remove the record, the leases it holds on other workspaces and its landing claims, and move nothing back. Lists the repos it leaves stopped in a VCS operation and the starting states it leaves for `rwv doctor` to keep or drop. Refused where the record reads, which plain `rwv abort` restores from. An unfinished entry of the operation log that this rwv cannot read is dropped instead, and the operation is left.
        #[arg(long = "discard-unreadable-record", conflicts_with = "leave_target")]
        discard_unreadable_record: bool,
        /// End each write this operation began that a kill or a failed step
        /// cut short and that can no longer be finished (the checkout moved
        /// since): leave that checkout as it stands, keep what the write held
        /// as a restore point (`rwv restore-point list`), and restore the rest. Without it,
        /// abort restores every other checkout, keeps the record, and names
        /// that one.
        #[arg(long, conflicts_with = "discard_unreadable_record")]
        abandon_interrupted: bool,
        /// Emit one JSON envelope naming how the operation ended and which operation it was; the prose goes to standard error. See `rwv explain abort`.
        #[arg(long)]
        json: bool,
    },

    /// Take back the last finished verb, or the one a log entry names
    ///
    /// With no entry named, the newest finished verb this workspace ran that is not taken back yet.
    /// Every repo and file it changed goes back to how it was before it, or none does. An undo is
    /// an entry of the log too: undoing that one does the verb again. A verb that is not finished
    /// is ended by its `--continue` or by `rwv abort`.
    Undo {
        /// The entry to take back, by its id in `rwv undo --list`.
        #[arg(conflicts_with = "list")]
        entry: Option<String>,
        /// List the entries of the operation log, newest first, and undo nothing.
        #[arg(long)]
        list: bool,
        /// Judge the undo and say what it would do, and change nothing.
        #[arg(long, conflicts_with = "list")]
        dry_run: bool,
    },

    /// List, show, restore, drop or prune restore points
    ///
    /// rwv keeps a restore point before any step that would leave a commit or an edit unpreserved.
    #[command(arg_required_else_help = true)]
    RestorePoint {
        #[command(subcommand)]
        action: BackupAction,
    },

    /// Check the workspace for drift and convention violations
    ///
    /// Reports a checkout that disagrees with its pin, a missing ecosystem tool, a leftover
    /// operation or a stale generated file; `--fix` repairs what a verb can.
    Doctor {
        /// Zero exit iff every repo's tip matches its rwv.lock entry (for scripts and CI)
        #[arg(long)]
        locked: bool,
        /// Repair every finding whose `rwv explain <kind>` page marks it Auto-fixable. Never touches live changes marked for commit or live edits. Idempotent. Active-project scoped; use --all to widen.
        #[arg(long, conflicts_with = "locked")]
        fix: bool,
        /// Emit the findings as one JSON envelope whose records carry a stable per-variant `kind`. See `rwv explain doctor`.
        #[arg(long, conflicts_with_all = ["locked", "fix"])]
        json: bool,
        /// Scan all projects and run weave-wide checks (orphan detection, cross-project stale locks, etc.).
        /// By default only the active project is checked, in the workspace doctor runs in: a workweave
        /// reads itself, the primary reads itself and the project's workweaves. `--all` also reports
        /// the integration findings of the primary and of every workweave. In a workweave it reads
        /// the weave from the primary, so `--fix --all` refuses there.
        #[arg(long)]
        all: bool,
        /// With `--fix`, relink the workweave checkout at this path (repeatable) whose
        /// link dangles and whose pinned revision and branch are in no clone onto the
        /// workweave's branch created at the canonical clone's HEAD, keeping
        /// every file: the pinned commits are given up, and their changes
        /// stand as edits. Each checkout the run reports as
        /// `dangling-link-unfetched` prints the line naming it; a path that is no
        /// workweave checkout of the run refuses. Without this flag, `--fix` reports the checkout.
        #[arg(long, requires = "fix", value_name = "CHECKOUT")]
        abandon_lost_pins: Vec<Operand>,
        /// With `--fix`, release the landing claim or takeover guard at this path
        /// (repeatable) that this run reports as `claim-unreadable` and that still
        /// holds what it held when reported: a landing of another rwv release that
        /// holds it loses its claim. Each finding prints the line naming its
        /// path; a path that is none of them refuses. Without this flag, `--fix`
        /// reports them.
        #[arg(long, requires = "fix", value_name = "PATH")]
        release_unreadable_claims: Vec<Operand>,
        /// With `--fix`, release the landing claim and takeover guards on
        /// this target branch of the project that this run reports as
        /// `claim-unreadable` and that still hold what they held when
        /// reported, and no other claim: a landing of another rwv release
        /// that holds one loses its claim. The project is the one `--project`
        /// or the active project names.
        #[arg(long, requires = "fix", value_name = "TARGET", conflicts_with = "all")]
        release_unreadable_claims_on: Option<String>,
        /// With `--fix`, release the fetch, workweave-index or owned-digest claim file
        /// at this path, or the checkout hold on this checkout (repeatable), that this
        /// run reports as `claim-holder-unreachable` or `checkout-busy other-host`: a
        /// holder on a host this one cannot reach, which loses its claim if it still
        /// runs. A released checkout write then reads as `checkout-interrupted`. Each
        /// finding prints the line naming its path; a claim file that is none of
        /// them refuses. Without this flag, `--fix` reports them.
        #[arg(long, requires = "fix", value_name = "PATH")]
        release_unreachable_claims: Vec<Operand>,
        /// With `--fix`, first release what the workspace at this path, which
        /// is gone for good and which no index records, holds in the weave:
        /// every registration of a checkout under it, the leases and the
        /// landing claims of operations it owns. Refused for a path that is
        /// there, or at or under which an index records a workweave (its `rwv
        /// workweave delete` releases what it holds). Without this flag, `--fix` keeps
        /// them, and the starting states no readable record claims, for as long as
        /// the workspace cannot be read.
        #[arg(long, requires = "fix", value_name = "DIR")]
        forget_gone_workspace: Option<Operand>,
        /// With `--fix`, in the checkout at this path (repeatable), if its branch
        /// moved under it and it holds files both that move and an edit
        /// here changed, keep the working copy and the VCS's record of it as a restore point, point
        /// HEAD at the tip the files hold, and have the VCS merge the edits
        /// onto the branch; a file the merge does not resolve is left
        /// conflicted. Each such checkout prints the line naming it; a path that
        /// is no checkout of the run refuses. Without this flag, `--fix` writes nothing to
        /// such a checkout and names it.
        #[arg(long, requires = "fix", value_name = "CHECKOUT")]
        merge_edited_drift: Vec<Operand>,
        /// With `--fix`, in the checkout at this path (repeatable), which
        /// `--merge-edited-drift` would merge, point HEAD at the tip the files hold,
        /// have the VCS set the edits to those files aside, and check the branch
        /// out; the report prints the command that merges them back onto the moved
        /// tip. A checkout named by both flags refuses.
        #[arg(long, requires = "fix", value_name = "CHECKOUT")]
        set_aside_edited_drift: Vec<Operand>,
        /// With `--fix`, in the checkout at this path (repeatable), if its branch
        /// differs from its HEAD and its VCS holds no record of where it last stood,
        /// record that its files stand on the branch's tip, so every difference
        /// reads as an edit from then on. Nothing is written to the files.
        /// Use it where none of the differences is the move of the branch
        /// under the checkout; otherwise the move's reverse reads as an edit.
        /// Each such checkout prints the line naming it; a path that is no
        /// checkout of the run refuses. Without this flag, `--fix` writes nothing to such a
        /// checkout and names it.
        #[arg(long, requires = "fix", value_name = "CHECKOUT")]
        take_files_as_edits: Vec<Operand>,
        /// With `--fix`, end each write of rwv's own that a kill or a failed
        /// step cut short in a checkout of this workspace and that can no
        /// longer be finished (the checkout or its branch moved since):
        /// leave the checkout as it stands, keep everything it held as a
        /// restore point (`rwv restore-point list`), and remove the interruption, so the
        /// next verb reads the checkout afresh. Nothing is lost. Without this
        /// flag, `--fix` finishes what it can and names the rest.
        #[arg(long, requires = "fix")]
        abandon_interrupted: bool,
        /// With `--fix`, remove each key the project's `rwv.toml` holds that
        /// this rwv does not take, keeping the checkout as a restore point
        /// first and committing only that removal. A key may be one a newer
        /// rwv wrote: removing it discards what it said. Without this flag,
        /// `--fix` leaves every such key where it stands and names it.
        #[arg(long, requires = "fix")]
        drop_unknown_keys: bool,
        /// With `--fix`, remove each ref below `refs/rwv/` that this rwv
        /// did not file, keeping the commit it points at as a restore point
        /// where no branch reaches it. A ref may be one a newer rwv filed:
        /// removing it discards what it recorded. Without this flag, `--fix`
        /// leaves every such ref where it stands and names it.
        #[arg(long, requires = "fix")]
        drop_unrecognized_refs: bool,
        /// Filter the report to the named finding kind (repeatable). Kind names are the wire spellings `--json` emits for violations and integration issues (e.g. `alignment`, `orphaned-starting-state`, `tool-missing`); an unknown name refuses, listing the valid set. Kinds whose classes normally collapse to a per-class count line render itemized under the filter — this is the drill-down. With `--fix`, only findings of the named kinds are repaired. The exit code reflects the filtered view; with `--json`, any finding in it exits non-zero, warnings included.
        #[arg(long = "kind", value_name = "KIND", conflicts_with = "locked")]
        kind: Vec<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Migrate state an earlier release wrote, in every project and every workweave of the weave: run from the primary or from inside any workweave. Prints a line per site migrated and the line to run for what only you can decide; refuses, writing nothing, where state older than this release migrates stands. Takes no other flag. See `rwv explain unmigrated`.
        #[arg(
            long,
            conflicts_with_all = [
                "locked", "fix", "json", "all", "abandon_lost_pins",
                "release_unreadable_claims", "release_unreadable_claims_on",
                "release_unreachable_claims", "forget_gone_workspace",
                "merge_edited_drift", "set_aside_edited_drift", "take_files_as_edits",
                "abandon_interrupted", "drop_unknown_keys", "drop_unrecognized_refs",
                "kind", "project",
            ]
        )]
        migrate: bool,
    },

    /// Add, remove, pin or configure a member repo
    ///
    /// Add a repo to the active project, remove one, pin one at a commit, or change a member's
    /// role or submodule setting.
    Member {
        #[command(subcommand)]
        action: MemberAction,
    },

    /// Turn an integration on or off, or set one of its keys
    ///
    /// A key is set in the integration's table in the project's `rwv.toml`.
    #[command(arg_required_else_help = true)]
    Integration {
        #[command(subcommand)]
        action: IntegrationAction,
    },

    /// Make a project the active one and run its install hooks
    ///
    /// Switches `.rwv-active`, surfaces weave-root symlinks, then runs integration install
    /// hooks like `npm install` / `uv sync` / `cargo fetch`. Moves no checkout: a member the
    /// project shares with the active project that holds edits or is not aligned for it refuses
    /// the activation; `--update` aligns first.
    Activate {
        /// Project name
        project: String,
        /// Align the project's members as `rwv update` does before activating, instead of refusing over a shared member that is not aligned for it. A shared member holding edits still refuses
        #[arg(long)]
        update: bool,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`) for fast context-switch; `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },

    /// Settle drift and run install hooks for the presented project
    ///
    /// Cleans up disabled integrations, repairs missing weave-root symlinks, and runs
    /// integration install hooks for the project this checkout already presents, without
    /// selecting anything. Hooks materialize; they never move a pin.
    Materialize {
        /// Consent to discarding the current content of drifted rwv-attested generated files and regenerating them from the current inputs
        #[arg(long, conflicts_with = "adopt_drifted")]
        regenerate_drifted: bool,
        /// Consent to recording drifted rwv-attested generated files' current content as the accepted generation
        #[arg(long)]
        adopt_drifted: bool,
        /// Consent to unlinking weave-root symlinks at names the active project no longer declares (the files they point at are untouched)
        #[arg(long)]
        remove_undeclared_links: bool,
    },

    /// Print workspace context for an agent's system prompt
    Prime {
        /// Always emit output, even when CWD is not inside a weave or workweave
        #[arg(long)]
        no_suppress: bool,
    },

    /// Print the reference page for a verb, refusal or finding
    ///
    /// With no argument, lists every verb it serves. A verb's page gives its purpose,
    /// invocation, output and the URL of its JSON Schema.
    Explain {
        /// A verb, a verb and its sub-verb, or a refusal or finding token. Omit to list explainable verbs.
        words: Vec<String>,
        /// Print each JSON Schema the verb's bundle names in full, in place of its URL
        #[arg(long)]
        schema: bool,
    },

    /// Print the weave root path
    Resolve,

    /// Generate shell completions
    Completions {
        /// Shell to generate completions for
        shell: Shell,
    },

    /// Register Claude Code hooks and settings for this user
    Setup {
        #[command(subcommand)]
        action: SetupAction,
    },

    // External subcommand fallthrough — see plugins.rs. clap routes any
    // subcommand this enum does NOT match into `External`, so core verbs
    // above always win (the "builtin first" invariant): the plugin path is
    // unreachable for a name clap already knows. The captured vec holds the
    // verb (element 0) and its remaining args in order, preserving `--`,
    // repeated flags, and anything else the plugin needs verbatim.
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Subcommand)]
pub enum BackupAction {
    /// List each repo's restore points, marking redundant ones and each mark (`rebased`, `superseded`, and abort's slots), each with the commits only it holds
    List {
        /// Emit one `{ "$schema": ..., "repos": [...] }` JSON envelope. See `rwv explain restore-point`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Drop the named restore points of one repo, or with `--all` every restore point of it, printing each tip. Refused where it would leave a commit some project's live lock pins reached by no branch, remote-tracking branch or restore point
    #[command(
        group(clap::ArgGroup::new("which").required(true).args(["names", "all"])),
        override_usage = "rwv restore-point drop <REPO> <NAMES>...\n       rwv restore-point drop <REPO> --all"
    )]
    Drop {
        /// The repo: its workspace-relative path, or `projects/<name>` for the project repo
        repo: crate::manifest::RepoOperand,
        /// Restore points to drop, as `rwv restore-point list` names them
        names: Vec<String>,
        /// Drop every restore point of the repo instead of naming them
        #[arg(long)]
        all: bool,
        /// Drop a restore point that is the only home of versions rwv kept for you (set-aside edits, a carry's kept versions). A restore point a checkout's interrupted or stopped operation names is never dropped
        #[arg(long)]
        dropping_kept_versions: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Show the paths a restore point holds, each with how it differs from what stands in this workspace's checkout, and the commits it holds that no branch reaches; or, with a path, one version of it as the checkout would write it
    #[command(
        override_usage = "rwv restore-point show <REPO> <NAME>... [--history]\n       rwv restore-point show <REPO> <NAME> [--next-commit | --carried] -- <PATH>"
    )]
    Show {
        /// The repo: its workspace-relative path, or `projects/<name>` for the project repo
        repo: crate::manifest::RepoOperand,
        /// The restore point, as `rwv restore-point list` names it; several are shown one after another
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
        /// Print the version the restore point recorded for the next commit, not the file
        #[arg(long, conflicts_with = "carried", requires = "path")]
        next_commit: bool,
        /// Print the version a carry planned for the path (a carry's restore point only)
        #[arg(long, requires = "path")]
        carried: bool,
        /// The path, relative to the repo's top, whose version to print
        #[arg(last = true, num_args = 0..=1)]
        path: Option<String>,
        /// Emit one `{ "$schema": ..., "path": ..., "restore_points": [...] }` JSON envelope of what each restore point holds. Not with a path, whose version is printed as it stands. See `rwv explain restore-point`.
        #[arg(long, conflicts_with = "path")]
        json: bool,
        /// List each value the restore point's slot has held, newest first, each with when the store took it and the verb that wrote it, instead of what it holds now. A slot such as an abort's `<branch>/aborted` keeps one value, and the next abort replaces it; this shows the ones it replaced, for as long as the store keeps them
        #[arg(long, conflicts_with_all = ["path", "next_commit", "carried"])]
        history: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Put back versions a restore point holds in this workspace's checkout, first keeping what stands as a new restore point; a path changed since then is left and named, never overwritten. `--whole` puts back the whole checkout as it stood when the restore point was taken, detached where it was taken; it is also the way to walk away from an operation that restore point belongs to, in any state
    #[command(
        group(clap::ArgGroup::new("how").args(["whole", "next_commit"]).multiple(false)),
        override_usage = "rwv restore-point restore <REPO> <NAME> [--next-commit] [--merge] [--resolve] [-- <PATHS>...]\n       rwv restore-point restore <REPO> <NAME> --whole"
    )]
    Restore {
        /// The repo: its workspace-relative path, or `projects/<name>` for the project repo
        repo: crate::manifest::RepoOperand,
        /// The restore point, as `rwv restore-point list` names it
        name: String,
        /// Put back the versions recorded for the next commit, leaving the files as they stand
        #[arg(long)]
        next_commit: bool,
        /// Merge each version onto what stands, the restore point's own base as the base, leaving a conflict as a conflict
        #[arg(long, conflicts_with = "whole")]
        merge: bool,
        /// Write a path that stands conflicted, replacing its conflict
        #[arg(long, conflicts_with = "whole")]
        resolve: bool,
        /// Put back every file and next-commit version, remove every entry the restore point lacks, and stand detached where the restore point was taken
        #[arg(long, conflicts_with = "paths")]
        whole: bool,
        /// Paths, relative to the repo's top; without them, every path the restore point holds that differs
        #[arg(last = true)]
        paths: Vec<String>,
        /// Emit one JSON envelope of the restore point that keeps what stood, the paths written and the paths left. See `rwv explain restore-point`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Fetch every remote of every repo with pruning, then drop each restore point a branch or remote-tracking branch reaches in full. Refused where it would leave a live pin unreachable
    Prune {
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum BranchAction {
    /// List the weave branches with their records, marking a conflicted or unreadable record, a target that is gone and a record no remote holds yet
    List {
        /// Emit one `{ "$schema": ..., "branches": [...] }` JSON envelope. See `rwv explain branch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Record how a weave branch is used: `feature` work onto a target branch, or `declared`. Writes the record and moves no branch; where this workspace has the branch checked out its members re-align to the new record, another workspace on it is not touched, and a record that is already as asked changes nothing.
    ///
    /// Without a branch name the project repo's checked-out branch is recorded.
    /// `feature` takes `--target`, the branch the feature lands into, which
    /// must have a record of its own: the target's mode is stored with the
    /// feature's record. `declared` takes no `--target`.
    ///
    /// `[BRANCH]` is the branch to record, the checked-out one when omitted;
    /// `<feature|declared>` is its mode.
    #[command(override_usage = "rwv branch set-mode [OPTIONS] [BRANCH] <feature|declared>")]
    SetMode {
        #[arg(num_args = 1..=2, value_names = ["BRANCH", "MODE"], required = true, hide = true)]
        words: Vec<String>,
        /// With `feature`: the branch the feature lands into
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
        /// Emit one `{ "$schema": ..., "branch": ..., "record": ... }` JSON envelope. See `rwv explain branch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Record how the checked-out weave branch accepts landings: its top-level `history`, or with `--repo` one member's, which overrides the top-level one for that member. Commits only this change
    ///
    /// `linear` fast-forwards, else rebases onto the receiving branch;
    /// `merge` fast-forwards, else makes a merge commit; `ff-only` lands only
    /// by fast-forward. No value is the default. `--unset` removes the key: a
    /// member's then follows the top-level setting. Other edits to `rwv.toml`
    /// stay uncommitted where they are.
    #[command(override_usage = "rwv branch set-history [OPTIONS] <linear|merge|ff-only|--unset>")]
    SetHistory {
        /// The setting to record
        #[arg(
            value_enum,
            required_unless_present = "unset",
            conflicts_with = "unset"
        )]
        history: Option<manifest::History>,
        /// Remove the setting instead
        #[arg(long)]
        unset: bool,
        /// The member whose own setting to write, as its workspace-relative path; `projects/<name>` names the top-level setting, as no `--repo` does
        #[arg(long, value_name = "REPO")]
        repo: Option<crate::manifest::RepoOperand>,
        /// Emit one `{ "$schema": ..., "key": ..., "history": ... }` JSON envelope. See `rwv explain branch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Rename the project repo's checked-out branch, and in a feature its `owned` and `fork` members' branches of the same name; the record, its stored entries, every record that lands into it and the workspace's aligned branch follow. A declared-mode project branch can be renamed; a member branch some live weave branch declares cannot
    ///
    /// Each renamed branch stops taking in from the remote branch it did, and
    /// each old remote branch is reported as left, with the command that
    /// deletes it once landed. A `<new>` that exists locally, or on a remote as
    /// last fetched, is refused unless `--adopt` names the remote's.
    Rename {
        /// The new name of the checked-out project branch
        new: String,
        /// Take up a branch a remote already has under `<new>` (a rename made on the forge, or on another machine): each renamed branch takes in from the remote's `<new>`. Refused where the two have diverged
        #[arg(long)]
        adopt: bool,
        /// Emit one `{ "$schema": ..., "from": ..., "to": ... }` JSON envelope. See `rwv explain branch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Create a weave branch, record it, and switch the workspace to it: bare, a feature onto the checked-out branch; `--target <TARGET>`, a feature onto `<TARGET>`; `--declared`, a branch whose members follow its own entries. The branch starts at `--at`, else at the checked-out commit (a bare create or `--target`: at the tip of the branch it lands into)
    ///
    /// The workspace switches as the VCS's own branch creation does, carrying
    /// uncommitted edits, an uncommitted `rwv.toml` included, and an
    /// uncommitted `rwv.lock` too where the branch starts at the checked-out
    /// commit. From a detached project repo a spelling is required and the
    /// branch starts at its HEAD. A feature's `owned` and `fork` members get
    /// branches of the same name at their pins. A name any repo of the
    /// workspace already has is refused, nothing created.
    Create {
        /// The new branch
        branch: String,
        /// Record it as a feature that lands into `<TARGET>`, which must itself have a record
        #[arg(long, value_name = "TARGET", conflicts_with = "declared")]
        target: Option<String>,
        /// Record it as `declared`: its members follow the branches its own `rwv.toml` entries declare
        #[arg(long)]
        declared: bool,
        /// Declare an existing branch for a member, in the branch's first commit: `<member>=<branch>`, the whole remainder being the branch name; repeat per member
        #[arg(long, value_name = "MEMBER=BRANCH")]
        set_branch: Vec<String>,
        /// Create a branch and declare it for a member, in the branch's first commit: `<member>=<branch>`, the whole remainder being the branch name; repeat per member
        #[arg(long, value_name = "MEMBER=BRANCH")]
        set_new_branch: Vec<String>,
        /// Start the branch a `--set-branch` or `--set-new-branch` names for the same member at this revision: `<member>=<rev>`; repeat per member
        #[arg(long, value_name = "MEMBER=REV")]
        pin: Vec<String>,
        /// Start the branch at this revision
        #[arg(long, value_name = "REV")]
        at: Option<String>,
        /// Emit one `{ "$schema": ..., "branch": ..., "record": ..., "at": ... }` JSON envelope. See `rwv explain branch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Delete a weave branch and the branches that belong to it, by the deletion rule: each is deleted when everything on it has landed on the branch it lands into and no live lock pins a commit only it reaches; the rest survive, listed with why, and the exit status is 3. A declared branch never belongs
    ///
    /// The branch it lands into is the record's target, or `--target`, which
    /// a branch that is not a feature needs. A branch checked out anywhere is
    /// refused, and so is one other branches' records land into.
    Delete {
        /// The branch to delete; it may exist only on a remote, as last fetched
        branch: String,
        /// The branch whose commits count as having landed; the record's target when omitted
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
        /// Also delete a branch that has not landed, after keeping its tip as a restore point. Confirms the work merged elsewhere or abandoned; lifts only that clause of the rule
        #[arg(long)]
        discard_unlanded: bool,
        /// Also delete each push branch of what belongs that has landed on the target's remote-tracking branch
        #[arg(long)]
        delete_remote: bool,
        /// Also delete this repo's push branch, landed or not, after keeping its tip as a restore point. The repo is its workspace-relative path, or `projects/<name>` for the project repo; repeat the flag per repo. Needs `--discard-unlanded`
        #[arg(long, value_name = "REPO", requires = "discard_unlanded")]
        delete_remote_unlanded: Vec<crate::manifest::RepoOperand>,
        /// Emit one `{ "$schema": ..., "deleted": [...], "survivors": [...] }` JSON envelope. See `rwv explain branch`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum IntegrationAction {
    /// Turn an integration on or off. Turning it on authors the managed files it declares; turning it off strips what it authored. The commit carries those files with the setting
    SetEnabled {
        /// The integration, as `[integrations.<name>]` names it
        name: String,
        /// `true` turns it on; `false` turns it off
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Swap one integration for its rival in one commit: turn `<from>` off and `<to>` on, carrying each one's managed files
    Swap {
        /// The enabled integration to turn off, as `[integrations.<name>]` names it
        from: String,
        /// The rival to turn on in its place
        to: String,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Set one key of an integration's table, other than `enabled`, or with `--unset` remove it, so the integration's default applies
    #[command(override_usage = "rwv integration set [OPTIONS] <NAME> <KEY> <VALUE|--unset>")]
    Set {
        /// The integration, as `[integrations.<name>]` names it
        name: String,
        /// The key, as the integration's reference page names it
        key: String,
        /// The value, a TOML value: quote a string (`'"sccache"'`) and bracket a list (`'["a.json"]'`)
        #[arg(required_unless_present = "unset", conflicts_with = "unset")]
        value: Option<String>,
        /// Remove the key instead, whatever it holds
        #[arg(long)]
        unset: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
}

#[derive(Subcommand)]
pub enum MemberAction {
    /// Add a repo to the active project
    Add {
        /// Repository URL (`file://` for a local remote) or registry
        /// shorthand such as `github/owner/repo`; with --adopt, the path of an
        /// existing clone; with --new, a creation address: a bare registry
        /// name, or `registry/owner/repo`
        url: String,
        /// Role for the repo (`owned` when not given)
        #[arg(long, value_enum)]
        role: Option<manifest::Role>,
        /// Create a new repo instead of cloning: the argument is a creation
        /// address, not a URL or path
        #[arg(long, conflicts_with = "adopt")]
        new: bool,
        /// Register an existing clone instead of cloning: the argument is its
        /// path, relative paths resolving against the invocation directory, and
        /// its position under the weave root is the path recorded. The URL is
        /// read from its remote; a clone with several remotes refuses
        #[arg(long)]
        adopt: bool,
        /// Record `recurse-submodules = false` for the member: new checkouts of
        /// it leave its submodules uninitialized
        #[arg(long)]
        no_recurse_submodules: bool,
        /// A creation parameter as NAME=VALUE (repeatable). See `rwv explain member`
        /// for what each registry declares. Only meaningful with --new.
        #[arg(long = "param", value_name = "NAME=VALUE", requires = "new")]
        params: Vec<String>,
        /// Creation parameters as one JSON object of string values, e.g.
        /// '{"root": "/srv/repos"}'. A name given both here and via --param refuses.
        /// Only meaningful with --new.
        #[arg(long = "params-json", value_name = "JSON", requires = "new")]
        params_json: Option<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Remove a repo from the active project
    Remove {
        /// The repo to remove, by the path `rwv.toml` lists it at
        #[arg(value_name = "REPO")]
        path: String,
        /// Delete the clone directory
        #[arg(long)]
        delete: bool,
        /// With `--delete`, remove the clone even if other projects still reference it
        #[arg(long, requires = "delete")]
        delete_shared_clone: bool,
        /// With `--delete`, remove the clone with what its stores, nested ones included, hold
        /// that no remote is confirmed to have, a remote that does not answer counting as
        /// having nothing more than it last gave; each such thing is listed before the clone
        /// goes. No restore point is kept: it would go with the store
        #[arg(long, requires = "delete")]
        discard_unpublished: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Move members to another project in one operation: each entry and its pin are copied as they stand into the destination and removed from the source, as two commits an abort puts back together. The clone stays where it is. A stop is resumed with `--continue`
    Move {
        /// Paths of the repos to move, as `rwv.toml` lists them
        #[arg(
            required_unless_present = "do_continue",
            conflicts_with = "do_continue"
        )]
        repos: Vec<String>,
        /// The project to move them to
        #[arg(
            long,
            required_unless_present = "do_continue",
            conflicts_with = "do_continue"
        )]
        to: Option<String>,
        /// Resume the move a stop left, from the workspace it runs in
        #[arg(long = "continue")]
        do_continue: bool,
        /// With `--continue`, end each write this move began that a kill or a
        /// failed step cut short and that can no longer be finished (the
        /// checkout moved since): leave the checkout as it stands, keep what
        /// the write held as a restore point (`rwv restore-point list`), and go on.
        #[arg(long, requires = "do_continue")]
        abandon_interrupted: bool,
        /// Move them out of this project instead of the active project (does not change `.rwv-active`)
        #[arg(long, conflicts_with = "do_continue")]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long, conflicts_with = "do_continue")]
        no_materialize: bool,
        /// Emit one `{ "$schema": ..., "from": ..., "to": ..., "moved": [...] }` JSON envelope once the move is done. See `rwv explain member`.
        #[arg(long)]
        json: bool,
    },
    /// Change a repo's role in the active project, and settle its files for it
    SetRole {
        /// Path of the repo, as `rwv.toml` lists it
        repo: String,
        /// The role to give it
        #[arg(value_enum)]
        role: manifest::Role,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Pin a member at a commit of your choosing, forward or backward, and align it to the pin
    Pin {
        /// Path of the repo, as `rwv.toml` lists it
        repo: String,
        /// The commit to pin: a commit id, or a tag or branch name that resolves to one here. Where the member follows a declared branch, the branch or its upstream must reach it
        rev: String,
        /// Commit `rwv.lock` after writing it, together with `rwv.toml` when it has uncommitted changes
        #[arg(long)]
        commit: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Declare the branch a member follows, and pin the member on it
    SetBranch {
        /// Path of the repo, as `rwv.toml` lists it
        repo: String,
        /// The branch to declare. It must exist, locally or on a remote as last
        /// fetched, unless `--new` creates it
        branch: String,
        /// Create the branch, which must exist nowhere: at the member's pin, or
        /// at `--at`
        #[arg(long)]
        new: bool,
        /// Pin the member at this commit of the branch, or of its upstream, instead
        /// of at the branch's tip; with `--new`, create the branch there
        #[arg(long, value_name = "REV")]
        at: Option<String>,
        /// Set the member's url as `member set-url` does, in the same commit
        #[arg(long)]
        url: Option<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Keep the commits only this branch holds on a member's shared branch on a branch of the member's own
    ///
    /// On a declared branch, a member whose checkout carries commits only this branch holds, on a
    /// branch other live weave branches declare too, is given a branch named after this one at
    /// those commits; its checkout moves onto it, its entry declares it and its pin records it, in
    /// one commit. The shared branch goes back to the newest commit something else holds, its old
    /// tip kept as a restore point. Every named member is judged before anything changes
    SplitBranch {
        /// Paths of the members to split, as `rwv.toml` lists them
        #[arg(required = true, value_name = "REPO")]
        repos: Vec<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Change a member's url, and relink the branch the member sits on to the new url's remote; for `projects/<name>`, record the remote at the url as the project repo's url remote
    SetUrl {
        /// Path of the repo, as `rwv.toml` lists it, or `projects/<name>` for the project repo
        repo: String,
        /// The new url
        url: String,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Re-key a member's entry to the path its url places it at and move its clone there, carrying the pin; where the clone already stands there, only the entry moves
    Place {
        /// Path of the repo, as `rwv.toml` lists it
        repo: String,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
    /// Say whether new checkouts of a repo populate its submodules
    SetRecurseSubmodules {
        /// Path of the repo, as `rwv.toml` lists it
        repo: String,
        /// `true` populates the submodules a checkout records; `false` leaves
        /// them uninitialized
        #[arg(action = clap::ArgAction::Set)]
        recurse: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`); `rwv materialize` runs them later
        #[arg(long)]
        no_materialize: bool,
    },
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
pub enum WorkweaveAction {
    /// Create a workweave, or open or detach one, from the workspace the verb runs in. That workspace is provenance only: it does not switch, and its uncommitted files stay where they are, reported
    ///
    /// With no branch flag the workweave holds a feature under the minted
    /// name `<project>--<ww>`, onto the branch the workspace has checked out,
    /// never published. `--new-branch <BRANCH>` creates `<BRANCH>` as `branch create`
    /// does; `--branch <BRANCH>` opens `<BRANCH>` by its record, a branch another
    /// workspace has checked out refused; `--detach <rev>` makes a detached
    /// workspace at any revision and writes no record. Re-running an
    /// identical spelling on a clean workweave returns it, reported; any
    /// difference is refused and changes nothing.
    Create {
        /// Workweave name, or the `-w` address `<project>--<name>` of this project
        name: String,
        /// Create this weave branch for the workweave, as `branch create` creates one
        #[arg(
            long,
            value_name = "BRANCH",
            conflicts_with_all = ["branch", "detach"]
        )]
        new_branch: Option<String>,
        /// Open this weave branch by its record. A branch with no record is refused until `rwv branch set-mode` records it; a branch checked out in another workspace is refused
        #[arg(long, value_name = "BRANCH", conflicts_with = "detach")]
        branch: Option<String>,
        /// Make a detached workspace at this revision: every repo sits at the pins of its lock, a branch another workspace has checked out included, and no record is written
        #[arg(
            long,
            value_name = "REV",
            conflicts_with_all = ["target", "declared", "at", "set_branch", "set_new_branch", "pin"]
        )]
        detach: Option<String>,
        /// Record the created branch as a feature that lands into `<TARGET>`, which must itself have a record
        #[arg(
            long,
            value_name = "TARGET",
            conflicts_with_all = ["declared", "branch"]
        )]
        target: Option<String>,
        /// Record the created branch as `declared`: its members follow the branches its own `rwv.toml` entries declare
        #[arg(long, conflicts_with = "branch")]
        declared: bool,
        /// Declare an existing branch for a member, in the branch's first commit: `<member>=<branch>`, the whole remainder being the branch name; repeat per member
        #[arg(
            long,
            value_name = "MEMBER=BRANCH",
            conflicts_with_all = ["branch", "detach"]
        )]
        set_branch: Vec<String>,
        /// Create a branch and declare it for a member, in the branch's first commit: `<member>=<branch>`, the whole remainder being the branch name; repeat per member
        #[arg(
            long,
            value_name = "MEMBER=BRANCH",
            conflicts_with_all = ["branch", "detach"]
        )]
        set_new_branch: Vec<String>,
        /// Start the branch a `--set-branch` or `--set-new-branch` names for the same member at this revision: `<member>=<rev>`; repeat per member
        #[arg(
            long,
            value_name = "MEMBER=REV",
            conflicts_with_all = ["branch", "detach"]
        )]
        pin: Vec<String>,
        /// Start the branch at this revision
        #[arg(long, value_name = "REV", conflicts_with_all = ["branch", "detach"])]
        at: Option<String>,
        /// The exact path to place the workweave at.
        ///
        /// Recorded in the registry and used as given; there is no default.
        /// Absolute paths are used as-is; relative paths resolve against the
        /// invocation directory. Useful for big-disk workweaves, tmpfs
        /// experiments, or one-off placements. Refused together with
        /// `--basedir`.
        #[arg(long, conflicts_with = "basedir")]
        dir: Option<Operand>,
        /// The directory to place the workweave under for this invocation,
        /// in place of the recorded default (`rwv workweave
        /// set-default-create-basedir`). The workweave lands at
        /// `<basedir>/<project>--<name>`. Refused together with `--dir`.
        #[arg(long)]
        basedir: Option<Operand>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
        /// Skip integration install hooks (e.g., `npm install`, `uv sync`) in the new workweave; `rwv materialize` inside it runs them later
        #[arg(long)]
        no_materialize: bool,
        /// Emit one JSON envelope naming the workweave's identity, path and branch, in place of the `workweave <name>: <path>` line. Refused with `--hook-mode`. See `rwv explain workweave`.
        #[arg(long)]
        json: bool,
    },
    /// Delete a workweave, and the branches that belong to it by the deletion rule. A branch that has not landed survives, listed with why, and the exit status is 3
    Delete {
        /// Workweave name, or the `-w` address `<project>--<name>` of this project
        name: String,
        /// Delete even if a worktree has uncommitted changes, keeping them as
        /// a restore point first. Without this flag, deletion refuses and names the
        /// dirty paths.
        #[arg(long)]
        discard_uncommitted: bool,
        /// Delete even if a detached HEAD holds commits no branch reaches, and
        /// delete a branch of the workweave that has not landed, keeping each
        /// as a restore point first. Without this flag, deletion refuses the
        /// detached commits and the rule keeps the branch.
        #[arg(long)]
        discard_unlanded: bool,
        /// Delete even if a store nested in a checkout of the workweave holds what no
        /// remote is confirmed to have, a remote that does not answer counting as having
        /// nothing more than it last gave; each such thing is listed before it goes. No
        /// restore point is kept: it would go with the store
        #[arg(long)]
        discard_unpublished: bool,
        /// Delete the entries of the workweave's root that nothing declares
        /// disposable (rwv's own files, what an integration generates, the
        /// `[workweave]` `link` entries, `copy` entries still identical to
        /// their source, and the `disposable` list), which the delete
        /// otherwise refuses over, listing them. No restore point is kept
        #[arg(long)]
        discard_unrecognized: bool,
        /// Also delete each push branch of what belongs to the workweave that
        /// has landed on the target's remote-tracking branch
        #[arg(long)]
        delete_remote: bool,
        /// Also delete this repo's push branch, landed or not, after keeping
        /// its tip as a restore point. The repo is its workspace-relative path, or
        /// `projects/<name>` for the project repo; repeat the flag per repo.
        /// Needs `--discard-unlanded`
        #[arg(long, value_name = "REPO", requires = "discard_unlanded")]
        delete_remote_unlanded: Vec<crate::manifest::RepoOperand>,
        /// Emit one `{ "$schema": ..., "discarded": {...}, "deleted": [...], "survivors": [...] }` JSON envelope. See `rwv explain workweave`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// List existing workweaves, each with the directory it is in
    List {
        /// Emit one `{ "$schema": ..., "project": ..., "workweaves": [...] }` JSON envelope of each workweave's name, path and branch. See `rwv explain workweave`.
        #[arg(long)]
        json: bool,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Record where `workweave create` places new workweaves by default.
    ///
    /// Sets the `basedir` of the project's workweave index — the directory
    /// `workweave create` places new workweaves under by default. Per-workweave
    /// `--dir` and `--basedir` on `create` are unaffected. Until it is set, the
    /// default is `<parent-of-primary>/.workweaves`. The index is kept with the
    /// project clone, outside its working tree.
    SetDefaultCreateBasedir {
        /// Path to record. Relative paths resolve against the invocation
        /// directory.
        path: Operand,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Write the `[workweave]` `link` list: the gitignored paths, relative to the weave root, a new workweave links to the workspace it is made from. The list becomes exactly the paths named; none clears it. Commits only this change
    SetLink {
        /// The paths, relative to the weave root
        paths: Vec<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Write the `[workweave]` `copy` list: the gitignored paths, relative to the weave root, a new workweave copies from the workspace it is made from. The list becomes exactly the paths named; none clears it. Commits only this change
    SetCopy {
        /// The paths, relative to the weave root
        paths: Vec<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
    /// Write the `[workweave]` `disposable` list: the paths, relative to the weave root, that deleting a workweave removes without asking, though rwv did not make them. Every other entry at a workweave's root that rwv did not make refuses the delete, listed, until `--discard-unrecognized`. The list becomes exactly the paths named; none clears it. Commits only this change
    SetDisposable {
        /// The paths, relative to the weave root
        paths: Vec<String>,
        /// Operate on this project instead of the active project (does not change `.rwv-active`)
        #[arg(long)]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum SetupAction {
    /// Register Claude Code hooks: `rwv prime` for SessionStart and PreCompact, `rwv workweave --claude-hook` for WorktreeCreate and WorktreeRemove
    Claude {
        /// Remove all rwv hooks from Claude Code settings
        #[arg(long)]
        uninstall: bool,
    },
}
