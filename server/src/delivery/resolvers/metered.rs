//! 応答の大きさを、組み立てながら数える（13-security.md「配信API」、`delivery.max_response_bytes`）。
//!
//! 組み立て終えてから測るだけでは、上限をはるかに超える応答でも、一度すべてメモリに作ることになる。
//! ここで数えるのは、JSON にしたときの大きさの**下限**（カンマ、数値の桁、エスケープなどは含めない）。上限に収まる応答を断らないため。
//! 正確な大きさは、組み立てた後に測る（`http::delivery`）。
//!
//! 一覧とオブジェクトは、中のフィールドを解決する前に、件数 × 選んだフィールドの数の分を数える。
//! 先に数えないと、上限を超えたことがわかるまでに、件数の掛け算の分の処理が始まってしまう。
//! 上限を超えたら、ロックやDBを待っている処理ごと実行を捨てる（[`ResponseMeter::watch`]）。
//!
//! 同じ名前で重ねて選んだものは、応答では1つにまとまるが、まとめるまではそれぞれメモリに作られる。そこで、重なりも含めた合計も
//! 別に数え、上限の [`MAX_BUILT_RATIO`] 倍までにする。
//!
//! 応答に出さないが読むもの（`readingTime` のための本文の変換結果など）は、ここでは数えない。

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_graphql::dynamic::{FieldFuture, FieldValue};
use async_graphql::{Context, QueryPathNode, QueryPathSegment, Value as GqlValue};
use tokio::sync::Notify;
use yomi_schema::delivery::resolve::FieldResolver;

use super::super::schema::RequestData;
use super::resolver;

/// `"名前":` の、名前のほかの文字。
const KEY_SYNTAX_BYTES: usize = 3;
/// どの値も、少なくともこの大きさになる。
const MIN_VALUE_BYTES: usize = 1;

/// 返した値の大きさを数えるリゾルバーにする。上限を超えた後に始まる分は、値を読まずに断る。
pub(super) fn metered(inner: FieldResolver) -> FieldResolver {
    resolver(move |ctx| {
        let Ok(request) = ctx.data::<Arc<RequestData>>() else {
            return inner(ctx);
        };
        let response = &request.response;
        if response.over_limit() {
            return FieldFuture::new(async { Err::<Option<FieldValue>, _>(too_large()) });
        }
        let field = ctx.ctx;
        let resolved = inner(ctx);
        FieldFuture::new(async move {
            let value = match resolved {
                FieldFuture::Value(value) => value,
                FieldFuture::Future(future) => future.await?,
            };
            if let Some(value) = &value {
                response.add(added_bytes(value, field, response));
            }
            if response.over_limit() {
                return Err(too_large());
            }
            Ok(value)
        })
    })
}

/// 応答そのものは返さず、`http::delivery` が `response_too_large` にする。
fn too_large() -> async_graphql::Error {
    async_graphql::Error::new("response is too large")
}

/// 同じ名前で重ねて選んだ分も含めて作ってよい大きさ（応答の上限の何倍か。2026-12-27、持ち主の判断）。
/// 重なった分は応答では1つにまとまるが、まとめるまではそれぞれメモリに作られる。
const MAX_BUILT_RATIO: usize = 4;

/// 組み立てている応答の大きさ。
pub struct ResponseMeter {
    limit: usize,
    /// 応答に出る分（重なりは1度だけ数える）。
    bytes: AtomicUsize,
    /// 作った分（重なりも毎回数える）。
    built: AtomicUsize,
    exceeded: Notify,
    /// 数え終えた位置。同じ位置を2度選ぶと（フラグメントなど）、応答では1つにまとまるので、1度だけ数える。
    places: Mutex<HashSet<u64>>,
}

impl ResponseMeter {
    /// `limit` は、応答の大きさの上限（バイト）。
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            bytes: AtomicUsize::default(),
            built: AtomicUsize::default(),
            exceeded: Notify::new(),
            places: Mutex::default(),
        }
    }

    /// 上限を超えたか。
    pub fn over_limit(&self) -> bool {
        self.bytes.load(Ordering::Relaxed) > self.limit
            || self.built.load(Ordering::Relaxed) > self.limit.saturating_mul(MAX_BUILT_RATIO)
    }

    /// クエリを実行する。応答の大きさが上限を超えたら、終わりを待たずに実行を捨てて `None` を返す。
    pub async fn watch<T>(&self, execution: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            () = self.exceeded.notified() => None,
            response = execution => (!self.over_limit()).then_some(response),
        }
    }

    fn add(&self, added: Added) {
        self.bytes.fetch_add(added.new, Ordering::Relaxed);
        self.built.fetch_add(added.built, Ordering::Relaxed);
        if self.over_limit() {
            self.exceeded.notify_one();
        }
    }

    /// この位置を数えるのが初めてか。
    fn first_at(&self, place: u64) -> bool {
        self.places
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(place)
    }
}

/// 応答の中の位置（ルートからの、応答での名前と、一覧の中の番号の並び）のハッシュ。
fn place_of(node: Option<&QueryPathNode<'_>>) -> u64 {
    let mut hasher = DefaultHasher::new();
    let mut next = node;
    while let Some(node) = next {
        match node.segment {
            QueryPathSegment::Index(index) => index.hash(&mut hasher),
            QueryPathSegment::Name(name) => name.hash(&mut hasher),
        }
        next = node.parent;
    }
    hasher.finish()
}

/// 値1つで増える大きさ。
#[derive(Clone, Copy, Default)]
struct Added {
    /// 応答に初めて出る分。
    new: usize,
    /// 重なりも含めた分。
    built: usize,
}

impl Added {
    fn times(self, count: usize) -> Self {
        Self {
            new: self.new.saturating_mul(count),
            built: self.built.saturating_mul(count),
        }
    }
}

/// この値で増える大きさ。[`MIN_VALUE_BYTES`] の分は、親が数えている。
fn added_bytes(value: &FieldValue<'_>, field: &Context<'_>, response: &ResponseMeter) -> Added {
    let place = || place_of(field.path_node.as_ref());
    if let Some(items) = value.as_list() {
        if items.is_empty() {
            return Added::default();
        }
        children_bytes(field, response, place()).times(items.len())
    } else if let Some(value) = value.as_value() {
        let built = json_bytes(value) - MIN_VALUE_BYTES;
        let new = if built > 0 && response.first_at(place()) {
            built
        } else {
            0
        };
        Added { new, built }
    } else {
        children_bytes(field, response, place())
    }
}

/// 選んだフィールドが、1件につき少なくとも占める大きさ。`place` は、選んだ元のフィールドの位置。
fn children_bytes(field: &Context<'_>, response: &ResponseMeter, place: u64) -> Added {
    let mut added = Added::default();
    for child in field.field().selection_set() {
        let name = child.alias().unwrap_or(child.name());
        let bytes = name.len() + KEY_SYNTAX_BYTES + MIN_VALUE_BYTES;
        added.built += bytes;
        let mut hasher = DefaultHasher::new();
        (place, name).hash(&mut hasher);
        if response.first_at(hasher.finish()) {
            added.new += bytes;
        }
    }
    added
}

/// JSON にしたときの大きさの下限。
fn json_bytes(value: &GqlValue) -> usize {
    match value {
        GqlValue::Null | GqlValue::Boolean(_) => 4,
        GqlValue::Number(_) => MIN_VALUE_BYTES,
        GqlValue::String(text) => text.len() + 2,
        GqlValue::Enum(name) => name.len() + 2,
        GqlValue::Binary(bytes) => bytes.len() + 2,
        GqlValue::List(items) => 2 + items.iter().map(json_bytes).sum::<usize>(),
        GqlValue::Object(fields) => {
            let field = |(name, value): (&async_graphql::Name, &GqlValue)| {
                name.len() + KEY_SYNTAX_BYTES + json_bytes(value)
            };
            2 + fields.iter().map(field).sum::<usize>()
        }
    }
}

#[cfg(test)]
mod tests {
    use async_graphql::dynamic::{Field, Object, Schema, TypeRef};

    use super::super::{list_of, text, value};
    use super::*;

    const ITEMS: usize = 1000;

    struct Item(String);

    struct Run {
        /// 応答の JSON（上限を超えて捨てたら `None`）。
        json: Option<String>,
        counted: usize,
        /// `name` と `slow` を読んだ回数。
        reads: usize,
    }

    /// 記事に見立てた `items` のスキーマで問い合わせる。`slow` は、DBの接続のように1つずつしか進まない。
    async fn run(query: &str, limit: usize) -> Run {
        let reads = Arc::new(AtomicUsize::default());
        let items = metered(resolver(|_| {
            let items = (0..ITEMS).map(|i| Item(format!("item {i}"))).collect();
            FieldFuture::new(async move { Ok(Some(list_of(items))) })
        }));
        let empty = metered(resolver(|_| {
            FieldFuture::new(async move { Ok(Some(list_of(Vec::<Item>::new()))) })
        }));
        let one = metered(resolver(|_| {
            FieldFuture::new(async move { Ok(Some(FieldValue::owned_any(Item("one".into())))) })
        }));
        let none = metered(resolver(|_| {
            FieldFuture::new(async move { Ok(None::<FieldValue>) })
        }));
        let counter = reads.clone();
        let name = metered(value::<Item, _>(move |item| {
            counter.fetch_add(1, Ordering::Relaxed);
            Some(text(&item.0))
        }));
        let (counter, connection) = (reads.clone(), Arc::new(tokio::sync::Mutex::new(())));
        let slow = metered(resolver(move |_| {
            let (counter, connection) = (counter.clone(), connection.clone());
            FieldFuture::new(async move {
                let _connection = connection.lock().await;
                tokio::task::yield_now().await;
                counter.fetch_add(1, Ordering::Relaxed);
                Ok(Some(text(&"x".repeat(100))))
            })
        }));
        let item = || TypeRef::named("Item");
        let query_type = Object::new("Query")
            .field(Field::new(
                "items",
                TypeRef::named_nn_list_nn("Item"),
                items,
            ))
            .field(Field::new(
                "empty",
                TypeRef::named_nn_list_nn("Item"),
                empty,
            ))
            .field(Field::new("one", item(), one))
            .field(Field::new("none", item(), none));
        let string = || TypeRef::named(TypeRef::STRING);
        let item_type = Object::new("Item")
            .field(Field::new("name", string(), name))
            .field(Field::new("slow", string(), slow));
        let schema = Schema::build("Query", None, None)
            .register(item_type)
            .register(query_type)
            .finish()
            .unwrap();
        let data = Arc::new(RequestData {
            tx: tokio::sync::Mutex::new(None),
            workspace_id: uuid::Uuid::nil(),
            media_base: String::new(),
            transform_widths: Vec::new(),
            preview: None,
            app: None,
            db: None,
            resolved: AtomicUsize::default(),
            max_resolved: usize::MAX,
            response: ResponseMeter::new(limit),
        });
        let request = async_graphql::Request::new(query).data(data.clone());
        let response = data.response.watch(schema.execute(request)).await;
        Run {
            json: response.map(|response| {
                assert!(response.errors.is_empty(), "{:?}", response.errors);
                serde_json::to_string(&response.data).unwrap()
            }),
            counted: data.response.bytes.load(Ordering::Relaxed),
            reads: reads.load(Ordering::Relaxed),
        }
    }

    /// 選び方（別名、同じ名前の重なり、フラグメント、`@skip`、`__typename`）によらず、実際の大きさを超えて数えない。
    #[tokio::test]
    async fn responses_are_never_counted_above_their_size() {
        for query in [
            "{ items { name } }",
            "{ a: items { x: name y: name name } b: items { __typename } }",
            "{ items { name name ... on Item { name z: name } ...F } } fragment F on Item { name f: __typename }",
            "{ items { name } items { name other: name } }",
            "{ items { name skipped: name @skip(if: true) kept: name @include(if: true) } }",
            "{ one { name } empty { name other: name } none { name other: name } }",
        ] {
            let out = run(query, usize::MAX).await;
            let (counted, actual) = (out.counted, out.json.unwrap().len());
            assert!(counted <= actual, "{query}: {counted} > {actual}");
            assert!(
                counted * 4 > actual,
                "{query}: {counted} is far below {actual}"
            );
        }
    }

    /// 件数と選んだフィールドの数だけで上限を超えるとわかれば、中のフィールドは1つも読まない。
    #[tokio::test]
    async fn oversized_lists_stop_before_reading_their_items() {
        let out = run("{ items { name other: name } }", 5000).await;
        assert_eq!((out.json, out.reads), (None, 0));
    }

    /// 同じ名前で重ねて選んだ分は、応答では1つにまとまるが、作る量には上限がある。
    #[tokio::test]
    async fn repeated_selections_are_limited() {
        let once = run("{ items { name } }", usize::MAX).await.counted;
        let query = |times: usize| format!("{{ {} }}", "items { name } ".repeat(times));
        // 少しの重なり（フラグメントなど）は、上限ちょうどの応答でも断らない
        let out = run(&query(MAX_BUILT_RATIO), once).await;
        assert!(out.json.is_some());
        // 重ねすぎたら止まる。残りは読まない
        let out = run(&query(100), once).await;
        assert_eq!(out.json, None);
        assert!(out.reads < ITEMS * (MAX_BUILT_RATIO + 1), "{}", out.reads);
    }

    /// 値の大きさで超えたら、そこで止まる。接続の順番を待っている分も、読まずに捨てる。
    #[tokio::test]
    async fn oversized_values_stop_the_execution() {
        for query in ["{ items { name } }", "{ items { slow } }"] {
            let out = run(query, 12_000).await;
            assert_eq!(out.json, None, "{query}");
            assert!(
                (1..ITEMS / 2).contains(&out.reads),
                "{query}: {}",
                out.reads
            );
        }
    }

    /// 数えた大きさは、実際の JSON の大きさを超えない（超えると、上限に収まる応答を断ってしまう）。
    #[test]
    fn the_estimate_never_exceeds_the_json() {
        let texts = ["", "a", "改行\n\"引用\"", "🗾\u{0}"];
        for text in texts {
            let value = serde_json::json!({
                "text": text, "list": [text, 1, -2.5, true, null], "empty": {}, "nested": {"a": [[], {}]},
            });
            let actual = value.to_string().len();
            let counted = json_bytes(&GqlValue::from_json(value).unwrap());
            assert!(counted <= actual, "{counted} > {actual}");
            assert!(counted * 2 > actual, "{counted} is far below {actual}");
        }
    }
}
