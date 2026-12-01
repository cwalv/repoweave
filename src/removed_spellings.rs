//! The verbs and flag forms rwv once had, each with the line that names what
//! replaced it.

use std::ffi::OsString;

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
}

const fn verb(under: &'static [&'static str], successor: &'static str) -> Removal {
    Removal {
        under,
        form: Form::Verb,
        successor,
    }
}

const SETUP_BY_CLONE: &str =
    "bootstrap a machine with `rwv clone` into a new directory, install the \
     toolchains the project pins, and run the project's own setup script";

// Every verb the CHANGELOG lists as renamed or removed since 0.24, plus the
// three a release's own history added and took out again.
pub const REMOVALS: &[Removal] = &[
    verb(&["add"], "`rwv member add` adds a member"),
    verb(&["remove"], "`rwv member remove` removes a member"),
    verb(&["role"], "`rwv member set-role` changes a member's role"),
    verb(
        &["sync-to"],
        "`rwv land` lands the checked-out feature into its target",
    ),
    verb(
        &["backup"],
        "`rwv restore-point` lists, shows, restores, drops and prunes the restore points rwv keeps",
    ),
    verb(&["run"], SETUP_BY_CLONE),
    verb(&["entry-point"], SETUP_BY_CLONE),
    verb(
        &["retire"],
        "nothing replaces it; `rwv workweave delete` removes a workweave and `rwv member remove` \
         takes a member out of the project",
    ),
    verb(
        &["workweave", "set-container"],
        "`rwv workweave set-default-create-basedir` records where workweaves are created",
    ),
    verb(&["workweave", "log"], "`rwv log` shows the log"),
    verb(
        &["workweave", "set-discard-unrecognized"],
        "`--discard-unrecognized` on `rwv workweave delete`, or on the continue of a stopped \
         `rwv land --retire`, removes what nothing declares disposable, for that run; \
         `rwv workweave set-disposable` declares paths every delete removes",
    ),
    Removal {
        under: &["init"],
        form: Form::Flag("--adopt"),
        successor: "`rwv clone <source>` is the one verb that takes a project from a remote, and \
                    `rwv clone <source> --init-manifest` writes the skeleton `rwv.toml` for a \
                    repository that has none",
    },
    Removal {
        under: &["fetch"],
        form: Form::Operand,
        successor: "`rwv clone <source>` clones a project; `rwv fetch` takes no source and \
                    fetches every remote of every repo",
    },
    Removal {
        under: &["sync"],
        form: Form::Operand,
        successor: "it takes in the target, and `--from <branch>` \
                    merges one in",
    },
    Removal {
        under: &[],
        form: Form::Flag("--strategy"),
        successor: "how a repo takes in is the branch's history, recorded with `rwv branch \
                    set-history` and overridden for one run with `--history`",
    },
    Removal {
        under: &["fetch"],
        form: Form::Flag("--no-reference"),
        successor: "`--role` selects the roles to fetch",
    },
    Removal {
        under: &["clone"],
        form: Form::Flag("--no-reference"),
        successor: "`--role` selects the roles to clone",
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
