//! `rwv-model <model> [flags]` explores one configuration; `rwv-model
//! release` and `rwv-model smoke` run the fixed sets. Run it only inside a
//! memory-capped scope: the state space grows by orders of magnitude per
//! bound, and `--max-states` is the only bound inside the process.
//!
//! Exit status: 0 every run met its expectation (a run with no expectation
//! met it only by exhausting its space with no violation), 1 one did not, 64
//! a usage error.

use rwv_model::explore::{explore, Limits, Outcome};
use rwv_model::{
    adopt, birth, bracket, carry, checkouts, claim, clear, hold, housekeep, integrate, linked,
    member_move, migrate, one_run, partial_abort, restore, seats, threaded, trash, update,
    workweave_delete,
};

const USAGE: &str = "usage:
  rwv-model carry [--concurrent] [--edits N] [--seat N] [--resets N] [--carries N]
                  [--walkaways N] [--kills N] [--shape edits|creates|deletes] [--deletes]
                  [--init0 I] [--init1 I] [--mut-k2-before-c6] [--mut-no-group-rule]
                  [--mut-walkaway-marks-planned] [--mut-finish-overwrites]
                  [--mut-restore-index-unchecked] [--mut-c5-unchecked]
                  [--mut-head-lock-unadvised] [--mut-fix-leaves-ended-outside]
                  [--mut-fix-from-elsewhere-releases] [--mut-held-stop-refused] [COMMON]
  rwv-model bracket OPERATION [--concurrent] [--edits N] [--moves N] [--kills N] [--reruns N] [--warrant]
                  [--mut-finish-overwrites] [--mut-backup-unkeyed] [--mut-warrant-unkept]
                  [--mut-no-group-rule] [--mut-recover-ignores-moved] [COMMON]
                  OPERATION: bring-up | advance | rewritten | switch | detach | set-aside | commit
  rwv-model linked PLAN [--left nothing|other-op|unkeyed] [--placement written|placed|placed-mismatch] [--concurrent] [--edits N] [--kills N]
                  [--mut-unkeyed-recovered] [--mut-abort-abandons] [--mut-delete-despite-failure]
                  [--mut-abort-skips-own] [--mut-create-after-drop] [--mut-abort-leaves-removed]
                  [--mut-no-group-rule] [--mut-undo-by-journal]
                  [--mut-doctor-finishes-keyed] [COMMON]
                  PLAN: align | prune | mixed | retire
  rwv-model checkouts OPERATION [--concurrent] [--edits N] [--commits N] [--kills N] [--consent] [--placement written|placed|placed-mismatch]
                  [--mut-finish-overwrites] [--mut-no-group-rule] [--mut-recover-ignores-moved]
                  [--mut-no-keep-first] [COMMON]
                  OPERATION: create | remove
  rwv-model hold [--readers N] [--writers N] [--kills N] [--forks N] [--hook-job] [--unavailable] [--other-host]
                  [--mut-no-group-rule] [--mut-exclusive-probe] [--mut-write-without-hold]
                  [--mut-git-before-handshake] [--mut-other-host-gone] [--mut-group-members-count]
                  [--mut-own-read-lock-test] [--mut-close-without-unlock]
                  [COMMON]
  rwv-model restore WHAT [--resolve] [--set-aside] [--concurrent] [--edits N] [--moves N] [--kills N]
                  [--init0 I] [--init1 I] [--mut-files-unchecked] [--mut-index-unchecked]
                  [--mut-no-keep-first] [--mut-conflicted-unrefused] [--mut-writes-not-compared]
                  [--mut-no-group-rule] [--mut-recover-ignores-moved] [--mut-rename-despite-left]
                  [--mut-rename-first] [--mut-rename-unjournaled] [COMMON]
                  WHAT: working | next-commit | merge | merge-next-commit | whole | whole-detached
  rwv-model integrate OPERATION [--repos N] [--picks N] [--conflicts MASK] [--kills N]
                  [--hand N] [--moves N] [--concurrent] [--carry] [--held] [--mut-recover-continues]
                  [--mut-continue-past-cut-short] [--mut-no-group-rule] [--mut-restore-drops-tip]
                  [--mut-cancel-unkept] [--mut-fold-missing-as-dropped] [--mut-relock-incomplete]
                  [--mut-abort-moves-foreign] [--mut-starting-state-unfiled]
                  [--mut-align-after-drop] [--mut-relock-no-skip] [--mut-relock-write-first]
                  [--mut-remap-unless-written] [--mut-held-claims-start]
                  [--rerere] [--breaks MASK] [--mut-kill-read-as-stop]
                  [--mut-mark-read-as-cut-short] [COMMON]
                  OPERATION: replay | merge | copy
  rwv-model update [--repos N] [--kills N] [--mut-recompute] [--mut-reset-over-relock] [COMMON]
  rwv-model member-move [--kills N] [--mut-journal-after-commit] [--mut-progress-from-disk] [COMMON]
  rwv-model birth [--unpinned] [--kills N] [--mut-create-twice] [--mut-unborn-unaligned]
                  [--mut-clone-makes-branch] [COMMON]
  rwv-model clear [--kills N] [--edits N] [--mut-clear-unchecked] [--mut-clear-unrecorded] [COMMON]
  rwv-model partial-abort [--targets N] [--kills N] [--interrupted] [--holds N] [--mut-busy-blocks-all]
                          [--mut-drop-after-partial] [COMMON]
  rwv-model claim [--waiters N] [--budget N] [--progress N] [--kills N] [--no-locks] [--dead-claim]
                  [--mut-progress-budget] [--mut-takeover-with-record] [--mut-dead-waited-on]
                  [--mut-blind-takeover] [--pins N] [--record-loss] [--mut-unbounded-retry] [--mut-refuse-first]
                  [--mut-retry-stale] [--mut-refuse-unreadable]
                  [--mut-record-over-lock] [COMMON]
  rwv-model trash [--kills N] [--edits N] [--mut-no-recheck] [--mut-trash-before-commit] [COMMON]
  rwv-model migrate [--vary LETTERS] [--nameless] [--concurrent] [--kills N] [--edits N]
                  [--mut-list-order] [--mut-old-file-first] [--mut-floor-per-arm] [--mut-held-written]
                  [--mut-resolution-withheld] [--mut-old-op-withholds] [--mut-working-from-head]
                  [--mut-second-restore-point] [COMMON]
                  LETTERS: m marker, h hold, f file, l ledger, r record, y history, x refs, i index, d driver, p floor
  rwv-model workweave-delete [--retiring-landing] [--kills N] [--edits N] [--puts N]
                             [--mut-journal-late] [--mut-rule-unchecked] [--mut-forget-first]
                             [--mut-journal-first] [COMMON]
  rwv-model adopt [--members N] [--cross-fs] [--kills N] [--edits N] [--mut-both-unchecked]
                  [--mut-staging-trusted] [--mut-abort-skips-repoint] [--mut-remove-before-rename] [COMMON]
  rwv-model seats [--ops N] [--no-compare] [--no-reread]
  rwv-model one-run [--steps N] [--mut-no-take] [--mut-take-as-took-in]
                  [--mut-stamp-unchecked] [--mut-carry-unlanded]
                  [--mut-landed-keeps-nothing] [--mut-own-carries-past]
                  [--mut-no-give] [--mut-own-replay-not-followed] [--mut-x-replay-not-followed]
                  [--mut-give-survives-abort] [--mut-every-pin-bounds] [--mut-tip-over-give]
                  [--mut-own-forgotten] [COMMON]
  rwv-model housekeep [--moves N] [--kills N] [--mut-no-compare] [--mut-records-not-compared]
                  [--mut-fails-the-verb] [COMMON]
  rwv-model recovers [--calls N] [--mut-any-key] [--mut-op-finishes-keyless]
                  [--mut-keyless-move-refused] [--mut-keyless-commit-refused]
                  [--mut-keyless-any-row] [COMMON]
  rwv-model threaded [--ops N] [--no-compare] [--no-apply] [--no-reread]
  rwv-model release | smoke
  rwv-model lines release | smoke   (one configuration per line, to run each on its own)
COMMON: [--max-states N] [--traces N] [--expect KIND] [--sample N] [--each-init] [--jobs N] [--unreduced] [--contracts]
        [--memory-max SIZE]
        [--check-reduction]";

struct Args(Vec<String>);

impl Args {
    fn has(&self, f: &str) -> bool {
        self.0.iter().any(|a| a == f)
    }
    fn value(&self, f: &str) -> Option<&str> {
        let i = self.0.iter().position(|a| a == f)?;
        self.0.get(i + 1).map(String::as_str)
    }
    fn num(&self, f: &str, default: u64) -> Result<u64, String> {
        match self.value(f) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| format!("{f} wants a number, not {v}")),
        }
    }
}

fn expectation(kind: Option<&str>) -> Result<Option<&'static str>, String> {
    const KINDS: &[&str] = &[
        "LOSS",
        "DUPLICATE-K",
        "RECORD-UNTRUTHFUL",
        "SPURIOUS-REFUSAL",
        "VIEW-DRIFT",
        "PLANNED-UNTRUTHFUL",
        "RECOVERY-FAILS",
        "RACE",
        "STALE-MARKER",
        "STALE-RECORD",
        "DUPLICATE-BACKUP",
        "WRONG-WRITE",
        "MARKERS-UNSEEN",
        "WRONG-READ",
        "VERB-FAILED",
        "LIVENESS",
    ];
    match kind {
        None => Ok(None),
        Some(k) => KINDS
            .iter()
            .find(|x| **x == k)
            .copied()
            .map(Some)
            .ok_or_else(|| format!("--expect takes one of {KINDS:?}, not {k}")),
    }
}

fn judged(o: &Outcome, expect: Option<&'static str>) -> (bool, String) {
    match expect {
        Some(k) if o.violations.contains_key(k) => (true, format!("PASS (found {k})")),
        Some(k) => (false, format!("FAIL (expected {k}, found none)")),
        None if o.bound_hit => (false, "BOUND (not exhausted)".into()),
        None if o.violations.is_empty() => (true, "PASS".into()),
        None => (false, "FAIL".into()),
    }
}

fn carry_cfg(a: &Args) -> Result<carry::Cfg, String> {
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    let init = |f: &str| {
        a.value(f)
            .map(|v| v.parse::<usize>().map_err(|_| format!("{f}: {v}")))
    };
    Ok(carry::Cfg {
        concurrent: a.has("--concurrent"),
        edits: small("--edits", 1)?,
        seat: small("--seat", 0)?,
        resets: small("--resets", 0)?,
        carries: small("--carries", 2)?,
        walkaways: small("--walkaways", 1)?,
        kills: small("--kills", 2)?,
        unanchors: small("--unanchors", 0)?,
        shape: match a.value("--shape") {
            None => carry::Shape::Edits,
            Some(v) => carry::Shape::parse(v).ok_or_else(|| format!("--shape: {v}"))?,
        },
        deletes: a.has("--deletes"),
        init: (init("--init0").transpose()?, init("--init1").transpose()?),
        mutants: carry::Mutants {
            k2_before_c6: a.has("--mut-k2-before-c6"),
            no_group_rule: a.has("--mut-no-group-rule"),
            walkaway_marks_planned: a.has("--mut-walkaway-marks-planned"),
            finish_overwrites: a.has("--mut-finish-overwrites"),
            restore_index_unchecked: a.has("--mut-restore-index-unchecked"),
            c5_unchecked: a.has("--mut-c5-unchecked"),
            head_lock_unadvised: a.has("--mut-head-lock-unadvised"),
            k_always_new: a.has("--mut-k-always-new"),
            recover_skips_reanchor: a.has("--mut-recover-skips-reanchor"),
            restore_names_k_only: a.has("--mut-restore-names-k-only"),
            fix_leaves_ended_outside: a.has("--mut-fix-leaves-ended-outside"),
            fix_from_elsewhere_releases: a.has("--mut-fix-from-elsewhere-releases"),
            held_stop_refused: a.has("--mut-held-stop-refused"),
        },
    })
}

fn bracket_cfg(a: &Args) -> Result<bracket::Cfg, String> {
    let op =
        a.0.get(1)
            .and_then(|o| bracket::Op::parse(o))
            .ok_or_else(|| "bracket wants an operation".to_string())?;
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    Ok(bracket::Cfg {
        op,
        concurrent: a.has("--concurrent"),
        edits: small("--edits", 1)?,
        moves: small("--moves", 1)?,
        kills: small("--kills", 2)?,
        reruns: small("--reruns", 1)?,
        warrant: a.has("--warrant"),
        unanchors: small("--unanchors", 0)?,
        mutants: bracket::Mutants {
            finish_overwrites: a.has("--mut-finish-overwrites"),
            no_group_rule: a.has("--mut-no-group-rule"),
            recover_ignores_moved: a.has("--mut-recover-ignores-moved"),
            backup_unkeyed: a.has("--mut-backup-unkeyed"),
            warrant_unkept: a.has("--mut-warrant-unkept"),
            recover_skips_reanchor: a.has("--mut-recover-skips-reanchor"),
        },
    })
}

fn linked_cfg(a: &Args) -> Result<linked::Cfg, String> {
    let plan =
        a.0.get(1)
            .and_then(|p| linked::Plan::parse(p))
            .ok_or_else(|| "linked wants a plan".to_string())?;
    let left = match a.value("--left") {
        None | Some("nothing") => linked::Left::Nothing,
        Some("other-op") => linked::Left::OtherOp,
        Some("unkeyed") => linked::Left::Unkeyed,
        Some(v) => {
            return Err(format!(
                "--left takes nothing, other-op or unkeyed, not {v}"
            ))
        }
    };
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    Ok(linked::Cfg {
        plan,
        left,
        concurrent: a.has("--concurrent"),
        edits: small("--edits", 1)?,
        kills: small("--kills", 1)?,
        placement: match a.value("--placement") {
            None | Some("written") => linked::Placement::Written,
            Some("placed") => linked::Placement::Placed,
            Some("placed-mismatch") => linked::Placement::PlacedMismatch,
            Some(v) => {
                return Err(format!(
                    "--placement takes written, placed or placed-mismatch, not {v}"
                ))
            }
        },
        mutants: linked::Mutants {
            unkeyed_recovered: a.has("--mut-unkeyed-recovered"),
            abort_abandons: a.has("--mut-abort-abandons"),
            delete_despite_failure: a.has("--mut-delete-despite-failure"),
            abort_skips_own: a.has("--mut-abort-skips-own"),
            create_after_drop: a.has("--mut-create-after-drop"),
            abort_leaves_removed: a.has("--mut-abort-leaves-removed"),
            no_group_rule: a.has("--mut-no-group-rule"),
            undo_by_journal: a.has("--mut-undo-by-journal"),
            doctor_finishes_keyed: a.has("--mut-doctor-finishes-keyed"),
            placed_unverified: a.has("--mut-placed-unverified"),
            verify_unkept: a.has("--mut-verify-unkept"),
            release_skips_writes: a.has("--mut-release-skips-writes"),
            lease_unkeyed: a.has("--mut-lease-unkeyed"),
            repair_unkept: a.has("--mut-repair-unkept"),
            finish_unrepaired: a.has("--mut-finish-unrepaired"),
        },
    })
}

fn checkouts_cfg(a: &Args) -> Result<checkouts::Cfg, String> {
    let op =
        a.0.get(1)
            .and_then(|o| checkouts::Op::parse(o))
            .ok_or_else(|| "checkouts wants an operation".to_string())?;
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    Ok(checkouts::Cfg {
        op,
        concurrent: a.has("--concurrent"),
        edits: small("--edits", 1)?,
        commits: small("--commits", 1)?,
        kills: small("--kills", 2)?,
        consent: a.has("--consent"),
        placement: match a.value("--placement") {
            None | Some("written") => checkouts::Placement::Written,
            Some("placed") => checkouts::Placement::Placed,
            Some("placed-mismatch") => checkouts::Placement::PlacedMismatch,
            Some(v) => {
                return Err(format!(
                    "--placement takes written, placed or placed-mismatch, not {v}"
                ))
            }
        },
        mutants: checkouts::Mutants {
            finish_overwrites: a.has("--mut-finish-overwrites"),
            no_group_rule: a.has("--mut-no-group-rule"),
            recover_ignores_moved: a.has("--mut-recover-ignores-moved"),
            no_keep_first: a.has("--mut-no-keep-first"),
            placed_unverified: a.has("--mut-placed-unverified"),
            verify_unkept: a.has("--mut-verify-unkept"),
        },
    })
}

fn hold_cfg(a: &Args) -> Result<hold::Cfg, String> {
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    Ok(hold::Cfg {
        readers: small("--readers", 2)?,
        writers: small("--writers", 2)?.min(2),
        kills: small("--kills", 1)?,
        forks: small("--forks", 1)?,
        hook_job: a.has("--hook-job"),
        unavailable: a.has("--unavailable"),
        other_host: a.has("--other-host"),
        mutants: hold::Mutants {
            no_group_rule: a.has("--mut-no-group-rule"),
            exclusive_probe: a.has("--mut-exclusive-probe"),
            write_without_hold: a.has("--mut-write-without-hold"),
            git_before_handshake: a.has("--mut-git-before-handshake"),
            other_host_gone: a.has("--mut-other-host-gone"),
            group_members_count: a.has("--mut-group-members-count"),
            own_read_lock_test: a.has("--mut-own-read-lock-test"),
            close_without_unlock: a.has("--mut-close-without-unlock"),
            busy_read_idle: a.has("--mut-busy-read-idle"),
        },
    })
}

fn restore_cfg(a: &Args) -> Result<restore::Cfg, String> {
    let what =
        a.0.get(1)
            .and_then(|w| restore::What::parse(w, a.has("--resolve")))
            .ok_or_else(|| "restore wants what it restores".to_string())?;
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    let init = |f: &str| -> Result<Option<usize>, String> {
        match a.value(f) {
            None => Ok(None),
            Some(v) => match v.parse::<usize>() {
                Ok(i) if i < restore::path_start_count() => Ok(Some(i)),
                _ => Err(format!(
                    "{f} takes a number below {}, not {v}",
                    restore::path_start_count()
                )),
            },
        }
    };
    Ok(restore::Cfg {
        what,
        set_aside: a.has("--set-aside"),
        concurrent: a.has("--concurrent"),
        edits: small("--edits", 1)?,
        moves: small("--moves", 0)?,
        kills: small("--kills", 2)?,
        init: (init("--init0")?, init("--init1")?),
        mutants: restore::Mutants {
            files_unchecked: a.has("--mut-files-unchecked"),
            index_unchecked: a.has("--mut-index-unchecked"),
            no_keep_first: a.has("--mut-no-keep-first"),
            conflicted_unrefused: a.has("--mut-conflicted-unrefused"),
            writes_not_compared: a.has("--mut-writes-not-compared"),
            no_group_rule: a.has("--mut-no-group-rule"),
            recover_ignores_moved: a.has("--mut-recover-ignores-moved"),
            rename_despite_left: a.has("--mut-rename-despite-left"),
            rename_first: a.has("--mut-rename-first"),
            rename_unjournaled: a.has("--mut-rename-unjournaled"),
        },
    })
}

fn integrate_cfg(a: &Args) -> Result<integrate::Cfg, String> {
    let op =
        a.0.get(1)
            .and_then(|o| integrate::Op::parse(o))
            .ok_or_else(|| "integrate wants an operation".to_string())?;
    if a.has("--rerere") && op == integrate::Op::Replay {
        return Err("--rerere is a merge's or a copy's: a replay's conflict stops unmerged".into());
    }
    if a.value("--breaks").is_some() && op != integrate::Op::Replay {
        return Err("--breaks is a replay's: a break line in its plan".into());
    }
    if a.has("--held") && op != integrate::Op::Merge {
        return Err("--held is a merge's: a `with` the tip already holds".into());
    }
    let small = |f: &str, d: u64| a.num(f, d).map(|v| v.min(u8::MAX as u64) as u8);
    Ok(integrate::Cfg {
        op,
        repos: small("--repos", 1)?.clamp(1, 2),
        picks: small("--picks", 2)?,
        conflicts: match a.value("--conflicts") {
            None => None,
            Some(_) => Some(small("--conflicts", 0)?),
        },
        kills: small("--kills", 1)?,
        hand: small("--hand", 1)?,
        moves: small("--moves", 0)?,
        concurrent: a.has("--concurrent"),
        carry: a.has("--carry"),
        held: a.has("--held"),
        rerere: a.has("--rerere"),
        breaks: small("--breaks", 0)?,
        mutants: integrate::Mutants {
            recover_continues: a.has("--mut-recover-continues"),
            continue_past_cut_short: a.has("--mut-continue-past-cut-short"),
            kill_read_as_stop: a.has("--mut-kill-read-as-stop"),
            mark_read_as_cut_short: a.has("--mut-mark-read-as-cut-short"),
            no_group_rule: a.has("--mut-no-group-rule"),
            restore_drops_tip: a.has("--mut-restore-drops-tip"),
            cancel_unkept: a.has("--mut-cancel-unkept"),
            fold_missing_as_dropped: a.has("--mut-fold-missing-as-dropped"),
            fold_added_as_complete: a.has("--mut-fold-added-as-complete"),
            relock_incomplete: a.has("--mut-relock-incomplete"),
            abort_moves_foreign: a.has("--mut-abort-moves-foreign"),
            savepoint_unfiled: a.has("--mut-starting-state-unfiled"),
            align_after_drop: a.has("--mut-align-after-drop"),
            relock_no_skip: a.has("--mut-relock-no-skip"),
            relock_write_first: a.has("--mut-relock-write-first"),
            remap_unless_written: a.has("--mut-remap-unless-written"),
            quit_recommits: a.has("--mut-quit-recommits"),
            drop_per_line: a.has("--mut-drop-per-line"),
            in_place_first: a.has("--mut-in-place-first"),
            recover_writes_brought: a.has("--mut-recover-writes-brought"),
            rewrite_over_commits: a.has("--mut-rewrite-over-commits"),
            foreign_unchecked: a.has("--mut-foreign-unchecked"),
            carry_base_unjournaled: a.has("--mut-carry-base-unjournaled"),
            release_skips_brings: a.has("--mut-release-skips-brings"),
            held_claims_start: a.has("--mut-held-claims-start"),
        },
    })
}

fn explore_one(a: &Args, expect: Option<&'static str>) -> Result<Outcome, String> {
    let limits = Limits {
        max_states: a.num("--max-states", 20_000_000)? as usize,
        reduce: !a.has("--unreduced"),
        contracts: a.has("--contracts"),
        traces_per_key: a.num("--traces", 2)? as usize,
        stop_at: expect,
        sample: match a.value("--sample") {
            None => None,
            Some(_) => Some(a.num("--sample", 1)?.max(1) as usize),
        },
    };
    Ok(match a.0.first().map(String::as_str) {
        Some("carry") => {
            let cfg = carry_cfg(a)?;
            println!("carry {cfg:?}");
            explore(&carry::CarryModel::new(cfg), &limits)
        }
        Some("bracket") => {
            let cfg = bracket_cfg(a)?;
            println!("bracket {cfg:?}");
            explore(&bracket::BracketModel::new(cfg), &limits)
        }
        Some("linked") => {
            let cfg = linked_cfg(a)?;
            println!("linked {cfg:?}");
            explore(&linked::LinkedModel::new(cfg), &limits)
        }
        Some("checkouts") => {
            let cfg = checkouts_cfg(a)?;
            println!("checkouts {cfg:?}");
            explore(&checkouts::CheckoutsModel::new(cfg), &limits)
        }
        Some("hold") => {
            let cfg = hold_cfg(a)?;
            println!("hold {cfg:?}");
            explore(&hold::HoldModel { cfg }, &limits)
        }
        Some("restore") => {
            let cfg = restore_cfg(a)?;
            println!("restore {cfg:?}");
            explore(&restore::RestoreModel::new(cfg), &limits)
        }
        Some("recovers") => {
            let cfg = rwv_model::recovers::Cfg {
                calls: a.num("--calls", 3)? as u8,
                mutants: rwv_model::recovers::Mutants {
                    any_key: a.has("--mut-any-key"),
                    op_finishes_keyless: a.has("--mut-op-finishes-keyless"),
                    keyless_move_refused: a.has("--mut-keyless-move-refused"),
                    keyless_commit_refused: a.has("--mut-keyless-commit-refused"),
                    keyless_any_row: a.has("--mut-keyless-any-row"),
                    moved_dead_end: a.has("--mut-moved-dead-end"),
                    wrong_verb_recovers: a.has("--mut-wrong-verb-recovers"),
                    adopts_standing_key: a.has("--mut-adopts-standing-key"),
                },
            };
            println!("recovers {cfg:?}");
            explore(&rwv_model::recovers::RecoversModel::new(cfg), &limits)
        }
        Some("integrate") => {
            let cfg = integrate_cfg(a)?;
            println!("integrate {cfg:?}");
            explore(&integrate::IntegrateModel::new(cfg), &limits)
        }
        Some("member-move") => {
            let cfg = member_move::Cfg {
                kills: a.num("--kills", 2)? as u8,
                mutants: member_move::Mutants {
                    journal_after_commit: a.has("--mut-journal-after-commit"),
                    progress_from_disk: a.has("--mut-progress-from-disk"),
                },
            };
            println!("member-move {cfg:?}");
            explore(&member_move::MemberMoveModel { cfg }, &limits)
        }
        Some("birth") => {
            let cfg = birth::Cfg {
                pinned: !a.has("--unpinned"),
                kills: a.num("--kills", 2)? as u8,
                mutants: birth::Mutants {
                    create_twice: a.has("--mut-create-twice"),
                    unborn_unaligned: a.has("--mut-unborn-unaligned"),
                    clone_makes_branch: a.has("--mut-clone-makes-branch"),
                },
            };
            println!("birth {cfg:?}");
            explore(&birth::BirthModel { cfg }, &limits)
        }
        Some("clear") => {
            let cfg = clear::Cfg {
                kills: a.num("--kills", 2)? as u8,
                edits: a.num("--edits", 1)? as u8,
                mutants: clear::Mutants {
                    clear_unchecked: a.has("--mut-clear-unchecked"),
                    clear_unrecorded: a.has("--mut-clear-unrecorded"),
                },
            };
            println!("clear {cfg:?}");
            explore(&clear::ClearModel { cfg }, &limits)
        }
        Some("partial-abort") => {
            let cfg = partial_abort::Cfg {
                targets: a.num("--targets", 3)? as u8,
                kills: a.num("--kills", 2)? as u8,
                interrupted: a.has("--interrupted"),
                holds: a.num("--holds", 1)? as u8,
                mutants: partial_abort::Mutants {
                    busy_blocks_all: a.has("--mut-busy-blocks-all"),
                    drop_after_partial: a.has("--mut-drop-after-partial"),
                },
            };
            println!("partial-abort {cfg:?}");
            explore(&partial_abort::PartialAbortModel { cfg }, &limits)
        }
        Some("claim") => {
            let cfg = claim::Cfg {
                waiters: a.num("--waiters", 1)? as u8,
                budget: a.num("--budget", 2)? as u8,
                progress: a.num("--progress", 2)? as u8,
                kills: a.num("--kills", 1)? as u8,
                no_locks: a.has("--no-locks"),
                dead_claim: a.has("--dead-claim"),
                pins: a.num("--pins", 0)? as u8,
                record_loss: a.has("--record-loss"),
                mutants: claim::Mutants {
                    progress_budget: a.has("--mut-progress-budget"),
                    takeover_with_record: a.has("--mut-takeover-with-record"),
                    dead_waited_on: a.has("--mut-dead-waited-on"),
                    blind_takeover: a.has("--mut-blind-takeover"),
                    unbounded_retry: a.has("--mut-unbounded-retry"),
                    refuse_first: a.has("--mut-refuse-first"),
                    retry_stale: a.has("--mut-retry-stale"),
                    refuse_unreadable: a.has("--mut-refuse-unreadable"),
                    record_over_lock: a.has("--mut-record-over-lock"),
                },
            };
            println!("claim {cfg:?}");
            explore(&claim::ClaimModel { cfg }, &limits)
        }
        Some("trash") => {
            let cfg = trash::Cfg {
                kills: a.num("--kills", 2)? as u8,
                edits: a.num("--edits", 1)? as u8,
                mutants: trash::Mutants {
                    no_recheck: a.has("--mut-no-recheck"),
                    trash_before_commit: a.has("--mut-trash-before-commit"),
                },
            };
            println!("trash {cfg:?}");
            explore(&trash::TrashModel { cfg }, &limits)
        }
        Some("migrate") => {
            let cfg = migrate::Cfg {
                kills: a.num("--kills", 2)? as u8,
                edits: a.num("--edits", 1)? as u8,
                concurrent: a.has("--concurrent"),
                vary: migrate::Vary::parse(a.value("--vary").unwrap_or(""))
                    .ok_or("--vary takes letters from mhflryxidp")?,
                nameless: a.has("--nameless"),
                mutants: migrate::Mutants {
                    list_order: a.has("--mut-list-order"),
                    old_file_first: a.has("--mut-old-file-first"),
                    floor_per_arm: a.has("--mut-floor-per-arm"),
                    held_written: a.has("--mut-held-written"),
                    resolution_withheld: a.has("--mut-resolution-withheld"),
                    old_op_withholds: a.has("--mut-old-op-withholds"),
                    working_from_head: a.has("--mut-working-from-head"),
                    second_restore_point: a.has("--mut-second-restore-point"),
                },
            };
            println!("migrate {cfg:?}");
            explore(&migrate::MigrateModel { cfg }, &limits)
        }
        Some("workweave-delete") => {
            let cfg = workweave_delete::Cfg {
                shape: if a.has("--retiring-landing") {
                    workweave_delete::Shape::RetiringLanding
                } else {
                    workweave_delete::Shape::Delete
                },
                kills: a.num("--kills", 2)? as u8,
                edits: a.num("--edits", 1)? as u8,
                puts: a.num("--puts", 1)? as u8,
                mutants: workweave_delete::Mutants {
                    journal_late: a.has("--mut-journal-late"),
                    rule_unchecked: a.has("--mut-rule-unchecked"),
                    forget_first: a.has("--mut-forget-first"),
                    journal_first: a.has("--mut-journal-first"),
                },
            };
            println!("workweave-delete {cfg:?}");
            explore(&workweave_delete::WorkweaveDeleteModel { cfg }, &limits)
        }
        Some("adopt") => {
            let cfg = adopt::Cfg {
                members: a.num("--members", 2)? as u8,
                cross_fs: a.has("--cross-fs"),
                kills: a.num("--kills", 2)? as u8,
                edits: a.num("--edits", 1)? as u8,
                mutants: adopt::Mutants {
                    both_unchecked: a.has("--mut-both-unchecked"),
                    staging_trusted: a.has("--mut-staging-trusted"),
                    abort_skips_repoint: a.has("--mut-abort-skips-repoint"),
                    remove_before_rename: a.has("--mut-remove-before-rename"),
                },
            };
            println!("adopt {cfg:?}");
            explore(&adopt::AdoptModel { cfg }, &limits)
        }
        Some("update") => {
            let cfg = update::Cfg {
                repos: a.num("--repos", 2)? as u8,
                kills: a.num("--kills", 2)? as u8,
                mutants: update::Mutants {
                    recompute: a.has("--mut-recompute"),
                    reset_over_relock: a.has("--mut-reset-over-relock"),
                },
            };
            println!("update {cfg:?}");
            explore(&update::UpdateModel { cfg }, &limits)
        }
        Some("housekeep") => {
            let cfg = housekeep::Cfg {
                moves: a.num("--moves", 2)? as u8,
                kills: a.num("--kills", 2)? as u8,
                mutants: housekeep::Mutants {
                    no_compare: a.has("--mut-no-compare"),
                    records_not_compared: a.has("--mut-records-not-compared"),
                    fails_the_verb: a.has("--mut-fails-the-verb"),
                },
            };
            println!("housekeep {cfg:?}");
            explore(&housekeep::HousekeepModel { cfg }, &limits)
        }
        Some("one-run") => {
            let cfg = one_run::Cfg {
                steps: a.num("--steps", 6)? as u8,
                mutants: one_run::Mutants {
                    no_take: a.has("--mut-no-take"),
                    take_as_took_in: a.has("--mut-take-as-took-in"),
                    stamp_unchecked: a.has("--mut-stamp-unchecked"),
                    carry_unlanded: a.has("--mut-carry-unlanded"),
                    landed_keeps_nothing: a.has("--mut-landed-keeps-nothing"),
                    own_carries_past: a.has("--mut-own-carries-past"),
                    no_give: a.has("--mut-no-give"),
                    own_replay_not_followed: a.has("--mut-own-replay-not-followed"),
                    x_replay_not_followed: a.has("--mut-x-replay-not-followed"),
                    give_survives_abort: a.has("--mut-give-survives-abort"),
                    every_pin_bounds: a.has("--mut-every-pin-bounds"),
                    own_forgotten: a.has("--mut-own-forgotten"),
                    tip_over_give: a.has("--mut-tip-over-give"),
                },
            };
            println!("one-run {cfg:?}");
            explore(&one_run::OneRunModel { cfg }, &limits)
        }
        Some("seats") => {
            let cfg = seats::Cfg {
                compare: !a.has("--no-compare"),
                reread_after_wait: !a.has("--no-reread"),
                ops: a.num("--ops", 2)? as u8,
            };
            println!("seats {cfg:?}");
            explore(&seats::SeatsModel { cfg }, &limits)
        }
        Some("threaded") => {
            let cfg = threaded::Cfg {
                compare: !a.has("--no-compare"),
                apply: !a.has("--no-apply"),
                reread_after_wait: !a.has("--no-reread"),
                ops: a.num("--ops", 2)? as u8,
                failed_unapplied: a.has("--mut-failed-unapplied"),
                record_unforgotten: a.has("--mut-record-unforgotten"),
            };
            println!("threaded {cfg:?}");
            explore(&threaded::ThreadedModel { cfg }, &limits)
        }
        _ => return Err("unknown model".into()),
    })
}

/// With `--each-init`, every pair of starting edits (or every pair with the
/// one fixed by `--init0` or `--init1`) is explored on its own and the
/// outcomes summed: the space of one pair barely overlaps
/// another's, so this costs the same time and a fraction of the memory.
fn outcome(a: &Args, expect: Option<&'static str>) -> Result<Outcome, String> {
    let outcome = if a.has("--each-init") {
        let n = match a.0.first().map(String::as_str) {
            Some("restore") => restore::path_start_count(),
            _ => rwv_model::content::initial_edits().len(),
        };
        let fixed = |f: &str| -> Result<Vec<usize>, String> {
            match a.value(f) {
                None => Ok((0..n).collect()),
                Some(v) => v.parse().map(|i| vec![i]).map_err(|_| format!("{f}: {v}")),
            }
        };
        let base: Vec<String> =
            a.0.iter()
                .enumerate()
                .filter(|(i, x)| {
                    *x != "--each-init"
                        && !matches!(x.as_str(), "--init0" | "--init1")
                        && !(*i > 0 && matches!(a.0[i - 1].as_str(), "--init0" | "--init1"))
                })
                .map(|(_, x)| x.clone())
                .collect();
        let mut pairs = Vec::new();
        for i0 in fixed("--init0")? {
            for i1 in fixed("--init1")? {
                pairs.push((i0, i1));
            }
        }
        let jobs = a.num("--jobs", 1)?.max(1) as usize;
        let explore_pair = |(i0, i1): (usize, usize)| {
            let mut argv = base.clone();
            argv.extend([
                "--init0".into(),
                i0.to_string(),
                "--init1".into(),
                i1.to_string(),
            ]);
            explore_one(&Args(argv), expect)
        };
        let mut total: Option<Outcome> = None;
        if jobs == 1 {
            for (i0, i1) in pairs {
                let o = explore_pair((i0, i1))?;
                println!("  pair {i0}/{i1}: {}", o.line());
                total = Some(match total {
                    None => o,
                    Some(t) => t.plus(o),
                });
                if expect
                    .is_some_and(|k| total.as_ref().is_some_and(|t| t.violations.contains_key(k)))
                {
                    break;
                }
            }
        } else {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let done: Vec<std::sync::Mutex<Option<Result<Outcome, String>>>> =
                pairs.iter().map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                for _ in 0..jobs.min(pairs.len()) {
                    scope.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(pair) = pairs.get(i) else {
                            return;
                        };
                        let o = explore_pair(*pair);
                        *done[i].lock().expect("a pair's slot") = Some(o);
                    });
                }
            });
            for ((i0, i1), slot) in pairs.iter().zip(done) {
                let o = slot
                    .into_inner()
                    .expect("a pair's slot")
                    .expect("every pair explored")?;
                println!("  pair {i0}/{i1}: {}", o.line());
                total = Some(match total {
                    None => o,
                    Some(t) => t.plus(o),
                });
            }
        }
        total.ok_or("no starting edits")?
    } else {
        explore_one(a, expect)?
    };
    Ok(outcome)
}

fn run_one(a: &Args) -> Result<bool, String> {
    if a.has("--check-reduction") {
        return check_reduction(a);
    }
    let expect = expectation(a.value("--expect"))?;
    let outcome = outcome(a, expect)?;
    let (ok, verdict) = judged(&outcome, expect);
    println!("\nRESULT {} {verdict}", outcome.line());
    Ok(ok)
}

/// Holds every state of the unreduced space to the contracts of the
/// model's reductions, then explores the configuration to exhaustion with
/// them and without and holds that both find the same kinds and keys.
fn check_reduction(a: &Args) -> Result<bool, String> {
    let mut argv: Vec<String> = a.0.clone();
    argv.retain(|x| x != "--check-reduction");
    argv.push("--contracts".into());
    let held = outcome(&Args(argv), None)?;
    let bound = if held.bound_hit {
        " (the bound: not every state)"
    } else {
        ""
    };
    match held.breach {
        Some(breach) => {
            println!("\nRESULT FAIL (a reduction breaks its contract) {breach}");
            return Ok(false);
        }
        None => println!(
            "\nCONTRACTS held on {} states of the unreduced space{bound}",
            held.states
        ),
    }
    let mut argv: Vec<String> = a.0.clone();
    argv.retain(|x| x != "--check-reduction");
    argv.extend(["--traces".into(), "0".into()]);
    let reduced = outcome(&Args(argv.clone()), None)?;
    argv.push("--unreduced".into());
    let full = outcome(&Args(argv), None)?;
    println!("\nREDUCED {}\nUNREDUCED {}", reduced.line(), full.line());
    let exhausted = !reduced.bound_hit && !full.bound_hit;
    let same = reduced.keys == full.keys;
    for k in full.keys.difference(&reduced.keys) {
        println!("  only unreduced: {k:?}");
    }
    for k in reduced.keys.difference(&full.keys) {
        println!("  only reduced: {k:?}");
    }
    println!(
        "\nRESULT {}",
        match (exhausted, same) {
            (false, _) => "BOUND (not exhausted)".to_string(),
            (true, true) => format!("PASS (the same {} kinds and keys)", full.keys.len()),
            (true, false) => "FAIL (the reduction changed what is found)".to_string(),
        }
    );
    Ok(exhausted && same)
}

/// The fixed sets: each line is a configuration and its expectation. The
/// mutants are the model's own non-vacuity: each must be caught.
fn set(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "release" => Some(RELEASE),
        "smoke" => Some(SMOKE),
        _ => None,
    }
}

const RELEASE: &[&str] = &[
    "bracket set-aside --edits 1 --moves 1 --kills 2 --concurrent --unanchors 1 --max-states 30000000",
    "carry --each-init --edits 1 --kills 1 --unanchors 1 --max-states 8000000 --jobs 8",
    "carry --each-init --edits 1 --concurrent --kills 1 --max-states 8000000 --jobs 4",
    "carry --each-init --init0 0 --edits 1 --seat 1 --concurrent --kills 1 --max-states 16000000 --jobs 2",
    "integrate replay --repos 2 --kills 3 --hand 2 --moves 1 --max-states 300000000 --memory-max 16G",
    "carry --each-init --edits 1 --kills 2 --max-states 8000000 --jobs 8",
    "carry --each-init --edits 1 --seat 1 --resets 1 --kills 1 --max-states 8000000 --jobs 8",
    "carry --each-init --edits 0 --seat 1 --kills 2 --max-states 8000000 --jobs 8",
    "checkouts remove --consent --edits 10 --commits 6 --concurrent --kills 10 --max-states 80000000",
    "integrate replay --repos 2 --kills 3 --hand 1 --moves 1 --max-states 100000000",
    "integrate replay --repos 2 --kills 2 --hand 2 --moves 1 --max-states 60000000",
    "carry --edits 2 --concurrent --kills 1 --init0 0 --init1 0 --max-states 8000000",
    "integrate copy --repos 2 --kills 3 --hand 2 --moves 1 --max-states 30000000",
    "carry --each-init --edits 0 --resets 1 --kills 2 --max-states 8000000 --jobs 8",
    "bracket set-aside --edits 1 --moves 1 --concurrent --kills 3 --max-states 30000000",
    "checkouts remove --edits 10 --commits 6 --concurrent --kills 10 --max-states 80000000",
    "integrate replay --repos 2 --kills 2 --hand 1 --moves 1 --max-states 30000000",
    "restore whole --each-init --init1 4 --edits 2 --moves 1 --kills 2 --concurrent",
    "carry --each-init --shape deletes --deletes --edits 1 --kills 1 --max-states 8000000 --jobs 8",
    "carry --each-init --shape creates --deletes --edits 1 --kills 1 --max-states 8000000 --jobs 8",
    "threaded --ops 4 --check-reduction",
    "checkouts remove --consent --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "checkouts create --mut-finish-overwrites --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "checkouts remove --consent --mut-finish-overwrites --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "checkouts create --mut-recover-ignores-moved --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "checkouts remove --consent --mut-recover-ignores-moved --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "checkouts remove --consent --mut-no-group-rule --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "checkouts remove --consent --mut-no-keep-first --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "seats --ops 8 --max-states 30000000",
    "one-run --steps 9",
    "one-run --steps 7 --check-reduction",
    "one-run --steps 6 --mut-no-take --expect WRONG-WRITE",
    "one-run --steps 6 --mut-take-as-took-in --expect RECORD-UNTRUTHFUL",
    "one-run --steps 6 --mut-stamp-unchecked --expect LOSS",
    "one-run --steps 6 --mut-carry-unlanded --expect LOSS",
    "one-run --steps 6 --mut-landed-keeps-nothing --expect LOSS",
    "one-run --steps 6 --mut-own-carries-past --expect LOSS",
    "one-run --steps 6 --mut-no-give --expect WRONG-WRITE",
    "one-run --steps 7 --mut-own-replay-not-followed --expect WRONG-WRITE",
    "one-run --steps 6 --mut-x-replay-not-followed --expect WRONG-WRITE",
    "one-run --steps 6 --mut-give-survives-abort --expect LOSS",
    "one-run --steps 6 --mut-every-pin-bounds --expect LOSS",
    "one-run --steps 7 --mut-own-forgotten --expect LOSS",
    "one-run --steps 7 --mut-tip-over-give --expect LOSS",
    "restore whole --edits 1 --moves 1 --kills 1",
    "restore whole-detached --edits 1 --moves 1 --kills 1",
    "restore merge --each-init --init1 31 --edits 2 --moves 1 --kills 2 --concurrent",
    "carry --shape deletes --deletes --edits 1 --kills 2 --init0 1 --init1 2 --max-states 8000000",
    "carry --shape creates --deletes --edits 1 --kills 2 --init0 1 --init1 1 --max-states 8000000",
    "restore working --resolve --edits 1 --moves 1 --kills 1",
    "restore working --each-init --init1 31 --edits 2 --moves 1 --kills 2 --concurrent",
    "restore whole --each-init --init1 51 --edits 2 --moves 1 --kills 2 --concurrent",
    "restore merge --edits 1 --moves 1 --kills 1",
    "restore working --edits 1 --moves 1 --kills 1",
    "restore next-commit --resolve --edits 1 --moves 1 --kills 1",
    "integrate replay --kills 4 --hand 3 --moves 2 --max-states 30000000",
    "checkouts create --edits 12 --commits 8 --concurrent --kills 12 --max-states 80000000",
    "checkouts create --placement placed --edits 12 --commits 8 --concurrent --kills 12 --max-states 80000000",
    "checkouts create --placement placed-mismatch --edits 12 --commits 8 --concurrent --kills 12 --max-states 80000000",
    "checkouts create --placement placed-mismatch --edits 3 --commits 2 --concurrent --kills 4 --check-reduction",
    "bracket switch --edits 15 --moves 15 --concurrent --kills 15",
    "bracket rewritten --edits 15 --moves 15 --concurrent --kills 15",
    "restore next-commit --each-init --init1 31 --edits 2 --moves 1 --kills 2 --concurrent",
    "bracket detach --edits 15 --moves 15 --concurrent --kills 15",
    "bracket advance --edits 15 --moves 15 --concurrent --kills 15",
    "integrate merge --repos 2 --kills 3 --hand 2 --moves 1 --max-states 30000000",
    "restore next-commit --edits 2 --concurrent --mut-index-unchecked --expect LOSS",
    "restore next-commit --edits 1 --moves 1 --kills 1",
    "bracket bring-up --edits 15 --moves 15 --concurrent --kills 15",
    "restore merge-next-commit --edits 1 --moves 1 --kills 1",
    "restore whole --edits 0 --moves 1 --mut-recover-ignores-moved --expect WRONG-WRITE",
    "carry --edits 1 --mut-finish-overwrites --expect LOSS",
    "carry --edits 2 --concurrent --init0 0 --init1 0 --mut-restore-index-unchecked --expect LOSS",
    "restore whole --each-init --init1 54 --edits 2 --moves 1 --kills 2 --concurrent",
    "bracket commit --edits 15 --moves 15 --concurrent --kills 15",
    "linked retire --left other-op --edits 15 --kills 15 --concurrent",
    "carry --edits 1 --concurrent --mut-no-group-rule --expect RACE",
    "linked prune --left unkeyed --edits 15 --kills 15 --concurrent",
    "linked prune --left other-op --edits 15 --kills 15 --concurrent",
    "linked retire --left nothing --edits 15 --kills 15 --concurrent",
    "integrate replay --kills 2 --hand 2 --moves 1 --concurrent --max-states 30000000",
    "threaded --ops 8",
    "threaded --ops 2 --no-compare --expect WRONG-WRITE",
    "threaded --ops 0 --no-apply --expect VIEW-DRIFT",
    "threaded --ops 0 --mut-failed-unapplied --expect VIEW-DRIFT",
    "threaded --ops 0 --mut-record-unforgotten --expect VIEW-DRIFT",
    "threaded --ops 1 --no-reread --expect SPURIOUS-REFUSAL",
    "carry --edits 1 --concurrent --mut-c5-unchecked --expect LOSS",
    "carry --edits 2 --concurrent --init0 0 --init1 0 --mut-k2-before-c6 --expect LOSS",
    "restore working --edits 0 --concurrent --mut-no-group-rule --expect RACE",
    "carry --edits 0 --mut-walkaway-marks-planned --expect PLANNED-UNTRUTHFUL",
    "linked mixed --left other-op --edits 15 --kills 15 --concurrent",
    "linked mixed --left unkeyed --edits 15 --kills 15 --concurrent",
    "integrate copy --kills 2 --hand 2 --moves 1 --concurrent --max-states 30000000",
    "linked mixed --left nothing --edits 15 --kills 15 --concurrent",
    "restore working --edits 1 --concurrent --mut-files-unchecked --expect LOSS",
    "restore next-commit --edits 0 --mut-conflicted-unrefused --expect MARKERS-UNSEEN",
    "integrate replay --kills 2 --hand 1 --mut-rewrite-over-commits --expect LOSS",
    "seats --ops 4",
    "linked align --left other-op --edits 15 --kills 15 --concurrent",
    "linked align --left unkeyed --edits 15 --kills 15 --concurrent",
    "adopt --members 2 --cross-fs --kills 6 --edits 4",
    "adopt --members 2 --kills 8 --edits 4",
    "partial-abort --targets 3 --kills 6 --holds 3",
    "partial-abort --targets 3 --kills 6 --holds 3 --interrupted",
    "partial-abort --targets 3 --kills 2 --holds 2 --check-reduction",
    "claim --waiters 2 --budget 4 --progress 4 --kills 2",
    "claim --waiters 2 --budget 4 --progress 4 --kills 2 --no-locks",
    "claim --waiters 2 --budget 2 --dead-claim",
    "claim --waiters 2 --budget 4 --progress 4 --kills 2 --pins 2 --record-loss",
    "claim --waiters 2 --budget 2 --dead-claim --pins 2",
    "trash --kills 8 --edits 4",
    "workweave-delete --kills 10 --edits 3 --puts 3",
    "workweave-delete --retiring-landing --kills 10 --edits 3 --puts 3",
    "member-move --kills 8",
    "clear --kills 8 --edits 4",
    "adopt --cross-fs --kills 2 --edits 2 --check-reduction",
    "linked align --placement placed --edits 15 --kills 15 --concurrent",
    "linked align --placement placed-mismatch --edits 15 --kills 15 --concurrent",
    "linked align --placement placed-mismatch --left unkeyed --edits 15 --kills 15 --concurrent",
    "linked mixed --placement placed-mismatch --left unkeyed --edits 15 --kills 15 --concurrent",
    "linked mixed --placement placed-mismatch --left other-op --edits 15 --kills 15 --concurrent",
    "restore working --edits 0 --mut-writes-not-compared --expect LOSS",
    "integrate replay --kills 1 --hand 1 --mut-fold-missing-as-dropped --expect RECORD-UNTRUTHFUL",
    "integrate replay --kills 0 --hand 1 --mut-fold-added-as-complete --expect RECORD-UNTRUTHFUL",
    "integrate replay --kills 2 --hand 0 --mut-recover-writes-brought --expect RECORD-UNTRUTHFUL",
    "integrate replay --kills 1 --hand 0 --mut-restore-drops-tip --expect LOSS",
    "integrate copy --kills 1 --hand 0 --mut-cancel-unkept --expect LOSS",
    "restore working --edits 0 --mut-no-keep-first --expect LOSS",
    "restore working --set-aside --edits 1 --moves 1 --kills 1",
    "restore working --set-aside --edits 1 --kills 1 --concurrent",
    "restore merge --set-aside --edits 1 --moves 1 --kills 1",
    "restore merge --set-aside --edits 1 --kills 1 --concurrent",
    "restore next-commit --set-aside --edits 1 --moves 1 --kills 1",
    "restore next-commit --set-aside --edits 1 --kills 1 --concurrent",
    "restore merge-next-commit --set-aside --edits 1 --moves 1 --kills 1",
    "restore merge-next-commit --set-aside --edits 1 --kills 1 --concurrent",
    "restore working --set-aside --edits 0 --kills 0 --mut-rename-first --expect WRONG-WRITE",
    "restore working --set-aside --edits 0 --kills 0 --mut-rename-despite-left --expect WRONG-WRITE",
    "restore working --set-aside --edits 0 --kills 1 --mut-rename-unjournaled --expect RECORD-UNTRUTHFUL",
    "recovers --calls 4",
    "recovers --calls 2 --mut-moved-dead-end --expect RECOVERY-FAILS",
    "recovers --calls 1 --mut-wrong-verb-recovers --expect WRONG-WRITE",
    "recovers --calls 1 --mut-adopts-standing-key --expect WRONG-WRITE",
    "recovers --calls 3 --check-reduction",
    "recovers --calls 1 --mut-any-key --expect WRONG-WRITE",
    "recovers --calls 1 --mut-op-finishes-keyless --expect WRONG-WRITE",
    "recovers --calls 1 --mut-keyless-any-row --expect WRONG-WRITE",
    "recovers --calls 1 --mut-keyless-move-refused --expect RECOVERY-FAILS",
    "recovers --calls 1 --mut-keyless-commit-refused --expect RECOVERY-FAILS",
    "linked prune --left unkeyed --kills 0 --edits 0 --mut-unkeyed-recovered --expect WRONG-WRITE",
    "linked prune --kills 1 --edits 1 --mut-abort-abandons --expect WRONG-WRITE",
    "linked retire --left other-op --kills 0 --edits 1 --concurrent --mut-delete-despite-failure --expect LOSS",
    "linked prune --kills 1 --edits 0 --mut-abort-skips-own --expect STALE-MARKER",
    "linked align --kills 1 --edits 0 --mut-create-after-drop --expect STALE-MARKER",
    "linked prune --left other-op --kills 0 --edits 0 --mut-abort-leaves-removed --expect WRONG-WRITE",
    "linked prune --kills 1 --edits 0 --mut-no-group-rule --expect RACE",
    "linked align --left other-op --kills 0 --edits 0 --mut-undo-by-journal --expect WRONG-WRITE",
    "linked prune --kills 1 --edits 0 --mut-doctor-finishes-keyed --expect WRONG-WRITE",
    "adopt --cross-fs --kills 1 --edits 1 --mut-both-unchecked --expect LOSS",
    "partial-abort --targets 3 --kills 0 --holds 0 --mut-busy-blocks-all --expect WRONG-WRITE",
    "partial-abort --targets 3 --kills 0 --holds 0 --mut-drop-after-partial --expect WRONG-WRITE",
    "carry --init0 0 --init1 0 --edits 0 --kills 1 --unanchors 1 --mut-recover-skips-reanchor --expect WRONG-WRITE",
    "carry --init0 0 --init1 0 --edits 1 --kills 2 --walkaways 1 --unanchors 1 --mut-restore-names-k-only --expect WRONG-WRITE",
    "carry --init0 0 --init1 0 --edits 0 --resets 1 --mut-fix-leaves-ended-outside --expect RECOVERY-FAILS",
    "carry --init0 0 --init1 0 --edits 1 --seat 1 --concurrent --kills 0 --mut-held-stop-refused --expect RECOVERY-FAILS",
    "carry --each-init --edits 1 --resets 1 --kills 1 --mut-fix-from-elsewhere-releases --max-states 8000000 --jobs 8",
    "carry --edits 1 --concurrent --resets 1 --kills 1 --init0 0 --init1 0 --mut-fix-from-elsewhere-releases --max-states 8000000",
    "bracket set-aside --edits 0 --moves 0 --kills 1 --unanchors 1 --mut-recover-skips-reanchor --expect WRONG-WRITE",
    "claim --waiters 1 --budget 1 --progress 0 --kills 0 --mut-progress-budget --expect SPURIOUS-REFUSAL",
    "claim --waiters 1 --budget 1 --kills 1 --mut-takeover-with-record --expect WRONG-WRITE",
    "claim --waiters 1 --budget 1 --dead-claim --mut-dead-waited-on --expect SPURIOUS-REFUSAL",
    "claim --waiters 2 --budget 1 --dead-claim --mut-blind-takeover --expect WRONG-WRITE",
    "claim --waiters 1 --budget 2 --dead-claim --pins 1 --mut-unbounded-retry --expect LIVENESS",
    "claim --waiters 1 --budget 2 --dead-claim --pins 1 --mut-refuse-first --expect SPURIOUS-REFUSAL",
    "claim --waiters 1 --budget 2 --dead-claim --pins 1 --mut-retry-stale --expect SPURIOUS-REFUSAL",
    "claim --waiters 1 --budget 2 --dead-claim --pins 1 --mut-refuse-unreadable --expect SPURIOUS-REFUSAL",
    "claim --waiters 1 --budget 1 --progress 0 --kills 0 --record-loss --mut-record-over-lock --expect WRONG-WRITE",
    "trash --kills 0 --edits 1 --mut-no-recheck --expect LOSS",
    "trash --kills 1 --edits 0 --mut-trash-before-commit --expect WRONG-WRITE",
    "workweave-delete --kills 1 --edits 0 --mut-journal-late --expect WRONG-WRITE",
    "workweave-delete --kills 0 --edits 1 --mut-rule-unchecked --expect LOSS",
    "workweave-delete --kills 1 --edits 0 --mut-forget-first --expect RECOVERY-FAILS",
    "workweave-delete --kills 0 --edits 0 --puts 1 --mut-journal-first --expect WRONG-WRITE",
    "member-move --kills 1 --mut-journal-after-commit --expect RECOVERY-FAILS",
    "member-move --kills 1 --mut-progress-from-disk --expect WRONG-WRITE",
    "clear --kills 0 --edits 1 --mut-clear-unchecked --expect LOSS",
    "clear --kills 1 --edits 0 --mut-clear-unrecorded --expect WRONG-WRITE",
    "adopt --cross-fs --kills 1 --edits 0 --mut-staging-trusted --expect WRONG-WRITE",
    "adopt --kills 1 --edits 0 --mut-abort-skips-repoint --expect RECOVERY-FAILS",
    "adopt --cross-fs --kills 1 --edits 1 --mut-remove-before-rename --expect LOSS",
    "linked align --placement placed-mismatch --kills 0 --edits 0 --mut-placed-unverified --expect WRONG-WRITE",
    "linked align --placement placed-mismatch --kills 1 --edits 0 --mut-finish-unrepaired --expect WRONG-WRITE",
    "linked align --placement placed --kills 1 --edits 1 --mut-repair-unkept --expect LOSS",
    "linked align --placement placed --concurrent --edits 1 --kills 0 --mut-verify-unkept --expect LOSS",
    "linked mixed --left unkeyed --edits 2 --kills 2 --concurrent --check-reduction",
    "linked retire --left other-op --edits 2 --kills 2 --concurrent --check-reduction",
    "hold --readers 3 --writers 2 --kills 1 --hook-job",
    "hold --readers 3 --writers 2 --kills 1 --unavailable",
    "hold --readers 3 --writers 2 --kills 1 --unavailable --other-host",
    "hold --mut-no-group-rule --expect WRONG-READ",
    "hold --mut-exclusive-probe --expect WRONG-READ",
    "hold --mut-write-without-hold --expect RACE",
    "hold --mut-git-before-handshake --expect RACE",
    "hold --unavailable --other-host --mut-other-host-gone --expect RACE",
    "hold --hook-job --mut-group-members-count --expect WRONG-READ",
    "hold --mut-own-read-lock-test --expect WRONG-READ",
    "hold --mut-busy-read-idle --expect WRONG-READ",
    "hold --unavailable --mut-own-read-lock-test --expect WRONG-READ",
    "hold --mut-close-without-unlock --expect WRONG-READ",
    "seats --ops 4 --check-reduction",
    "seats --ops 4 --no-compare --check-reduction",
    "carry --edits 0 --kills 2 --mut-head-lock-unadvised --expect RECOVERY-FAILS",
    "carry --edits 0 --kills 2 --init0 1 --init1 1 --mut-k-always-new --expect DUPLICATE-K",
    "carry --edits 1 --concurrent --kills 1 --init0 3 --init1 1 --mut-no-group-rule --check-reduction",
    "carry --edits 1 --seat 1 --resets 1 --kills 1 --init0 3 --init1 1 --check-reduction",
    "bracket bring-up --edits 1 --concurrent --mut-finish-overwrites --expect LOSS",
    "bracket advance --edits 1 --concurrent --mut-no-group-rule --expect RACE",
    "bracket advance --edits 1 --moves 1 --mut-recover-ignores-moved --expect WRONG-WRITE",
    "restore working --edits 0 --concurrent --mut-no-group-rule --check-reduction",
    "bracket set-aside --edits 0 --moves 0 --kills 1 --mut-backup-unkeyed --expect DUPLICATE-BACKUP",
    "bracket advance --warrant --edits 0 --moves 0 --kills 0 --mut-warrant-unkept --expect LOSS",
    "bracket advance --warrant --edits 15 --moves 15 --kills 15 --concurrent",
    "bracket advance --warrant --edits 1 --moves 1 --kills 1 --mut-warrant-unkept --check-reduction",
    "bracket set-aside --edits 1 --moves 1 --kills 1 --concurrent --check-reduction",
    "bracket advance --edits 2 --moves 1 --kills 2 --concurrent --check-reduction",
    "integrate replay --kills 1 --hand 1 --mut-remap-unless-written --check-reduction",
    "integrate merge --repos 2 --picks 1 --kills 1 --hand 1 --moves 1 --check-reduction",
    "integrate replay --kills 1 --hand 0 --mut-recover-continues --expect WRONG-WRITE",
    "integrate replay --kills 1 --hand 0 --mut-continue-past-cut-short --expect WRONG-WRITE",
    "integrate replay --kills 1 --hand 0 --mut-kill-read-as-stop --expect WRONG-WRITE",
    "integrate merge --kills 1 --hand 0 --mut-kill-read-as-stop --expect WRONG-WRITE",
    "integrate merge --rerere --repos 2 --kills 2 --hand 1 --moves 1",
    "integrate copy --rerere --kills 2 --hand 1 --concurrent",
    "integrate replay --breaks 1 --kills 2 --hand 2 --moves 1",
    "integrate replay --breaks 3 --kills 2 --hand 1 --concurrent",
    "integrate merge --rerere --repos 2 --kills 2 --hand 1 --moves 1 --mut-mark-read-as-cut-short",
    "integrate copy --rerere --repos 2 --kills 2 --hand 1 --moves 1 --mut-mark-read-as-cut-short --max-states 30000000",
    "integrate replay --breaks 1 --kills 2 --hand 2 --moves 1 --mut-mark-read-as-cut-short",
    "integrate replay --breaks 3 --kills 2 --hand 1 --concurrent --mut-mark-read-as-cut-short",
    "integrate copy --rerere --kills 1 --hand 0 --mut-kill-read-as-stop --expect WRONG-WRITE",
    "integrate replay --breaks 1 --kills 1 --hand 0 --mut-kill-read-as-stop --expect WRONG-WRITE",
    "integrate replay --kills 1 --hand 0 --mut-no-group-rule --expect RACE",
    "integrate replay --kills 0 --hand 1 --mut-relock-incomplete --expect RECORD-UNTRUTHFUL",
    "integrate replay --kills 1 --hand 0 --moves 1 --mut-abort-moves-foreign --expect WRONG-WRITE",
    "integrate replay --kills 0 --hand 0 --mut-starting-state-unfiled --expect WRONG-WRITE",
    "integrate replay --kills 1 --hand 0 --mut-align-after-drop --expect STALE-MARKER",
    "integrate replay --kills 1 --hand 1 --mut-remap-unless-written --expect LOSS",
    "integrate merge --kills 1 --hand 0 --mut-quit-recommits --expect WRONG-WRITE",
    "integrate copy --kills 1 --hand 0 --mut-quit-recommits --expect WRONG-WRITE",
    "integrate replay --repos 2 --picks 1 --kills 1 --hand 0 --mut-drop-per-line --expect STALE-MARKER",
    "integrate replay --kills 1 --hand 0 --mut-in-place-first --expect STALE-MARKER",
    "integrate replay --kills 0 --hand 1 --mut-foreign-unchecked --expect RECORD-UNTRUTHFUL",
    "integrate replay --carry --kills 1 --hand 0 --mut-carry-base-unjournaled --expect WRONG-WRITE",
    "integrate replay --kills 1 --hand 0 --mut-release-skips-brings --expect STALE-RECORD",
    "linked align --kills 0 --edits 0 --mut-release-skips-writes --expect STALE-RECORD",
    "integrate merge --kills 0 --hand 1 --mut-foreign-unchecked --expect RECORD-UNTRUTHFUL",
    "integrate merge --held --repos 2 --kills 2 --hand 1 --moves 1 --check-reduction",
    "integrate merge --held --kills 0 --hand 0 --mut-held-claims-start --expect RECORD-UNTRUTHFUL",
    "update --repos 3 --kills 6",
    "housekeep --moves 2 --kills 2",
    "housekeep --mut-no-compare --expect WRONG-WRITE",
    "housekeep --mut-records-not-compared --expect WRONG-WRITE",
    "housekeep --mut-fails-the-verb --expect VERB-FAILED",
    "update --repos 2 --kills 1 --mut-recompute --expect RECORD-UNTRUTHFUL",
    "update --repos 2 --kills 2 --mut-reset-over-relock --expect WRONG-WRITE",
    "migrate --kills 10 --edits 2 --concurrent",
    "migrate --vary mhf --nameless --kills 8 --edits 2 --concurrent",
    "migrate --vary mhflrp --nameless --kills 3 --edits 2 --concurrent --max-states 150000000",
    "migrate --vary lryxid --kills 6 --edits 0 --concurrent",
    "migrate --vary hxidp --kills 5 --edits 1 --concurrent",
    "migrate --vary mhyxd --nameless --kills 2 --edits 1 --concurrent --max-states 60000000",
    "migrate --vary h --kills 0 --edits 0 --mut-list-order --expect SPURIOUS-REFUSAL",
    "migrate --kills 1 --edits 0 --mut-old-file-first --expect RECOVERY-FAILS",
    "migrate --vary p --kills 0 --edits 0 --mut-floor-per-arm --expect WRONG-WRITE",
    "migrate --vary h --kills 0 --edits 0 --mut-held-written --expect WRONG-WRITE",
    "migrate --vary h --kills 0 --edits 0 --mut-resolution-withheld --expect RECOVERY-FAILS",
    "migrate --vary h --kills 0 --edits 0 --mut-old-op-withholds --expect RECOVERY-FAILS",
    "migrate --vary f --kills 0 --edits 1 --mut-working-from-head --expect LOSS",
    "migrate --kills 1 --edits 0 --mut-second-restore-point --expect DUPLICATE-BACKUP",
    "birth --kills 6",
    "birth --unpinned --kills 6",
    "birth --kills 0 --mut-create-twice --expect VIEW-DRIFT",
    "birth --kills 1 --mut-unborn-unaligned --expect RECOVERY-FAILS",
    "birth --kills 1 --mut-clone-makes-branch --expect RECOVERY-FAILS",
    "linked align --kills 1 --edits 0 --mut-lease-unkeyed --expect STALE-MARKER",
    "integrate replay --kills 1 --hand 0 --mut-relock-no-skip --expect WRONG-WRITE",
    "integrate replay --kills 1 --hand 0 --mut-relock-write-first --expect WRONG-WRITE",
    "seats --ops 2 --no-compare --expect WRONG-WRITE",
    "checkouts create --mut-finish-overwrites --expect LOSS",
    "checkouts create --placement placed-mismatch --edits 0 --commits 0 --kills 0 --mut-placed-unverified --expect WRONG-WRITE",
    "checkouts create --placement placed-mismatch --edits 1 --commits 0 --kills 1 --mut-finish-overwrites --expect LOSS",
    "checkouts create --placement placed-mismatch --concurrent --edits 1 --commits 0 --kills 0 --mut-verify-unkept --expect LOSS",
    "checkouts remove --consent --mut-finish-overwrites --expect LOSS",
    "checkouts create --mut-recover-ignores-moved --expect WRONG-WRITE",
    "checkouts remove --consent --edits 2 --mut-recover-ignores-moved --expect LOSS",
    "checkouts remove --consent --mut-no-group-rule --expect RACE",
    "checkouts remove --consent --mut-no-keep-first --expect LOSS",
];

const SMOKE: &[&str] = &[
    "recovers --calls 2",
    "carry --edits 1 --init0 3 --init1 1",
    "carry --edits 2 --concurrent --init0 0 --init1 0 --mut-k2-before-c6 --expect LOSS",
    "bracket bring-up --edits 1 --concurrent",
    "checkouts remove --consent --concurrent",
    "restore whole --edits 1 --init0 30 --init1 51 --concurrent",
    "integrate replay --repos 2 --picks 1 --kills 1 --hand 1",
    "seats --ops 2",
    "one-run --steps 5",
    "hold --hook-job",
    "threaded --ops 2",
    "birth --kills 2",
    "migrate --vary h --kills 2 --edits 1 --concurrent",
];

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match argv.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => {
            println!("{USAGE}");
            if argv.is_empty() {
                64
            } else {
                0
            }
        }
        Some("lines") => match argv.get(1).and_then(|n| set(n)) {
            Some(lines) => {
                for line in lines {
                    println!("{line}");
                }
                0
            }
            None => {
                eprintln!("lines wants a set: release or smoke\n{USAGE}");
                64
            }
        },
        Some(name) if set(name).is_some() => {
            let mut failed = Vec::new();
            for line in set(name).unwrap_or_default() {
                println!("\n##### {line}");
                let a = Args(line.split_whitespace().map(String::from).collect());
                match run_one(&a) {
                    Ok(true) => {}
                    Ok(false) => failed.push(*line),
                    Err(e) => {
                        eprintln!("{e}");
                        failed.push(*line);
                    }
                }
            }
            if failed.is_empty() {
                println!("\nMODEL-CHECK {name}: every configuration met its expectation");
                0
            } else {
                println!("\nMODEL-CHECK {name}: {} failed:", failed.len());
                for f in failed {
                    println!("  {f}");
                }
                1
            }
        }
        Some(_) => match run_one(&Args(argv)) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(e) => {
                eprintln!("{e}\n{USAGE}");
                64
            }
        },
    };
    std::process::exit(code);
}
