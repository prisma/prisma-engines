use quaint::{prelude::Queryable, single::Quaint};
use schema_core::schema_connector::{ConnectorParams, SchemaConnector};
use sql_migration_tests::test_api::*;
use sql_schema_connector::SqlSchemaConnector;

#[test_connector(tags(KingbaseMysql, KingbaseOracle))]
fn kingbase_dbname_override_shadow_replay(mut api: TestApi) {
    let database_name = api.connection_info().dbname().unwrap().into_owned();
    let mut url: url::Url = api.connection_string().parse().unwrap();
    url.set_path("/ignored_database");
    url.query_pairs_mut().append_pair("dbname", &database_name);
    let mut engine = api.new_engine_with_connection_strings(url.to_string(), None);
    let directory = api.create_migrations_directory();
    let initial = api.datamodel_with_provider(
        r#"
        model url_probe {
            id Int @id
            value String?
        }
        "#,
    );
    engine.create_migration("01_initial", &initial, &directory).send_sync();
    engine.apply_migrations(&directory).send_sync();
    api.raw_cmd("INSERT INTO url_probe(id, value) VALUES (42, 'preserved')");

    // The first migration must replay in a new database, even though this URL
    // explicitly overrides the database in its path. Replaying in the original
    // database would encounter the existing table instead.
    let next = initial.replace("value String?", "value String?\n note String?");
    engine.create_migration("02_add_note", &next, &directory).send_sync();
    engine.apply_migrations(&directory).send_sync();
    let history = engine
        .diagnose_migration_history(&directory)
        .opt_in_to_shadow_database(true)
        .send_sync()
        .into_output();
    assert!(history.drift.is_none(), "{:?}", history.drift);
    assert!(
        history.error_in_unapplied_migration.is_none(),
        "{:?}",
        history.error_in_unapplied_migration
    );
    api.query_raw("SELECT id, value FROM url_probe", &[])
        .assert_single_row(|row| row.assert_int_value("id", 42).assert_text_value("value", "preserved"));
}

#[test_connector(tags(KingbaseMysql, KingbaseOracle))]
fn kingbase_database_url_lifecycle(api: TestApi) {
    for query_override in [false, true] {
        // Spaces, non-ASCII characters, and a literal percent escape must all
        // select the same name for connections and CREATE/DROP DATABASE.
        let database_name = format!("{}_库 %20", api.args().test_function_name());
        let mut url: url::Url = api.connection_string().parse().unwrap();
        if query_override {
            url.set_path("/ignored_database");
            url.query_pairs_mut().append_pair("dbname", &database_name);
        } else {
            url.path_segments_mut().unwrap().clear().push(&database_name);
        }
        let params = ConnectorParams::new(url.to_string(), api.preview_features(), None);
        let mut connector = if api.args().tags().contains(Tags::KingbaseMysql) {
            SqlSchemaConnector::new_kingbase_mysql(params).unwrap()
        } else {
            SqlSchemaConnector::new_kingbase_oracle(params).unwrap()
        };
        assert_eq!(tok(connector.create_database()).unwrap(), database_name);
        tok(async {
            let connection = Quaint::new(url.as_str()).await.unwrap();
            let row = connection
                .query_raw("SELECT current_database() AS name", &[])
                .await
                .unwrap()
                .into_single()
                .unwrap();
            assert_eq!(row.get("name").unwrap().as_str(), Some(database_name.as_str()));
        });
        // Exercise drop_database with an existing connection to the target DB.
        tok(connector.ensure_connection_validity()).unwrap();
        tok(connector.drop_database()).unwrap();
        let error = tok(Quaint::new(url.as_str()))
            .err()
            .expect("database should have been dropped");
        assert!(
            matches!(error.kind(), quaint::error::ErrorKind::DatabaseDoesNotExist { .. }),
            "{error}"
        );
    }
}
