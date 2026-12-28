//! How a hook ends the git or the rwv that runs it, and nobody else's process.

/// Shell that kills the process whose number the shell word `pid` gives, where
/// it runs `program`, a shell pattern. A hook finds it by its place in the tree,
/// and where git or rwv has ended a moment before, that place is whoever's took
/// its children over: the systemd of the user's own session, say. Then nothing
/// is killed, and the test that counts on the kill fails.
pub(crate) fn ends_its_own(pid: &str, program: &str) -> String {
    format!(
        "ends={pid}\nruns=\"$(ps -o comm= -p \"$ends\")\"\ncase \"${{runs##*/}}\" in\n{program}) \
         kill -9 \"$ends\" ;;\n*) echo \"not killed: $ends runs '$runs'\" >&2 ;;\nesac"
    )
}
