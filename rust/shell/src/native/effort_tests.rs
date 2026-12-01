use super::{
    accumulate_effort_wheel, ordered_effort_ladder, step_effort_ladder_index, EffortWheelState,
};

#[test]
fn ordered_effort_ladder_uses_canonical_low_to_high_order() {
    let ladder = ordered_effort_ladder(&[
        ("high".into(), "High".into()),
        ("off".into(), "Off".into()),
        ("low".into(), "Low".into()),
        ("max".into(), "Max".into()),
    ]);
    assert_eq!(
        ladder.iter().map(|(value, _)| value.as_str()).collect::<Vec<_>>(),
        vec!["off", "low", "high", "max"]
    );
    assert!(ordered_effort_ladder(&[("fast".into(), "Fast".into())]).is_empty());
}

#[test]
fn effort_wheel_accumulates_trackpad_travel_and_reverses_immediately() {
    let now = std::time::Instant::now();
    let (state, direction) = accumulate_effort_wheel(EffortWheelState::default(), -20.0, now);
    assert_eq!(direction, 0);
    let (state, direction) = accumulate_effort_wheel(state, -21.0, now);
    assert_eq!(direction, 1);
    let (_, direction) = accumulate_effort_wheel(state, 20.0, now);
    assert_eq!(direction, 0);
}

#[test]
fn effort_ladder_step_clamps_at_the_ends() {
    assert_eq!(step_effort_ladder_index(0, -1, 4), Some(0));
    assert_eq!(step_effort_ladder_index(2, 1, 4), Some(3));
    assert_eq!(step_effort_ladder_index(3, 1, 4), Some(3));
    assert_eq!(step_effort_ladder_index(0, 1, 0), None);
}
