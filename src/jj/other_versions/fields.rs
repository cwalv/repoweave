//! The fields our jj knows in the files of its operation store, and the first
//! one a file holds beside them. jj-lib reads past such a field without a word
//! and writes the next file without it.

struct Message {
    values: &'static [u64],
    messages: &'static [(u64, &'static Message)],
}

const fn of_values(values: &'static [u64]) -> Message {
    Message {
        values,
        messages: &[],
    }
}

const PAIR: Message = of_values(&[1, 2]);
const TERM: Message = of_values(&[1]);
const REF_CONFLICT: Message = Message {
    values: &[],
    messages: &[(1, &TERM), (2, &TERM)],
};
const REF_TARGET: Message = Message {
    values: &[1],
    messages: &[(2, &PAIR), (3, &REF_CONFLICT)],
};
const NAMED_TARGET: Message = Message {
    values: &[1],
    messages: &[(2, &REF_TARGET)],
};
const REMOTE_BOOKMARK: Message = Message {
    values: &[1, 3],
    messages: &[(2, &REF_TARGET)],
};
const BOOKMARK: Message = Message {
    values: &[1],
    messages: &[(2, &REF_TARGET), (3, &REMOTE_BOOKMARK)],
};
const GIT_REF: Message = Message {
    values: &[1, 2],
    messages: &[(3, &REF_TARGET)],
};
const REMOTE_REF: Message = Message {
    values: &[1, 3],
    messages: &[(2, &TERM)],
};
const REMOTE_VIEW: Message = Message {
    values: &[1],
    messages: &[(2, &REMOTE_REF), (3, &REMOTE_REF)],
};
/// 4 and 10 are of older releases: jj reads neither, and drops both itself.
const VIEW: Message = Message {
    values: &[1, 2, 4, 7, 10, 12],
    messages: &[
        (3, &GIT_REF),
        (5, &BOOKMARK),
        (6, &NAMED_TARGET),
        (8, &PAIR),
        (9, &REF_TARGET),
        (11, &REMOTE_VIEW),
        (13, &NAMED_TARGET),
    ],
};
const METADATA: Message = Message {
    values: &[3, 4, 5, 7, 8],
    messages: &[(1, &PAIR), (2, &PAIR), (6, &PAIR)],
};
const OPERATION: Message = Message {
    values: &[1, 2, 5],
    messages: &[(3, &METADATA), (4, &PAIR)],
};

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// The content of the next field, of the wire type `kind`.
fn content<'a>(bytes: &mut &'a [u8], kind: u64) -> Option<&'a [u8]> {
    let length = match kind {
        0 => {
            varint(bytes)?;
            0
        }
        1 => 8,
        2 => usize::try_from(varint(bytes)?).ok()?,
        5 => 4,
        _ => return None,
    };
    let (content, rest) = bytes.split_at_checked(length)?;
    *bytes = rest;
    Some(content)
}

impl Message {
    /// The number of the first unknown field, after those of the fields it
    /// lies in. What is no message at all holds none: jj-lib refuses it.
    fn unknown_in(&self, mut bytes: &[u8]) -> Option<String> {
        while !bytes.is_empty() {
            let tag = varint(&mut bytes)?;
            let (field, kind) = (tag >> 3, tag & 7);
            let within = self.messages.iter().find(|(known, _)| *known == field);
            if within.is_none() && !self.values.contains(&field) {
                return Some(field.to_string());
            }
            let content = content(&mut bytes, kind)?;
            if let Some(unknown) = within.and_then(|(_, message)| message.unknown_in(content)) {
                return Some(format!("{field}.{unknown}"));
            }
        }
        None
    }
}

pub(super) fn unknown_in_view(file: &[u8]) -> Option<String> {
    VIEW.unknown_in(file)
}

pub(super) fn unknown_in_operation(file: &[u8]) -> Option<String> {
    OPERATION.unknown_in(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jj_lib::backend::{CommitId, MillisSinceEpoch, Timestamp};
    use jj_lib::merge::Merge;
    use jj_lib::object_id::ObjectId as _;
    use jj_lib::op_store::{
        OpStore as _, Operation, OperationId, OperationMetadata, RemoteRef, RemoteRefState,
        RemoteView, RootOperationData, TimestampRange, View,
    };
    use jj_lib::simple_op_store::SimpleOpStore;
    use pollster::FutureExt as _;

    /// Each struct is spelled out, so that a jj-lib with one more field in one
    /// of them does not compile here until the table above has it too.
    #[test]
    fn a_view_and_an_operation_our_jj_writes_with_every_field_hold_no_unknown_one() {
        let tmp = crate::tempdir().unwrap();
        let id = |byte| CommitId::from_bytes(&[byte; 20]);
        let root = RootOperationData {
            root_commit_id: id(0),
        };
        let store = SimpleOpStore::init(tmp.path(), root).unwrap();
        let conflict = Merge::from_vec(vec![Some(id(1)), None, Some(id(2))]);
        let remote_ref = RemoteRef {
            target: conflict.clone(),
            state: RemoteRefState::Tracked,
        };
        let view = View {
            head_ids: [id(1), id(2)].into(),
            local_bookmarks: [("main".into(), conflict.clone())].into(),
            local_tags: [("v1".into(), conflict.clone())].into(),
            remote_views: [(
                "origin".into(),
                RemoteView {
                    bookmarks: [("main".into(), remote_ref.clone())].into(),
                    tags: [("v1".into(), remote_ref)].into(),
                },
            )]
            .into(),
            git_refs: [("refs/heads/main".into(), conflict.clone())].into(),
            git_heads: [("default".into(), conflict)].into(),
            wc_commit_ids: [("default".into(), id(3))].into(),
        };
        let view_id = store.write_view(&view).block_on().unwrap();
        let at = Timestamp {
            timestamp: MillisSinceEpoch(1),
            tz_offset: 60,
        };
        let operation = Operation {
            view_id: view_id.clone(),
            parents: vec![OperationId::from_bytes(&[1; 64])],
            metadata: OperationMetadata {
                time: TimestampRange { start: at, end: at },
                description: "all of it".to_owned(),
                hostname: "host".to_owned(),
                username: "user".to_owned(),
                is_snapshot: true,
                workspace_name: Some("default".into()),
                attributes: [("key".to_owned(), "value".to_owned())].into(),
            },
            commit_predecessors: Some([(id(1), vec![id(2)])].into()),
        };
        let operation = store.write_operation(&operation).block_on().unwrap();

        let read = |kind: &str, id: String| std::fs::read(tmp.path().join(kind).join(id)).unwrap();
        assert_eq!(unknown_in_view(&read("views", view_id.hex())), None);
        let operation = read("operations", operation.hex());
        assert_eq!(unknown_in_operation(&operation), None);
    }

    #[test]
    fn a_view_as_a_jj_before_0_26_wrote_it_holds_no_unknown_field() {
        let public_head_and_migrated = [4 << 3 | 2, 1, b'x', 10 << 3, 1];
        assert_eq!(unknown_in_view(&public_head_and_migrated), None);
    }

    #[test]
    fn an_unknown_field_is_named_by_the_fields_it_lies_in() {
        let nested = [13 << 3 | 2, 4, 2 << 3 | 2, 2, 4 << 3, 1];
        assert_eq!(unknown_in_view(&nested).as_deref(), Some("13.2.4"));
        assert_eq!(unknown_in_view(&[9 << 3 | 2, 9]), None);
        assert_eq!(unknown_in_view(&[0xff; 11]), None);
    }
}
