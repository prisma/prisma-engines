use quaint::{
    prelude::{ConnectionInfo, ExternalConnectionInfo, SqlFamily},
    visitor::Postgres,
};
use query_core::{QueryDocument, QueryGraphBuilder};
use query_structure::psl;
use request_handlers::{JsonBody, JsonSingleQuery, RequestBody};
use serde_json::{Value, json};
use sql_query_builder::{Context, SqlQueryBuilder};
use std::sync::Arc;

fn compile(query: Value) -> Value {
    compile_with_schema(include_str!("data/schema.prisma"), query)
}

fn compile_with_schema(schema: &str, query: Value) -> Value {
    let schema = psl::validate_without_extensions(schema.into());
    assert!(!schema.diagnostics.has_errors(), "{:?}", schema.diagnostics);
    let query_schema = Arc::new(query_core::schema::build(Arc::new(schema), true));

    let connection_info = ConnectionInfo::External(ExternalConnectionInfo::new(
        SqlFamily::Postgres,
        Some("public".to_owned()),
        None,
        true,
    ));

    let query: JsonSingleQuery = serde_json::from_value(query).unwrap();
    let doc = RequestBody::Json(JsonBody::Single(query))
        .into_doc(&query_schema)
        .unwrap();
    let QueryDocument::Single(query) = doc else {
        panic!("expected single query");
    };
    let graph = QueryGraphBuilder::new(&query_schema).build(query).unwrap();

    let ctx = Context::new(&connection_info, None);
    let builder = SqlQueryBuilder::<Postgres<'_>>::new(ctx);
    let expr = query_compiler::translate(graph, &builder).unwrap();
    serde_json::to_value(expr).unwrap()
}

fn chunkable_flags(value: &Value, flags: &mut Vec<bool>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                match (key.as_str(), value) {
                    ("chunkable", Value::Bool(flag)) => flags.push(*flag),
                    _ => chunkable_flags(value, flags),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| chunkable_flags(item, flags)),
        _ => {}
    }
}

fn flags(model: &str, action: &str, filter: Value) -> Vec<bool> {
    flags_with(model, action, filter, json!({}))
}

fn flags_with(model: &str, action: &str, filter: Value, extra_arguments: Value) -> Vec<bool> {
    let list = json!({ "$type": "Param", "value": { "name": "ids", "type": "List", "inner": { "type": "Int" } } });
    let filter = serde_json::to_string(&filter)
        .unwrap()
        .replace("\"$LIST\"", &list.to_string());
    let filter: Value = serde_json::from_str(&filter).unwrap();

    let mut arguments = json!({ "where": filter });
    if action == "updateMany" {
        arguments["data"] = json!({ "title": "new" });
    }
    for (key, value) in extra_arguments.as_object().unwrap() {
        arguments[key] = value.clone();
    }
    let compiled = compile(json!({
        "modelName": model,
        "action": action,
        "query": { "arguments": arguments, "selection": { "$scalars": true } },
    }));

    let mut flags = Vec::new();
    chunkable_flags(&compiled, &mut flags);
    flags
}

#[test]
fn in_list_is_chunkable() {
    let flags = flags("Post", "deleteMany", json!({ "id": { "in": "$LIST" } }));
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| *f), "{flags:?}");
}

#[test]
fn not_in_list_is_not_chunkable() {
    for action in ["findMany", "deleteMany", "updateMany"] {
        let flags = flags("Post", action, json!({ "NOT": { "id": { "in": "$LIST" } } }));
        assert!(!flags.is_empty(), "{action}");
        assert!(flags.iter().all(|f| !*f), "{action}: {flags:?}");
    }
}

#[test]
fn nested_not_in_list_is_not_chunkable() {
    let filter = json!({ "OR": [{ "title": "a" }, { "NOT": [{ "id": { "in": "$LIST" } }] }] });
    let flags = flags("Post", "deleteMany", filter);
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| !*f), "{flags:?}");
}

#[test]
fn none_and_every_relation_filters_are_not_chunkable() {
    for relation in ["none", "every"] {
        let filter = json!({ "posts": { relation: { "id": { "in": "$LIST" } } } });
        let flags = flags("User", "findMany", filter);
        assert!(!flags.is_empty(), "{relation}");
        assert!(flags.iter().all(|f| !*f), "{relation}: {flags:?}");
    }
}

#[test]
fn some_relation_filter_with_in_list_is_not_chunkable() {
    for action in ["findMany", "deleteMany", "updateMany"] {
        let data = if action == "updateMany" {
            json!({ "data": { "email": "new" } })
        } else {
            json!({})
        };
        let flags = flags_with(
            "User",
            action,
            json!({ "posts": { "some": { "id": { "in": "$LIST" } } } }),
            data,
        );
        assert!(!flags.is_empty(), "{action}");
        assert!(flags.iter().all(|f| !*f), "{action}: {flags:?}");
    }
}

#[test]
fn some_relation_filter_without_in_list_stays_chunkable() {
    let filter = json!({ "id": { "in": "$LIST" }, "posts": { "some": { "title": "a" } } });
    let flags = flags("User", "deleteMany", filter);
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| *f), "{flags:?}");
}

#[test]
fn or_with_in_list_branch_is_not_chunkable() {
    for action in ["findMany", "deleteMany", "updateMany"] {
        let filter = json!({ "OR": [{ "id": { "in": "$LIST" } }, { "title": "a" }] });
        let flags = flags("Post", action, filter);
        assert!(!flags.is_empty(), "{action}");
        assert!(flags.iter().all(|f| !*f), "{action}: {flags:?}");
    }
}

#[test]
fn or_without_in_list_stays_chunkable() {
    let filter = json!({ "id": { "in": "$LIST" }, "OR": [{ "title": "a" }, { "title": "b" }] });
    let flags = flags("Post", "deleteMany", filter);
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| *f), "{flags:?}");
}

#[test]
fn or_with_field_ref_in_stays_chunkable() {
    let schema = r#"
        datasource db {
          provider = "postgresql"
        }

        model Score {
          id     Int   @id
          value  Int
          values Int[]
        }
    "#;
    let list = json!({ "$type": "Param", "value": { "name": "ids", "type": "List", "inner": { "type": "Int" } } });
    let field_ref = json!({ "$type": "FieldRef", "value": { "_ref": "values", "_container": "Score" } });
    let compiled = compile_with_schema(
        schema,
        json!({
            "modelName": "Score",
            "action": "deleteMany",
            "query": {
                "arguments": {
                    "where": {
                        "id": { "in": list },
                        "OR": [{ "value": { "in": field_ref } }, { "value": 1 }],
                    }
                },
                "selection": { "$scalars": true },
            },
        }),
    );

    let mut flags = Vec::new();
    chunkable_flags(&compiled, &mut flags);
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| *f), "{flags:?}");
}

#[test]
fn limited_writes_with_selectors_stay_chunkable() {
    // With emulated referential actions the ids are read first and trimmed to `limit` in memory.
    let schema = r#"
        datasource db {
          provider     = "postgresql"
          relationMode = "prisma"
        }

        model Author {
          id    Int    @id
          books Book[]
        }

        model Book {
          id       Int    @id
          authorId Int
          author   Author @relation(fields: [authorId], references: [id], onDelete: Cascade, onUpdate: Cascade)

          @@index([authorId])
        }
    "#;
    let list = json!({ "$type": "Param", "value": { "name": "ids", "type": "List", "inner": { "type": "Int" } } });
    for (action, data) in [("deleteMany", None), ("updateMany", Some(json!({ "id": 7 })))] {
        let mut arguments = json!({ "where": { "id": { "in": list } }, "limit": 5 });
        if let Some(data) = data {
            arguments["data"] = data;
        }
        let compiled = compile_with_schema(
            schema,
            json!({
                "modelName": "Author",
                "action": action,
                "query": { "arguments": arguments, "selection": { "$scalars": true } },
            }),
        );

        let mut flags = Vec::new();
        chunkable_flags(&compiled, &mut flags);
        assert!(flags.len() > 1, "{action}: {flags:?}");
        assert!(flags.iter().all(|f| *f), "{action}: {flags:?}");
    }
}

fn nested_read_flags(relation: &str, nested_where: Value) -> Vec<bool> {
    let list = json!({ "$type": "Param", "value": { "name": "ids", "type": "List", "inner": { "type": "Int" } } });
    let nested_where = serde_json::to_string(&nested_where)
        .unwrap()
        .replace("\"$LIST\"", &list.to_string());
    let nested_where: Value = serde_json::from_str(&nested_where).unwrap();

    let (model, related) = match relation {
        "posts" => ("User", "posts"),
        "categories" => ("Post", "categories"),
        _ => unreachable!(),
    };
    let compiled = compile(json!({
        "modelName": model,
        "action": "findMany",
        "query": {
            "arguments": { "relationLoadStrategy": "query" },
            "selection": {
                "$scalars": true,
                related: { "arguments": { "where": nested_where }, "selection": { "$scalars": true } },
            },
        },
    }));

    let mut flags = Vec::new();
    chunkable_flags(&compiled, &mut flags);
    flags
}

#[test]
fn nested_read_without_in_list_keeps_parent_ids_chunkable() {
    // One-to-many and many-to-many relation loads both filter by the parent ids.
    for relation in ["posts", "categories"] {
        let flags = nested_read_flags(relation, json!({ "OR": [{ "id": 1 }, { "id": 2 }] }));
        assert_eq!(flags.len(), 2, "{relation}: {flags:?}");
        assert!(flags.iter().all(|f| *f), "{relation}: {flags:?}");
    }
}

#[test]
fn nested_read_with_in_list_in_or_is_not_chunkable() {
    // The parent-id list and the nested list share one `chunkable` flag, and the client splits
    // whichever list is longest, so the nested statement can't be split at all.
    for relation in ["posts", "categories"] {
        let flags = nested_read_flags(relation, json!({ "OR": [{ "id": { "in": "$LIST" } }, { "id": 2 }] }));
        assert_eq!(flags.len(), 2, "{relation}: {flags:?}");
        assert_eq!(flags.iter().filter(|f| !**f).count(), 1, "{relation}: {flags:?}");
    }
}

#[test]
fn single_branch_or_with_in_list_stays_chunkable() {
    let flags = flags("Post", "deleteMany", json!({ "OR": [{ "id": { "in": "$LIST" } }] }));
    assert!(!flags.is_empty());
    assert!(flags.iter().all(|f| *f), "{flags:?}");
}

#[test]
fn writes_with_limit_are_not_chunkable() {
    for action in ["deleteMany", "updateMany"] {
        let flags = flags_with(
            "Post",
            action,
            json!({ "id": { "in": "$LIST" } }),
            json!({ "limit": 5 }),
        );
        assert!(!flags.is_empty(), "{action}");
        assert!(flags.iter().all(|f| !*f), "{action}: {flags:?}");
    }
}
