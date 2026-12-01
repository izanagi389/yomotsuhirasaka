//! 配信APIの説明に書く上限。サーバーはこの値で件数を切り詰める（説明と実際の上限を1か所で決める）。

/// サイト内検索の件数の上限（08-search-and-related.md）。
pub const SEARCH_MAX_FIRST: i64 = 50;
/// 関連記事の件数の既定と上限（08-search-and-related.md）。
pub const RELATED_DEFAULT_FIRST: i64 = 5;
pub const RELATED_MAX_FIRST: i64 = 10;
