use quaint::{
    prelude::{ConnectionInfo, ExternalConnectionInfo, SqlFamily},
    visitor::Mysql,
};
use query_core::{QueryDocument, QueryGraphBuilder};
use query_structure::psl;
use request_handlers::{JsonBody, JsonSingleQuery, RequestBody};
use sql_query_builder::{Context, SqlQueryBuilder};
use std::{fs, sync::Arc};

/// MySQL/MariaDB updateMany filtered through a self-relation must select matching
/// keys first. Quaint's `tmp_subselect_table` wrap alone leaves correlated outer
/// refs inside a derived table, which MariaDB rejects (prisma/orm#31216).
#[test]
fn update_many_self_relation_uses_key_set() {
    let schema_string = include_str!("data/schema.prisma");
    let schema = psl::validate_without_extensions(schema_string.into());
    assert!(!schema.diagnostics.has_errors(), "{:?}", schema.diagnostics);

    let schema = Arc::new(schema);
    let query_schema = Arc::new(query_core::schema::build(schema, true));

    let connection_info = ConnectionInfo::External(ExternalConnectionInfo::new(
        SqlFamily::Mysql,
        None,
        None,
        true,
    ));

    let query = fs::read_to_string("tests/data/update-many-self-relation.json").unwrap_or_else(|_| {
        fs::read_to_string("query-compiler/query-compiler/tests/data/update-many-self-relation.json").unwrap()
    });
    let query: JsonSingleQuery = serde_json::from_str(&query).unwrap();

    let request = RequestBody::Json(JsonBody::Single(query));
    let doc = request.into_doc(&query_schema).unwrap();
    let QueryDocument::Single(query) = doc else {
        panic!("expected single query");
    };

    let graph = QueryGraphBuilder::new(&query_schema).build(query).unwrap();
    let ctx = Context::new(&connection_info, None);
    let builder = SqlQueryBuilder::<Mysql<'_>>::new(ctx);
    let expr = query_compiler::translate(graph, &builder).unwrap();
    let pretty = expr.pretty_print(false, 120).unwrap();

    assert!(
        pretty.contains("IN") && pretty.contains("SELECT"),
        "expected key-set IN (SELECT …) rewrite, got:\n{pretty}"
    );
    assert!(
        !pretty.contains("tmp_subselect_table")
            || pretty.matches("SELECT").count() >= 2,
        "key-set rewrite should nest the relation filter inside a key select, got:\n{pretty}"
    );
    insta::assert_snapshot!(pretty);
}
