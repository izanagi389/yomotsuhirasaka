//! 循環しない参照（M5、02-schema-and-delivery-api.md「循環しない参照」、INV-SCH-11）。
//!
//! `acyclic` を付けた参照（自分のコンテンツタイプを指す単数の参照。docs の親ページ）では、公開中の記事の親をたどって
//! 自分に戻らず、親の数は [`MAX_PARENTS`] 以下に保つ。
//!
//! - たどるのは、配信で参照を解決するときと同じく、同じロケールの公開中の記事だけ。非公開・削除済みの親で止まる。
//! - 深さは、公開する記事の親の数と、その記事の下にある公開中の子孫の最も深い階層を合わせて数える
//!   （途中のページを別の親の下に移したとき、その下のページが深くなりすぎるのを見逃さないため）。
//! - 判定は、公開中の親子の関係を読み込んでから、DBに触れない関数で行う（公開とデプロイで同じ判定を使うため）。

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db::Ident;
use crate::schema::manifest::ContentType;

/// 親の数の上限（固定。設定では変えない）。
pub const MAX_PARENTS: usize = 10;

/// 公開すると約束を破る理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// 親をたどると自分に戻る。
    Cycle,
    /// 親の数が [`MAX_PARENTS`] を超える（子孫を含む）。
    TooDeep,
}

impl Problem {
    /// APIのエラーコードと、予約公開の失敗の理由。
    pub fn code(self) -> &'static str {
        match self {
            Self::Cycle => "reference_cycle",
            Self::TooDeep => "reference_too_deep",
        }
    }

    /// 公開の前の確認や、APIのエラーに出す説明。
    pub fn describe(self) -> String {
        match self {
            Self::Cycle => "following the parents leads back to this entry".to_owned(),
            Self::TooDeep => {
                format!(
                    "this entry or an entry under it would have more than {MAX_PARENTS} parents"
                )
            }
        }
    }
}

/// 1つのロケールの、公開中の記事の親子の関係。記事は翻訳グループのIDで指す（同じロケールの記事は1つだけ）。
#[derive(Debug, Default)]
pub struct Tree {
    /// 公開中の記事 → 親。
    parents: HashMap<Uuid, Option<Uuid>>,
    /// 公開中の記事の、翻訳グループ → 記事のID（デプロイで、破る記事を示すため）。
    entries: HashMap<Uuid, Uuid>,
    /// 親 → 公開中の子。
    children: HashMap<Uuid, Vec<Uuid>>,
}

impl Tree {
    fn insert(&mut self, entry: Uuid, group: Uuid, parent: Option<Uuid>) {
        self.parents.insert(group, parent);
        self.entries.insert(group, entry);
        if let Some(p) = parent {
            self.children.entry(p).or_default().push(group);
        }
    }

    /// 記事の親を `parent` にした版を公開してよいか。公開中の版の親は、新しい版の親に置き換えて考える。
    pub fn check(&self, group: Uuid, parent: Option<Uuid>) -> Result<(), Problem> {
        let parents = self.count_parents(group, parent)?;
        if parents + self.descendant_depth(group, MAX_PARENTS - parents) > MAX_PARENTS {
            return Err(Problem::TooDeep);
        }
        Ok(())
    }

    /// 親の数。自分に戻れば [`Problem::Cycle`]、上限を超えれば [`Problem::TooDeep`]。
    fn count_parents(&self, group: Uuid, parent: Option<Uuid>) -> Result<usize, Problem> {
        let mut count = 0;
        let mut next = parent;
        while let Some(g) = next {
            if g == group {
                return Err(Problem::Cycle);
            }
            let Some(&up) = self.parents.get(&g) else {
                break;
            };
            count += 1;
            // 自分を通らない循環が既にあっても、上限で止まる
            if count > MAX_PARENTS {
                return Err(Problem::TooDeep);
            }
            next = up;
        }
        Ok(count)
    }

    /// 公開中の記事のうち、約束を破っているもの（記事のID）。すべての記事を見るので、子孫は数えずに、
    /// それぞれの記事の親の数だけを確かめれば足りる。
    pub fn violating(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.parents
            .iter()
            .filter(|&(&group, &parent)| self.count_parents(group, parent).is_err())
            .filter_map(|(group, _)| self.entries.get(group).copied())
    }

    /// 公開中の子孫の最も深い階層。`limit` を超えたところで数えるのをやめる（`limit + 1` を返す）。
    fn descendant_depth(&self, group: Uuid, limit: usize) -> usize {
        let mut seen = HashSet::from([group]);
        let mut level = vec![group];
        let mut depth = 0;
        while depth <= limit {
            level = level
                .iter()
                .flat_map(|g| self.children.get(g).into_iter().flatten())
                .filter(|c| seen.insert(**c))
                .copied()
                .collect();
            if level.is_empty() {
                break;
            }
            depth += 1;
        }
        depth
    }
}

/// DBから文字列で読んだ親（翻訳グループのID）。なければ、または正しいIDでなければ None。
pub fn parse_parent(text: Option<&str>) -> Option<Uuid> {
    text.and_then(|s| Uuid::parse_str(s).ok())
}

/// 公開中の記事の親子の関係を、ロケールごとに読む。`locale` を渡せば、そのロケールだけ。
/// `schema` を渡せばテーブルをそのスキーマで修飾する（移行の接続。普段の接続は `search_path` で決まる）。
pub async fn load(
    conn: &mut PgConnection,
    schema: Option<&Ident>,
    content_type: &str,
    field: &str,
    locale: Option<&str>,
) -> Result<HashMap<String, Tree>> {
    let prefix = schema.map(|s| format!("{s}.")).unwrap_or_default();
    let rows: Vec<(Uuid, String, Uuid, Option<String>)> = sqlx::query_as(crate::sql!(
        "SELECT e.id, e.locale, e.translation_group_id, v.fields ->> $2
         FROM {prefix}entries e JOIN {prefix}versions v ON v.id = e.published_version_id
         WHERE e.deleted_at IS NULL AND v.fields IS NOT NULL AND e.content_type = $1
           AND ($3::text IS NULL OR e.locale = $3)"
    ))
    .bind(content_type)
    .bind(field)
    .bind(locale)
    .fetch_all(&mut *conn)
    .await?;
    let mut trees: HashMap<String, Tree> = HashMap::new();
    for (entry, locale, group, parent) in rows {
        let parent = parse_parent(parent.as_deref());
        trees
            .entry(locale)
            .or_default()
            .insert(entry, group, parent);
    }
    Ok(trees)
}

/// 記事の新しい版（`fields`）を公開してよいか。普段の接続（ワークスペースのロールのトランザクション）の中で呼ぶ。
pub async fn check(
    conn: &mut PgConnection,
    ct: &ContentType,
    group: Uuid,
    locale: &str,
    fields: &Map<String, Value>,
) -> Result<Result<(), Problem>> {
    // `acyclic` のフィールドは、ほとんどのタイプで0、docs の page で1つ
    if !ct.fields.iter().any(|f| f.acyclic) {
        return Ok(Ok(()));
    }
    // 同じタイプの2つの記事を同時に公開して、互いを親にすると、どちらも相手の古い版を見て通ってしまう。
    // タイプごとに、トランザクションの終わりまで順番に確かめる（ロックの後に読むので、先の公開の結果が見える）
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('yomi:acyclic:' || current_schema() || ':' || $1, 0))",
    )
    .bind(&ct.name)
    .execute(&mut *conn)
    .await?;
    for f in ct.fields.iter().filter(|f| f.acyclic) {
        let tree = load(conn, None, &ct.name, &f.name, Some(locale))
            .await?
            .remove(locale)
            .unwrap_or_default();
        let parent = parse_parent(fields.get(&f.name).and_then(Value::as_str));
        if let Err(p) = tree.check(group, parent) {
            return Ok(Err(p));
        }
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 根から順に親子をつないだ、公開中の記事。
    fn chain(tree: &mut Tree, root: Option<Uuid>, count: usize) -> Vec<Uuid> {
        let mut out: Vec<Uuid> = Vec::new();
        for _ in 0..count {
            let group = Uuid::new_v4();
            tree.insert(Uuid::new_v4(), group, out.last().copied().or(root));
            out.push(group);
        }
        out
    }

    #[test]
    fn a_parent_that_leads_back_is_a_cycle() {
        let mut tree = Tree::default();
        let c = chain(&mut tree, None, 3);
        assert_eq!(tree.check(c[0], Some(c[0])), Err(Problem::Cycle));
        assert_eq!(tree.check(c[0], Some(c[2])), Err(Problem::Cycle));
        // まだ公開していない記事が自分を指すときも
        let new = Uuid::new_v4();
        assert_eq!(tree.check(new, Some(new)), Err(Problem::Cycle));
        assert_eq!(tree.check(c[2], Some(c[1])), Ok(()));
    }

    #[test]
    fn at_most_ten_parents() {
        let mut tree = Tree::default();
        let c = chain(&mut tree, None, MAX_PARENTS + 1);
        let new = Uuid::new_v4();
        assert_eq!(tree.check(new, Some(c[MAX_PARENTS - 1])), Ok(()));
        assert_eq!(tree.check(new, Some(c[MAX_PARENTS])), Err(Problem::TooDeep));
    }

    #[test]
    fn descendants_count_toward_the_depth() {
        let mut tree = Tree::default();
        let moved = chain(&mut tree, None, 6);
        let host = chain(&mut tree, None, 6);
        // moved[5] の親の数は 6 + 5 = 11
        assert_eq!(tree.check(moved[0], Some(host[5])), Err(Problem::TooDeep));
        assert_eq!(tree.check(moved[0], Some(host[4])), Ok(()));
    }

    #[test]
    fn an_unpublished_parent_ends_the_walk() {
        let mut tree = Tree::default();
        let c = chain(&mut tree, Some(Uuid::new_v4()), MAX_PARENTS);
        let new = Uuid::new_v4();
        assert_eq!(tree.check(new, Some(c[MAX_PARENTS - 1])), Ok(()));
    }

    #[test]
    fn an_existing_cycle_elsewhere_stops_the_walk() {
        let mut tree = Tree::default();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        tree.insert(a, a, Some(b));
        tree.insert(b, b, Some(a));
        let new = Uuid::new_v4();
        assert_eq!(tree.check(new, Some(a)), Err(Problem::TooDeep));
        // 循環の中の記事を見るときは、自分に戻る
        assert_eq!(tree.check(a, Some(b)), Err(Problem::Cycle));
        let mut found: Vec<Uuid> = tree.violating().collect();
        found.sort();
        let mut expected = vec![a, b];
        expected.sort();
        assert_eq!(found, expected);
    }

    #[test]
    fn violating_lists_entries_over_the_depth() {
        let mut tree = Tree::default();
        chain(&mut tree, None, MAX_PARENTS + 1);
        assert_eq!(tree.violating().count(), 0);
        let mut deep = Tree::default();
        let last = chain(&mut deep, None, MAX_PARENTS + 2)[MAX_PARENTS + 1];
        // 親の数が11の記事だけ
        assert_eq!(deep.violating().collect::<Vec<_>>(), [deep.entries[&last]]);
    }
}
