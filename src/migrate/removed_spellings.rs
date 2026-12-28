//! The verbs and flag forms rwv once had, each with the line that names what
//! replaced it.

use std::ffi::OsString;

use super::Release;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Verb,
    Flag(&'static str),
    Operand,
}

pub struct Removal {
    pub under: &'static [&'static str],
    pub form: Form,
    pub successor: &'static str,
    #[cfg_attr(not(test), expect(dead_code, reason = "only the floor test reads it"))]
    pub(super) removed_in: Release,
}

const fn verb(
    under: &'static [&'static str],
    removed_in: Release,
    successor: &'static str,
) -> Removal {
    Removal {
        under,
        form: Form::Verb,
        successor,
        removed_in,
    }
}

const V0_26_0: Release = Release(0, 26, 0);
const V0_27_0: Release = Release(0, 27, 0);
const V0_27_2: Release = Release(0, 27, 2);
const V0_28_4: Release = Release(0, 28, 4);

const fn let_go_by_land(flag: &'static str) -> Removal {
    Removal {
        under: &["land"],
        form: Form::Flag(flag),
        removed_in: V0_28_4,
        successor: "a landing that can't remove its workweave is done, and names the `rwv \
                    workweave delete` line that goes on, which takes this flag",
    }
}

const fn let_go_by_member_remove(flag: &'static str) -> Removal {
    Removal {
        under: &["member", "remove"],
        form: Form::Flag(flag),
        removed_in: V0_28_4,
        successor: "`rwv member remove <member> --delete` leaves a clone that something holds, \
                    names what, and deletes it when run again once nothing does",
    }
}

pub const REMOVALS: &[Removal] = &[
    verb(&["add"], V0_26_0, "`rwv member add` adds a member"),
    verb(&["remove"], V0_26_0, "`rwv member remove` removes a member"),
    verb(
        &["role"],
        V0_26_0,
        "`rwv member set-role` changes a member's role",
    ),
    verb(
        &["sync-to"],
        V0_26_0,
        "`rwv land` lands the checked-out feature into its target",
    ),
    verb(
        &["backup"],
        V0_27_0,
        "`rwv restore-point` lists, shows, restores, drops and prunes the restore points rwv keeps",
    ),
    verb(
        &["workweave", "set-container"],
        V0_26_0,
        "`rwv workweave set-default-create-basedir` records where workweaves are created",
    ),
    verb(&["workweave", "log"], V0_26_0, "`rwv log` shows the log"),
    verb(
        &["workweave", "set-discard-unrecognized"],
        V0_27_2,
        "`--discard-unrecognized` on `rwv workweave delete` removes what nothing declares \
         disposable, for that run; \
         `rwv workweave set-disposable` declares paths every delete removes",
    ),
    Removal {
        under: &["init"],
        form: Form::Flag("--adopt"),
        removed_in: V0_26_0,
        successor: "`rwv clone <source>` is the one verb that takes a project from a remote, and \
                    `rwv clone <source> --init-manifest` writes the skeleton `rwv.toml` for a \
                    repository that has none",
    },
    Removal {
        under: &["fetch"],
        form: Form::Operand,
        removed_in: V0_26_0,
        successor: "`rwv clone <source>` clones a project; `rwv fetch` takes no source and \
                    fetches every remote of every repo",
    },
    Removal {
        under: &["sync"],
        form: Form::Operand,
        removed_in: V0_26_0,
        successor: "it takes in the target, and `--from <branch>` \
                    merges one in",
    },
    Removal {
        under: &[],
        form: Form::Flag("--strategy"),
        removed_in: V0_26_0,
        successor: "how a repo takes in is the branch's history, recorded with `rwv branch \
                    set-history` and overridden for one run with `--history`",
    },
    Removal {
        under: &["fetch"],
        form: Form::Flag("--no-reference"),
        removed_in: V0_27_0,
        successor: "`--role` selects the roles to fetch",
    },
    Removal {
        under: &["clone"],
        form: Form::Flag("--no-reference"),
        removed_in: V0_27_0,
        successor: "`--role` selects the roles to clone",
    },
    let_go_by_land("--discard-unlanded"),
    let_go_by_land("--discard-unpublished"),
    let_go_by_land("--discard-unrecognized"),
    let_go_by_member_remove("--delete-shared-clone"),
    let_go_by_member_remove("--discard-unpublished"),
    Removal {
        under: &["member", "set-recurse-submodules"],
        form: Form::Flag("--no-materialize"),
        removed_in: V0_28_4,
        successor: "this verb runs no install hook, so there is nothing to skip: leave the flag \
                    out",
    },
];

fn spelled(removal: &Removal) -> String {
    let path = removal.under.join(" ");
    match removal.form {
        Form::Verb => format!("rwv has no `{path}` verb"),
        Form::Flag(flag) if path.is_empty() => format!("`{flag}` is not a flag of rwv"),
        Form::Flag(flag) => format!("`{flag}` is not a flag of `rwv {path}`"),
        Form::Operand => format!("`rwv {path}` takes no operand"),
    }
}

pub fn line(removal: &Removal) -> String {
    format!("{}: {}", spelled(removal), removal.successor)
}

pub fn verb_pointer(name: &str) -> Option<String> {
    REMOVALS
        .iter()
        .find(|removal| removal.form == Form::Verb && removal.under == [name])
        .map(line)
}

/// The removal a clap parse error was about, when the spelling it rejected is
/// one rwv once accepted.
pub fn for_parse_error(err: &clap::Error, args: &[OsString]) -> Option<String> {
    use clap::error::{ContextKind, ErrorKind};
    let offending = err
        .get(ContextKind::InvalidSubcommand)
        .or_else(|| err.get(ContextKind::InvalidArg));
    let offending = offending?.to_string();
    let words: Vec<String> = args
        .iter()
        .skip(1)
        .filter_map(|arg| arg.to_str())
        .filter(|arg| !arg.starts_with('-'))
        .map(str::to_owned)
        .collect();
    let follows = |under: &[&str]| {
        let mut rest = words.iter();
        under.iter().all(|word| rest.any(|seen| seen == word))
    };
    let kind = err.kind();
    REMOVALS
        .iter()
        .find(|removal| match removal.form {
            Form::Verb => {
                kind == ErrorKind::InvalidSubcommand
                    && removal.under.last() == Some(&offending.as_str())
                    && follows(&removal.under[..removal.under.len() - 1])
            }
            Form::Flag(flag) => {
                kind == ErrorKind::UnknownArgument
                    && (offending == flag || offending.starts_with(&format!("{flag}=")))
                    && follows(removal.under)
            }
            Form::Operand => {
                kind == ErrorKind::UnknownArgument
                    && !offending.starts_with('-')
                    && follows(removal.under)
            }
        })
        .map(line)
}
