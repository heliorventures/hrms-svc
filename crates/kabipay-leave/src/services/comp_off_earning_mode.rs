use async_graphql::Enum;
use serde::{Deserialize, Serialize};

#[derive(Enum, Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CompOffEarningMode {
    AutoCredit,
    DiscoverThenHrApprove,
}

impl CompOffEarningMode {
    pub fn stored(self) -> &'static str {
        match self {
            Self::AutoCredit => "AUTO_CREDIT",
            Self::DiscoverThenHrApprove => "DISCOVER_THEN_HR_APPROVE",
        }
    }
    pub fn parse(value: &str) -> kabipay_common::KabiPayResult<Self> {
        match value {
            "AUTO_CREDIT" => Ok(Self::AutoCredit),
            "DISCOVER_THEN_HR_APPROVE" => Ok(Self::DiscoverThenHrApprove),
            _ => Err(kabipay_common::KabiPayError::Validation(
                "unknown comp-off earning mode".into(),
            )),
        }
    }
}
pub fn requires_earning_approval(
    mode: CompOffEarningMode,
    has_credit: bool,
    approved: bool,
) -> bool {
    mode == CompOffEarningMode::DiscoverThenHrApprove && !has_credit && !approved
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_earning_cannot_enter_the_spendable_credit_ledger() {
        assert!(requires_earning_approval(
            CompOffEarningMode::DiscoverThenHrApprove,
            false,
            false
        ));
        assert!(!requires_earning_approval(
            CompOffEarningMode::AutoCredit,
            false,
            false
        ));
        assert!(!requires_earning_approval(
            CompOffEarningMode::DiscoverThenHrApprove,
            false,
            true
        ));
        assert!(!requires_earning_approval(
            CompOffEarningMode::DiscoverThenHrApprove,
            true,
            false
        ));
    }
}
