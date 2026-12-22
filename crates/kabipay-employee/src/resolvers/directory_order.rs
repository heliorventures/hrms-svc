use crate::entities::d0007_employee_core::employee;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::NaiveDate;
use kabipay_common::{KabiPayError, KabiPayResult};
use sea_orm::{ColumnTrait, Condition, Order, QueryFilter, QueryOrder, Select};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(
    async_graphql::Enum, Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize, Default,
)]
pub enum EmployeeDirectorySort {
    #[default]
    DojAsc,
    DojDesc,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryCursor {
    pub version: u8,
    pub sort: EmployeeDirectorySort,
    pub date: Option<NaiveDate>,
    pub code: String,
    pub id: Uuid,
}
impl DirectoryCursor {
    pub fn encode(&self) -> KabiPayResult<String> {
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }
    pub fn decode(raw: &str, sort: EmployeeDirectorySort) -> KabiPayResult<Self> {
        let fail = || {
            KabiPayError::Validation(
                "directory cursor is incompatible; restart this sort from the first page".into(),
            )
        };
        let cursor: Self =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(raw).map_err(|_| fail())?)
                .map_err(|_| fail())?;
        if cursor.version != 1
            || cursor.sort != sort
            || cursor.code.is_empty()
            || cursor.code.len() > 50
        {
            return Err(fail());
        }
        Ok(cursor)
    }
    pub fn after_condition(&self) -> Condition {
        let tie = Condition::any()
            .add(employee::Column::EmployeeCode.gt(self.code.clone()))
            .add(
                Condition::all()
                    .add(employee::Column::EmployeeCode.eq(self.code.clone()))
                    .add(employee::Column::Id.gt(self.id)),
            );
        match self.date {
            None => Condition::all()
                .add(employee::Column::DateOfJoining.is_null())
                .add(tie),
            Some(date) => {
                let next_date = match self.sort {
                    EmployeeDirectorySort::DojAsc => employee::Column::DateOfJoining.gt(date),
                    EmployeeDirectorySort::DojDesc => employee::Column::DateOfJoining.lt(date),
                };
                Condition::any()
                    .add(employee::Column::DateOfJoining.is_null())
                    .add(next_date)
                    .add(
                        Condition::all()
                            .add(employee::Column::DateOfJoining.eq(date))
                            .add(tie),
                    )
            }
        }
    }
}
impl EmployeeDirectorySort {
    pub fn order(self) -> Order {
        match self {
            Self::DojAsc => Order::Asc,
            Self::DojDesc => Order::Desc,
        }
    }
}

pub fn ordered_query(
    query: Select<employee::Entity>,
    sort: EmployeeDirectorySort,
    cursor: Option<&DirectoryCursor>,
) -> Select<employee::Entity> {
    let query = if let Some(cursor) = cursor {
        query.filter(cursor.after_condition())
    } else {
        query
    };
    query
        .order_by_with_nulls(
            employee::Column::DateOfJoining,
            sort.order(),
            sea_orm::sea_query::NullOrdering::Last,
        )
        .order_by_asc(employee::Column::EmployeeCode)
        .order_by_asc(employee::Column::Id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_order_cursor_binds_version_direction_and_nullable_date() {
        let cursor = DirectoryCursor {
            version: 1,
            sort: EmployeeDirectorySort::DojAsc,
            date: None,
            code: "EMP01".into(),
            id: uuid::Uuid::nil(),
        };
        let encoded = cursor.encode().unwrap();
        assert_eq!(
            DirectoryCursor::decode(&encoded, EmployeeDirectorySort::DojAsc)
                .unwrap()
                .date,
            None
        );
        assert!(DirectoryCursor::decode(&encoded, EmployeeDirectorySort::DojDesc).is_err());
        assert!(DirectoryCursor::decode(
            "eyJlbXBsb3llZV9jb2RlIjoiRU1QMDEifQ",
            EmployeeDirectorySort::DojAsc
        )
        .is_err());
    }

    #[test]
    fn directory_order_null_cursor_never_returns_dated_rows() {
        use sea_orm::{DbBackend, EntityTrait, QueryFilter, QueryTrait};
        let cursor = DirectoryCursor {
            version: 1,
            sort: EmployeeDirectorySort::DojDesc,
            date: None,
            code: "EMP01".into(),
            id: uuid::Uuid::nil(),
        };
        let sql = employee::Entity::find()
            .filter(cursor.after_condition())
            .build(DbBackend::Postgres)
            .to_string();
        assert!(sql.contains("date_of_joining\" IS NULL"));
        assert!(sql.contains("employee_code\" >"));
    }
}
