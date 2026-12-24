//! 開発者向け手順書の「CMS が決める値の型」の表が、スキーマの形と食い違っていないかを確かめる。
//!
//! CMS が決める型（名前が `Yomi` で始まる object と enum）は、すべて手順書のどこかに `` ### `型名` `` の節と表を持つ。
//! 表の1列目はフィールドの名前（enum なら値）、object なら2列目は GraphQL の型。内容の欄は確かめない。
//! 日本語版と英語版の手順書を、それぞれ同じように確かめる。

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::{NoResolvers, QueryLimits, build};
use crate::testing::sample;

/// 開発者向けの手順書のフォルダ（リポジトリの根からの位置）。日本語版と英語版。
const MANUALS: [&str; 2] = ["docs/manual/developer", "docs/manual/en/developer"];

/// 値の型の表を置くページ。
const PAGES: [&str; 2] = ["delivery-api.md", "answer-api.md"];

/// 型の名前 → フィールドの（名前, 型）。enum の値は型を空にする。
type Shapes = BTreeMap<String, Vec<(String, String)>>;

/// SDL から、`Yomi` で始まる object と enum のフィールドを読む。
fn from_sdl(sdl: &str) -> Shapes {
    let mut out = Shapes::new();
    let mut current: Option<String> = None;
    let mut in_description = false;
    for line in sdl.lines() {
        let t = line.trim();
        if t.starts_with("\"\"\"") {
            // 1行で閉じる説明（"""…"""）は、その行だけを飛ばす
            if !(t.len() > 6 && t.ends_with("\"\"\"")) {
                in_description = !in_description;
            }
            continue;
        }
        if in_description {
            continue;
        }
        if let Some(name) = ["type ", "enum "]
            .iter()
            .find_map(|k| t.strip_prefix(k))
            .and_then(|rest| rest.split_whitespace().next())
            .filter(|n| n.starts_with("Yomi"))
        {
            out.insert(name.to_owned(), Vec::new());
            current = Some(name.to_owned());
            continue;
        }
        if t == "}" {
            current = None;
            continue;
        }
        let Some(name) = &current else { continue };
        // 引数のあるフィールド（`url(width: Int): String!`）は、閉じ括弧の後ろを型にする。引数は表で確かめない
        let (field, ty) = match t.split_once('(') {
            Some((f, rest)) => (f, rest.split_once("):").map_or("", |(_, ty)| ty.trim())),
            None => match t.split_once(':') {
                Some((f, ty)) => (f, ty.trim()),
                None => (t, ""),
            },
        };
        if field.is_empty() {
            continue;
        }
        out.get_mut(name)
            .expect("current type")
            .push((field.trim().to_owned(), ty.to_owned()));
    }
    out
}

/// 手順書の `` ### `型名` `` の節の表を読む。
fn from_manual(text: &str) -> Shapes {
    let mut out = Shapes::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if line.starts_with('#') {
            current = line
                .strip_prefix("### `")
                .and_then(|r| r.strip_suffix('`'))
                .filter(|n| n.starts_with("Yomi"))
                .map(str::to_owned);
            if let Some(name) = &current {
                assert!(
                    out.insert(name.clone(), Vec::new()).is_none(),
                    "`{name}` is documented twice"
                );
            }
            continue;
        }
        let Some(name) = &current else { continue };
        let Some(row) = line.strip_prefix("| `") else {
            continue;
        };
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        let field = cells[0].trim_end_matches('`');
        let ty = cells
            .get(1)
            .and_then(|c| c.strip_prefix('`'))
            .and_then(|c| c.strip_suffix('`'))
            .unwrap_or_default();
        out.get_mut(name)
            .expect("current type")
            .push((field.to_owned(), ty.to_owned()));
    }
    out
}

fn sorted(mut v: Vec<(String, String)>) -> Vec<(String, String)> {
    v.sort();
    v
}

#[test]
fn the_manual_tables_match_the_cms_types() {
    let limits = QueryLimits {
        depth: 10,
        complexity: 1000,
    };
    let sdl = build(&sample(), &NoResolvers, true, limits)
        .expect("schema builds")
        .sdl();
    let schema = from_sdl(&sdl);
    assert!(schema.contains_key("YomiImage"), "SDL was not read");

    for folder in MANUALS {
        assert_manual_matches(folder, &schema);
    }
}

/// 1つの言語の手順書の表が、スキーマの型と過不足なく一致することを確かめる。
fn assert_manual_matches(folder: &str, schema: &Shapes) {
    let folder_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(folder);
    let mut manual = Shapes::new();
    for page in PAGES {
        let text = std::fs::read_to_string(folder_path.join(page)).expect("manual page");
        for (name, fields) in from_manual(&text) {
            assert!(
                manual.insert(name.clone(), fields).is_none(),
                "{folder}: `{name}` is documented twice"
            );
        }
    }

    for (name, fields) in schema {
        let Some(documented) = manual.get(name) else {
            panic!("{folder}: `{name}` has no table in {PAGES:?}");
        };
        assert_eq!(
            sorted(documented.clone()),
            sorted(fields.clone()),
            "{folder}: the table of `{name}` does not match the schema"
        );
    }
    for name in manual.keys() {
        assert!(
            schema.contains_key(name),
            "{folder}: `{name}` is documented but not in the schema"
        );
    }
}
