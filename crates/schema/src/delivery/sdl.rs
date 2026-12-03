//! SDL の書き出しの補助（[`super::sdl`]）。ルートからたどれる型を、組み立てた SDL から求める。
//!
//! サーバーの配信APIのイントロスペクション（async-graphql）は、ルートからたどれる型だけを返す。たどり方を同じにする
//! （フィールドの型と引数の型、入力の型のフィールド、ユニオンの型、インターフェースとそれを実装する型）。

use std::collections::{HashMap, HashSet};

use async_graphql::Positioned;
use async_graphql::dynamic::{SchemaError, Type};
use async_graphql::parser::parse_schema;
use async_graphql::parser::types::{
    BaseType, FieldDefinition, InputValueDefinition, Type as FieldType, TypeKind,
    TypeSystemDefinition,
};

use super::QueryLimits;

/// SDL には出ない値（深さと複雑さの上限は、実行するクエリにだけ効く）。
pub(super) const LIMITS: QueryLimits = QueryLimits {
    depth: 1,
    complexity: 1,
};

/// 登録する型の名前。
pub(super) fn type_name(ty: &Type) -> &str {
    match ty {
        Type::Scalar(t) => t.type_name(),
        Type::Object(t) => t.type_name(),
        Type::InputObject(t) => t.type_name(),
        Type::Enum(t) => t.type_name(),
        Type::Interface(t) => t.type_name(),
        Type::Union(t) => t.type_name(),
        Type::Subscription(t) => t.type_name(),
        Type::Upload => "Upload",
    }
}

/// SDL の中で、`roots` からたどれる型の名前。
pub(super) fn reachable(sdl: &str, roots: &[&str]) -> Result<HashSet<String>, SchemaError> {
    let doc = parse_schema(sdl).map_err(|e| SchemaError(format!("the SDL cannot be read: {e}")))?;
    let mut edges: HashMap<String, Vec<String>> = HashMap::new();
    for def in doc.definitions {
        let TypeSystemDefinition::Type(def) = def else {
            continue;
        };
        let def = def.node;
        let name = def.name.node.to_string();
        let refs = match def.kind {
            TypeKind::Object(o) => {
                // インターフェースからは、それを実装する型もたどれる
                // 型からは、それが実装するインターフェースもたどれる
                let mut refs = field_refs(&o.fields);
                for i in &o.implements {
                    edges
                        .entry(i.node.to_string())
                        .or_default()
                        .push(name.clone());
                    refs.push(i.node.to_string());
                }
                refs
            }
            TypeKind::Interface(i) => field_refs(&i.fields),
            TypeKind::Union(u) => u.members.iter().map(|m| m.node.to_string()).collect(),
            TypeKind::InputObject(o) => input_refs(&o.fields),
            TypeKind::Scalar | TypeKind::Enum(_) => Vec::new(),
        };
        edges.entry(name).or_default().extend(refs);
    }
    let mut seen = HashSet::new();
    let mut stack: Vec<String> = roots.iter().map(|r| (*r).to_string()).collect();
    while let Some(name) = stack.pop() {
        if let Some(next) = edges.get(&name) {
            stack.extend(next.iter().filter(|n| !seen.contains(*n)).cloned());
        }
        seen.insert(name);
    }
    Ok(seen)
}

fn field_refs(fields: &[Positioned<FieldDefinition>]) -> Vec<String> {
    fields
        .iter()
        .flat_map(|f| {
            std::iter::once(named(&f.node.ty.node))
                .chain(f.node.arguments.iter().map(|a| named(&a.node.ty.node)))
        })
        .collect()
}

fn input_refs(fields: &[Positioned<InputValueDefinition>]) -> Vec<String> {
    fields.iter().map(|f| named(&f.node.ty.node)).collect()
}

/// リストや非 null を外した型の名前。
fn named(ty: &FieldType) -> String {
    match &ty.base {
        BaseType::Named(name) => name.to_string(),
        BaseType::List(inner) => named(inner),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_follows_fields_arguments_inputs_unions_and_interfaces() {
        let sdl = r"
            type Query { a(where: AWhere): [A!]! node: Node u: U }
            input AWhere { f: AFilter }
            input AFilter { eq: String }
            type A { b: B }
            type B { x: Int }
            interface Node { id: ID! }
            type Impl implements Node { id: ID! c: C }
            type C { y: Int other: Other }
            type Other implements Named { name: String }
            interface Named { name: String }
            union U = D
            type D { z: Int }
            type Unused { e: E }
            type E { w: Int }
            input UnusedInput { v: Int }
        ";
        let mut got: Vec<String> = reachable(sdl, &["Query"])
            .expect("sdl")
            .into_iter()
            .collect();
        got.sort();
        let want = [
            "A", "AFilter", "AWhere", "B", "C", "D", "ID", "Impl", "Int", "Named", "Node", "Other",
            "Query", "String", "U",
        ];
        assert_eq!(got, want);
    }
}
