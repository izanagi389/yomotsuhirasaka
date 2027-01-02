//! 配信API（GraphQL）。02-schema-and-delivery-api.md「配信API」、13-security.md「GraphQL」。

pub mod ai;
mod ai_groups;
pub mod data;
mod list_filter;
pub mod needs;
pub use yomi_schema::names;
pub mod queries;
mod resolvers;
pub mod schema;
pub mod sitemap;
pub mod validate;

/// 一覧の `offset` の上限（配信APIと MCP）。
pub const MAX_OFFSET: i64 = 100_000;
