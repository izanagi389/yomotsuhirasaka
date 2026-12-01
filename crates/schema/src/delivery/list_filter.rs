//! 配信APIの一覧の絞り込みと並べ替えの形（M5、2026-11-26、02-schema-and-delivery-api.md「フィールドの型」）。
//!
//! - 絞り込めるのは、コンテンツタイプの直下の選択肢・真偽値・参照（等しい・含む）と、数値・日付・日時（範囲）のフィールド。
//!   グループの中のフィールドは使えない。条件はすべてを満たすもの（AND）で、[`MAX_CONDITIONS`] 個まで（INV-FLD-04）。
//! - 並べ替えのキーは1つだけ（数値・日付・日時のフィールドか、公開日時）。
//! - 引数の読み取りと SQL はサーバー（`delivery::list_filter`）が持つ。ここは入力の型と、使えるフィールドの一覧だけ。

use std::collections::BTreeMap;

use async_graphql::dynamic::{Enum, EnumItem, InputObject, InputValue, TypeRef};

use crate::manifest::{ContentType, Field, FieldType};

/// 1回の一覧で使える絞り込みの条件の数の上限（INV-FLD-04）。
pub const MAX_CONDITIONS: usize = 5;

pub const WHERE_ARG: &str = "where";
pub const ORDER_BY_ARG: &str = "orderBy";
/// 並べ替えのキーにできる公開日時（テンプレートのフィールド名は英小文字・数字・`_` なので、ぶつからない）。
pub const PUBLISHED_AT_KEY: &str = "publishedAt";

const SORT_DIRECTION_TYPE: &str = "YomiSortDirection";
const ASC: &str = "ASC";
pub const DESC: &str = "DESC";

pub const EQ: &str = "eq";
pub const CONTAINS: &str = "contains";
pub const GTE: &str = "gte";
pub const LTE: &str = "lte";

/// 絞り込みの条件の種類（GraphQL の入力の型ごと）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterKind {
    Select,
    Selects,
    Boolean,
    Reference,
    References,
    Int,
    Float,
    Date,
    DateTime,
}

impl FilterKind {
    const ALL: [Self; 9] = [
        Self::Select,
        Self::Selects,
        Self::Boolean,
        Self::Reference,
        Self::References,
        Self::Int,
        Self::Float,
        Self::Date,
        Self::DateTime,
    ];

    fn of(f: &Field) -> Option<Self> {
        Some(match f.kind {
            FieldType::Select if f.multiple => Self::Selects,
            FieldType::Select => Self::Select,
            FieldType::Boolean => Self::Boolean,
            FieldType::Reference if f.multiple => Self::References,
            FieldType::Reference => Self::Reference,
            FieldType::Number if f.integer => Self::Int,
            FieldType::Number => Self::Float,
            FieldType::Date => Self::Date,
            FieldType::Datetime => Self::DateTime,
            _ => return None,
        })
    }

    fn type_name(self) -> &'static str {
        match self {
            Self::Select => "YomiSelectFilter",
            Self::Selects => "YomiMultiSelectFilter",
            Self::Boolean => "YomiBooleanFilter",
            Self::Reference => "YomiReferenceFilter",
            Self::References => "YomiMultiReferenceFilter",
            Self::Int => "YomiIntRange",
            Self::Float => "YomiFloatRange",
            Self::Date => "YomiDateRange",
            Self::DateTime => "YomiDateTimeRange",
        }
    }

    /// （演算子, GraphQL の型）の一覧。
    fn operators(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Select => &[(EQ, TypeRef::STRING)],
            Self::Selects => &[(CONTAINS, TypeRef::STRING)],
            Self::Boolean => &[(EQ, TypeRef::BOOLEAN)],
            Self::Reference => &[(EQ, TypeRef::ID)],
            Self::References => &[(CONTAINS, TypeRef::ID)],
            Self::Int => &[(GTE, TypeRef::INT), (LTE, TypeRef::INT)],
            Self::Float => &[(GTE, TypeRef::FLOAT), (LTE, TypeRef::FLOAT)],
            Self::Date | Self::DateTime => &[(GTE, TypeRef::STRING), (LTE, TypeRef::STRING)],
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Select | Self::Boolean => "Entries whose value is `eq`.",
            Self::Selects => "Entries whose values include `contains`.",
            Self::Reference => {
                "Entries that reference the translation group `eq`, while it has a published entry in the same locale."
            }
            Self::References => {
                "Entries whose references include the translation group `contains`, while it has a published entry in the same locale."
            }
            Self::Int | Self::Float => {
                "Entries whose value is within the range (both ends included)."
            }
            Self::Date => {
                "Entries whose date (YYYY-MM-DD) is within the range (both ends included)."
            }
            Self::DateTime => {
                "Entries whose date and time is within the range (both ends included; RFC 3339 with an offset)."
            }
        }
    }
}

/// 並べ替えのキーの値の比べ方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKind {
    /// 数値として比べる。
    Number,
    /// そろえた書式の文字列（日付・UTC の日時）として、バイト順で比べる。
    Text,
}

impl SortKind {
    fn of(f: &Field) -> Option<Self> {
        match f.kind {
            FieldType::Number => Some(Self::Number),
            FieldType::Date | FieldType::Datetime => Some(Self::Text),
            _ => None,
        }
    }
}

/// コンテンツタイプの一覧で使える絞り込みと並べ替え。
#[derive(Debug, Clone, Default)]
pub struct ListSpec {
    filters: BTreeMap<String, (FilterKind, Option<String>)>,
    sorts: BTreeMap<String, SortKind>,
}

impl ListSpec {
    pub fn of(ct: &ContentType) -> Self {
        let mut spec = Self::default();
        for f in &ct.fields {
            if let Some(kind) = FilterKind::of(f) {
                spec.filters
                    .insert(f.name.clone(), (kind, f.reference_to.clone()));
            }
            if let Some(kind) = SortKind::of(f) {
                spec.sorts.insert(f.name.clone(), kind);
            }
        }
        spec
    }

    /// 絞り込めるフィールドがあるか（ないコンテンツタイプには `where` の引数を置かない）。
    pub fn filterable(&self) -> bool {
        !self.filters.is_empty()
    }

    /// 絞り込めるフィールドなら、条件の種類と（参照なら）参照先のコンテンツタイプ。
    pub fn filter(&self, field: &str) -> Option<(FilterKind, Option<&str>)> {
        self.filters
            .get(field)
            .map(|(kind, target)| (*kind, target.as_deref()))
    }

    /// 並べ替えのキーにできるフィールドなら、その比べ方。
    pub fn sort(&self, field: &str) -> Option<SortKind> {
        self.sorts.get(field).copied()
    }

    /// `<型>Where` の入力の型。
    pub fn where_type(&self, name: &str) -> InputObject {
        self.filters.iter().fold(
            InputObject::new(name).description(format!(
                "Conditions on the published version. All must hold; at most {MAX_CONDITIONS}."
            )),
            |o, (field, (kind, _))| {
                o.field(InputValue::new(field, TypeRef::named(kind.type_name())))
            },
        )
    }

    /// `<型>OrderBy` の入力の型。
    pub fn order_by_type(&self, name: &str) -> InputObject {
        self.sorts.keys().fold(
            InputObject::new(name)
                .description("One sort key. Entries without a value come last.")
                .field(InputValue::new(
                    PUBLISHED_AT_KEY,
                    TypeRef::named(SORT_DIRECTION_TYPE),
                )),
            |o, field| o.field(InputValue::new(field, TypeRef::named(SORT_DIRECTION_TYPE))),
        )
    }
}

/// CMSが決める入力の型（絞り込みの条件の型と、並べ替えの向き）。スキーマに1回だけ登録する。
pub fn shared_types() -> (Vec<InputObject>, Enum) {
    let inputs = FilterKind::ALL
        .into_iter()
        .map(|kind| {
            kind.operators().iter().fold(
                InputObject::new(kind.type_name()).description(kind.description()),
                |o, (op, ty)| o.field(InputValue::new(*op, TypeRef::named(*ty))),
            )
        })
        .collect();
    let direction = Enum::new(SORT_DIRECTION_TYPE)
        .item(EnumItem::new(ASC))
        .item(EnumItem::new(DESC));
    (inputs, direction)
}
