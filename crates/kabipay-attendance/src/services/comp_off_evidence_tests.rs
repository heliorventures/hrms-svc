use super::*;

#[test]
fn comp_off_requires_final_complete_off_day_and_shift() {
    assert_eq!(
        eligible_units(true, false, true, false, Some(480), 480),
        Some(2)
    );
    assert_eq!(
        eligible_units(true, true, true, false, Some(480), 240),
        Some(1)
    );
    assert_eq!(
        eligible_units(true, false, true, false, Some(481), 240),
        Some(0)
    );
    assert_eq!(
        eligible_units(true, false, true, false, Some(481), 241),
        Some(1)
    );
    assert_eq!(
        eligible_units(false, false, true, false, Some(480), 480),
        Some(0)
    );
    assert_eq!(
        eligible_units(true, false, false, false, Some(480), 480),
        None
    );
    assert_eq!(
        eligible_units(true, false, true, true, Some(480), 480),
        None
    );
    assert_eq!(eligible_units(true, false, true, false, None, 480), None);
}
