use super::Arm;
use rwv_model::migrate::Shape;

/// The shape of the explorer's model that stands for `arm`. The content
/// arms are one shape there: they are composed into one write.
fn shape(arm: Arm) -> Shape {
    match arm {
        Arm::MarkerName => Shape::Names,
        Arm::IndexPath => Shape::Index,
        Arm::OpRecordSchema => Shape::ChoiceAfterHolds,
        Arm::StartingStateRefs => Shape::RefsAfterRecords,
        Arm::MemberKeys | Arm::DiscardUnrecognized | Arm::GitaIntegration => {
            Shape::CommittedContent
        }
        Arm::LockDriver => Shape::Config,
        Arm::DigestsFormat => Shape::UncommittedContent,
        Arm::BranchRecords => Shape::Record,
        Arm::HistoryUnset => Shape::ChoiceWithNeeds,
    }
}

/// The arms of the code that `shape` stands for.
fn arms(shape: Shape) -> &'static [Arm] {
    match shape {
        Shape::Names => &[Arm::MarkerName],
        Shape::Index => &[Arm::IndexPath],
        Shape::ChoiceAfterHolds => &[Arm::OpRecordSchema],
        Shape::RefsAfterRecords => &[Arm::StartingStateRefs],
        Shape::CommittedContent => &[
            Arm::MemberKeys,
            Arm::DiscardUnrecognized,
            Arm::GitaIntegration,
        ],
        Shape::Config => &[Arm::LockDriver],
        Shape::UncommittedContent => &[Arm::DigestsFormat],
        Shape::Record => &[Arm::BranchRecords],
        Shape::ChoiceWithNeeds => &[Arm::HistoryUnset],
    }
}

fn closure(arm: Arm) -> std::collections::BTreeSet<Shape> {
    let mut pending = arm.after().to_vec();
    let mut seen: Vec<Arm> = Vec::new();
    while let Some(dep) = pending.pop() {
        if !seen.contains(&dep) {
            seen.push(dep);
            pending.extend_from_slice(dep.after());
        }
    }
    seen.into_iter().map(shape).collect()
}

#[test]
fn every_arm_maps_to_a_shape_and_every_shape_to_its_arms_and_back() {
    for arm in Arm::ALL {
        assert!(arms(shape(arm)).contains(&arm), "{}", arm.token());
    }
    for shape in Shape::ALL {
        assert!(!arms(shape).is_empty(), "{shape:?} stands for no arm");
        for arm in arms(shape) {
            assert_eq!(self::shape(*arm), shape);
        }
    }
    let named: Vec<Shape> = Arm::ALL
        .iter()
        .filter_map(|arm| Shape::named(&arm.token()))
        .collect();
    assert_eq!(
        named.len(),
        Arm::ALL.len() - 2,
        "every arm but those composed into another's write carries the model's name"
    );
}

#[test]
fn the_codes_after_edges_are_the_models() {
    for arm in Arm::ALL {
        let model: std::collections::BTreeSet<Shape> = shape(arm).after().into_iter().collect();
        assert_eq!(closure(arm), model, "{}", arm.token());
    }
}

#[test]
fn the_codes_needs_edges_are_the_models() {
    for arm in Arm::ALL {
        let model: std::collections::BTreeSet<Shape> = shape(arm).needs().into_iter().collect();
        let code: std::collections::BTreeSet<Shape> =
            arm.needs().iter().copied().map(shape).collect();
        assert_eq!(code, model, "{}", arm.token());
    }
}

#[test]
fn every_pause_point_of_a_shape_is_one_of_its_steps() {
    for shape in Shape::ALL {
        assert!(
            shape.pauses().len() <= shape.steps().len(),
            "{shape:?} passes a pause point between no two of its steps"
        );
    }
}
