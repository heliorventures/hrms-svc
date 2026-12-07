//! Pure admission policy; the database owns lease time and wake generations.
pub(crate) fn retry_seconds(attempts: i32) -> i64 {
    (5_i64 * (1_i64 << attempts.saturating_sub(1).clamp(0, 6))).min(300)
}
pub(crate) fn rotate<T>(items: &mut [T]) {
    if !items.is_empty() {
        items.rotate_left(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failure_retry_is_bounded_and_never_runs_a_missed_tick_burst() {
        assert_eq!(retry_seconds(1), 5);
        assert_eq!(retry_seconds(2), 10);
        assert_eq!(retry_seconds(30), 300);
    }
    #[test]
    fn rotation_gives_every_company_first_admission_without_reordering_identity() {
        let mut companies = vec![1, 2, 3];
        rotate(&mut companies);
        assert_eq!(companies, vec![2, 3, 1]);
        rotate(&mut companies);
        assert_eq!(companies, vec![3, 1, 2]);
        rotate(&mut companies);
        assert_eq!(companies, vec![1, 2, 3]);
        rotate::<i32>(&mut []);
    }
}
