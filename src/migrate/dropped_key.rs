use super::Arm;
use crate::manifest::{census, ignore_list};

/// A table of `rwv.toml`, and the key in it that rwv no longer reads.
const DROPPED: [(Arm, [&str; 2]); 2] = [
    (
        Arm::DiscardUnrecognized,
        ["workweave", "discard-unrecognized"],
    ),
    (Arm::GitaIntegration, ["integrations", "gita"]),
];

/// The arms whose key `content` holds.
pub(super) fn recognized(content: &str) -> Vec<Arm> {
    let Ok(document) = content.parse::<toml::Table>() else {
        return Vec::new();
    };
    let holds = |[table, key]: [&str; 2]| {
        let table = document.get(table).and_then(toml::Value::as_table);
        table.is_some_and(|table| table.contains_key(key))
    };
    let dropped = DROPPED.into_iter().filter(|(_, path)| holds(*path));
    dropped.map(|(arm, _)| arm).collect()
}

/// `content` without the keys and the `ignore-if-unknown` entries that name
/// them; `None` when it holds none.
pub(super) fn transform(content: &str) -> Option<String> {
    let mut document: toml_edit::DocumentMut = content.parse().ok()?;
    let mut is_changed = false;
    for (_, path) in DROPPED {
        let table = document.get_mut(path[0]);
        let table = table.and_then(toml_edit::Item::as_table_like_mut);
        if table.and_then(|table| table.remove(path[1])).is_some() {
            let path = path.map(|key| census::Segment::Key(key.to_owned()));
            drop_entries_naming(&mut document, &path);
            is_changed = true;
        }
    }
    is_changed.then(|| document.to_string())
}

fn drop_entries_naming(document: &mut toml_edit::DocumentMut, path: &[census::Segment]) {
    let Some(list) = document
        .get(ignore_list::KEY)
        .and_then(toml_edit::Item::as_array)
    else {
        return;
    };
    let kept: Vec<String> = list
        .iter()
        .filter_map(toml_edit::Value::as_str)
        .filter(|entry| !ignore_list::Pattern::parse(entry).is_ok_and(|p| p.matches(path)))
        .map(str::to_owned)
        .collect();
    if kept.len() == list.len() {
        return;
    }
    match kept.is_empty() {
        true => {
            document.remove(ignore_list::KEY);
        }
        false => {
            document.insert(
                ignore_list::KEY,
                toml_edit::Item::Value(ignore_list::array(&kept)),
            );
        }
    }
}
