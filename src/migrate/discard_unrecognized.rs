use crate::manifest::{census, ignore_list};

const PATH: [&str; 2] = ["workweave", "discard-unrecognized"];

pub(super) fn recognizes(content: &str) -> bool {
    let Ok(document) = content.parse::<toml::Table>() else {
        return false;
    };
    document
        .get(PATH[0])
        .and_then(toml::Value::as_table)
        .is_some_and(|table| table.contains_key(PATH[1]))
}

/// `content` without the `[workweave]` key and the `ignore-if-unknown`
/// entries that name it; `None` when it holds neither.
pub(super) fn transform(content: &str) -> Option<String> {
    let mut document: toml_edit::DocumentMut = content.parse().ok()?;
    let table = document.get_mut(PATH[0])?.as_table_like_mut()?;
    table.remove(PATH[1])?;
    let retired = PATH.map(|key| census::Segment::Key(key.to_owned()));
    drop_entries_naming(&mut document, &retired);
    Some(document.to_string())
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
