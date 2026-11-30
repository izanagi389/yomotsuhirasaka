//! テスト用のマニフェスト（このクレートと、サーバーのテストで使う）。

use crate::manifest::Manifest;

/// コンテンツタイプ `post` を持つ、テスト用の正しいマニフェスト。
pub fn sample() -> Manifest {
    serde_json::from_str(
        r#"{
          "locales": ["ja", "en"],
          "defaultLocale": "ja",
          "body": {
            "nodes": [
              {"name": "doc", "children": ["paragraph"]},
              {"name": "paragraph", "children": ["text"], "marks": true},
              {"name": "text"}
            ],
            "marks": [{"name": "bold"}, {"name": "link", "attrs": ["href"]}],
            "embedProviders": ["www.youtube.com"]
          },
          "contentTypes": [{
            "name": "post",
            "urlTemplate": "https://example.com/{locale}/blog/{slug}",
            "listLimit": 20,
            "devNote": "secret note",
            "fields": [
              {"name": "title", "type": "text", "required": true},
              {"name": "slug", "type": "slug", "required": true},
              {"name": "body", "type": "richtext"},
              {"name": "related", "type": "reference", "referenceTo": "post", "multiple": true, "devNote": "x"}
            ]
          }]
        }"#,
    )
    .expect("the sample manifest parses")
}
