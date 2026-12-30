//! The part of an address that is a secret: a password, or a token that stands
//! where a user would.

use std::borrow::Cow;

const HIDDEN: &str = "***";

/// `text` with the secret of every address in it as `***`. Of ssh a user is none.
///
/// Nothing but what ends an address's host ends the look for its `@`: a password may
/// have a blank or a quote in it, and too much hidden loses less than too little.
pub(crate) fn hidden(text: &str) -> Cow<'_, str> {
    let mut said = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + "://".len());
        said.push_str(before);
        rest = after;
        let host_ends = after.find(['/', '?', '#']).unwrap_or(after.len());
        let Some(user_ends) = after[..host_ends].rfind('@') else {
            continue;
        };
        let user = &after[..user_ends];
        let shown = match is_ssh(before) {
            true => user.find(':').map_or(user_ends, |colon| colon + 1),
            false => 0,
        };
        said.push_str(&user[..shown]);
        if shown < user_ends {
            said.push_str(HIDDEN);
        }
        rest = &after[user_ends..];
    }
    match said.is_empty() {
        true => Cow::Borrowed(text),
        false => match said + rest {
            same if same == text => Cow::Borrowed(text),
            hidden => Cow::Owned(hidden),
        },
    }
}

/// Whether `text` is as [`hidden`] leaves one that has a secret.
pub(crate) fn has_hidden(text: &str) -> bool {
    ["://***@", ":***@"].iter().any(|it| text.contains(it))
}

/// By what stands before the address, its `://` included.
fn is_ssh(before: &str) -> bool {
    let scheme = before.trim_end_matches("://");
    let is_of_it = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
    let begins = scheme.rfind(|c| !is_of_it(c));
    let scheme = begins.map_or(scheme, |at| {
        scheme[at..].trim_start_matches(|c| !is_of_it(c))
    });
    let mut parts = scheme.split('+');
    parts.any(|part| part.eq_ignore_ascii_case("ssh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_or_a_token_is_hidden_and_a_user_of_ssh_is_not() {
        for (text, says) in [
            ("https://u:p@host/x", "https://***@host/x"),
            ("https://token@host", "https://***@host"),
            ("HTTPS://token@host:8080/x", "HTTPS://***@host:8080/x"),
            ("ftp://u:p@host/x", "ftp://***@host/x"),
            ("https://u:p@ss@host/x", "https://***@host/x"),
            ("https://u:a \"b' c@host/x", "https://***@host/x"),
            ("https://u:p\u{e9}@host/x", "https://***@host/x"),
            ("https://u:p@host?a=b@c", "https://***@host?a=b@c"),
            ("ssh://git:p@host/x", "ssh://git:***@host/x"),
            ("SSH://git:p@host/x", "SSH://git:***@host/x"),
            ("git+ssh://git:p:q@host/x", "git+ssh://git:***@host/x"),
            (
                "url.https://t@host/.insteadof",
                "url.https://***@host/.insteadof",
            ),
            (
                "'https://a@h/x' and ssh://g:p@h/y, https://b@h",
                "'https://***@h/x' and ssh://g:***@h/y, https://***@h",
            ),
        ] {
            assert_eq!(hidden(text), says);
            assert_eq!(hidden(says), says, "once more");
            assert!(has_hidden(says) && !has_hidden(text), "{text}");
        }
        for text in [
            "",
            "ssh://git@host/x",
            "git@host:path",
            "https://host/a@b",
            "https://host#a@b",
            "/a/folder@home",
            "someone@home: no ://",
        ] {
            assert_eq!(hidden(text), text);
            assert!(!has_hidden(text), "{text}");
        }
    }
}
