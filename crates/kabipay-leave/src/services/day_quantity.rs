//! Operational leave postings have a whole- or half-day quantum. Exact formula
//! inputs and historical evidence are retained separately, never rounded here.
use kabipay_common::{KabiPayError, KabiPayResult};
use rust_decimal::Decimal;

pub(super) fn floor_entitlement(value: Decimal) -> Decimal {
    let value = value.max(Decimal::ZERO);
    let half = Decimal::new(5, 1);
    value.trunc()
        + if value.fract() >= half {
            half
        } else {
            Decimal::ZERO
        }
}

pub(super) fn require_half_day(value: Decimal, field: &str) -> KabiPayResult<()> {
    let fraction = value.fract().abs();
    if fraction != Decimal::ZERO && fraction != Decimal::new(5, 1) {
        return Err(KabiPayError::Validation(format!(
            "{field} must use whole or half days; historical fractions require HR review"
        )));
    }
    Ok(())
}

pub(super) fn require_nonnegative_half_day(value: Decimal, field: &str) -> KabiPayResult<()> {
    require_half_day(value, field)?;
    if value < Decimal::ZERO {
        return Err(KabiPayError::Validation(format!(
            "{field} cannot be negative"
        )));
    }
    Ok(())
}
