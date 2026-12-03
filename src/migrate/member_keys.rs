use std::fmt;

/// A member-entry key an earlier release wrote, and the key that replaced it.
const KEYS: [(&str, &str); 2] = [("version", "branch"), ("submodules", "recurse-submodules")];

pub(super) fn recognizes(content: &str) -> bool {
    let Ok(document) = content.parse::<toml::Table>() else {
        return false;
    };
    document
        .get("repositories")
        .and_then(toml::Value::as_table)
        .is_some_and(|members| {
            members
                .values()
                .filter_map(toml::Value::as_table)
                .any(|entry| KEYS.iter().any(|(old, _)| entry.contains_key(*old)))
        })
}

/// Why the keys cannot be rewritten mechanically.
#[derive(Debug, PartialEq, Eq)]
enum Rewrite {
    BothSpellings { member: String, key: &'static str },
    UnknownValue { member: String, value: String },
}

impl fmt::Display for Rewrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BothSpellings { member, key } => write!(
                f,
                "{member} names both `{key}` and its replacement; keep the one you mean"
            ),
            Self::UnknownValue { member, value } => write!(
                f,
                "{member}: `submodules = {value}` is neither \"local\" nor \"skip\""
            ),
        }
    }
}

/// `content` with every member-entry key an earlier release wrote renamed in
/// place, its comments and order kept: `version` becomes `branch`,
/// `submodules = "skip"` becomes `recurse-submodules = false`, and
/// `submodules = "local"`, which is what an absent `recurse-submodules`
/// means, is dropped. `Ok(None)` when it names none; `Err` says why it
/// cannot be done mechanically.
pub(super) fn transform(content: &str) -> Result<Option<String>, String> {
    rewrite(content).map_err(|why| why.to_string())
}

fn rewrite(content: &str) -> Result<Option<String>, Rewrite> {
    use toml_edit::{DocumentMut, Item, Key, Value};

    let Ok(mut document) = content.parse::<DocumentMut>() else {
        return Ok(None);
    };
    let mut rewrote = false;
    let Some(members) = document
        .get_mut("repositories")
        .and_then(Item::as_table_like_mut)
    else {
        return Ok(None);
    };
    for (member, entry) in members.iter_mut() {
        let Some(entry) = entry.as_table_like_mut() else {
            continue;
        };
        let member = member.get().to_owned();
        let names: Vec<String> = entry.iter().map(|(name, _)| name.to_owned()).collect();
        if !names
            .iter()
            .any(|name| KEYS.iter().any(|(old, _)| old == name))
        {
            continue;
        }
        for (old, new) in KEYS {
            if names.iter().any(|n| n == old) && names.iter().any(|n| n == new) {
                return Err(Rewrite::BothSpellings { member, key: old });
            }
        }
        let mut kept: Vec<(Key, Item)> = Vec::with_capacity(names.len());
        for name in &names {
            let (key, item) = entry
                .get_key_value(name)
                .map(|(key, item)| (key.clone(), item.clone()))
                .expect("a name just listed from the table is in it");
            kept.push((key, item));
        }
        entry.clear();
        for (key, item) in kept {
            match key.get() {
                "version" => {
                    let renamed = Key::new("branch").with_leaf_decor(key.leaf_decor().clone());
                    entry.entry_format(&renamed).or_insert(item);
                }
                "submodules" => match item.as_str() {
                    Some("local") => {}
                    Some("skip") => {
                        let mut value = Value::from(false);
                        if let Some(old) = item.as_value() {
                            *value.decor_mut() = old.decor().clone();
                        }
                        let renamed = Key::new("recurse-submodules")
                            .with_leaf_decor(key.leaf_decor().clone());
                        entry.entry_format(&renamed).or_insert(Item::Value(value));
                    }
                    _ => {
                        return Err(Rewrite::UnknownValue {
                            member,
                            value: item.to_string().trim().to_owned(),
                        })
                    }
                },
                _ => {
                    entry.entry_format(&key).or_insert(item);
                }
            }
        }
        rewrote = true;
    }
    Ok(rewrote.then(|| document.to_string()))
}
