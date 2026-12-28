use quaint::{Value, prelude::Queryable, single::Quaint};
use sql_migration_tests::test_api::*;

#[test_connector(tags(KingbaseOracle))]
fn fixed_character_default_lengths_warn_only_when_shrinking(mut api: TestApi) {
    for native in ["Char", "NChar"] {
        let long = format!("model char_lengths {{\n id Int @id\n code String @db.{native}(20)\n}}");
        let short = long.replace(&format!("{native}(20)"), native);
        api.schema_push_w_datasource(&long).send().assert_green();
        api.raw_cmd("INSERT INTO char_lengths VALUES(1,'long value')");
        let result = api.schema_push_w_datasource(&short).send();
        let diagnostics = format!("{result:?}");
        assert!(
            diagnostics.contains("will be cast") && diagnostics.contains("non-null values"),
            "{diagnostics}"
        );
        result.assert_no_steps();
        api.query_raw("SELECT length(code) AS n FROM char_lengths", &[])
            .assert_single_row(|row| row.assert_int_value("n", 20));
        api.raw_cmd("DROP TABLE char_lengths");
        api.schema_push_w_datasource(&short).send().assert_green();
        api.raw_cmd("INSERT INTO char_lengths VALUES(1,'x')");
        api.schema_push_w_datasource(&long).send().assert_green();
        api.schema_push_w_datasource(&long)
            .send()
            .assert_green()
            .assert_no_steps();
        api.raw_cmd("DROP TABLE char_lengths");
    }
}

#[test_connector(tags(KingbaseMysql))]
fn expression_defaults_preserve_integer_operations_and_character_trimming(mut api: TestApi) {
    use sql_schema_describer::{DefaultKind, SqlSchemaDescriberBackend};
    api.raw_cmd("CREATE TABLE expression_defaults(id INT PRIMARY KEY, a INT DEFAULT (1::integer + 2), b BIGINT DEFAULT (1::int8 * 3), c CHAR(5) DEFAULT ('a '::bpchar::text), d VARCHAR(5) DEFAULT ('a '::bpchar::text))");
    let conn = tok(Quaint::new(api.connection_string())).unwrap();
    let described = tok(
        sql_schema_describer::kingbase_mysql::SqlSchemaDescriber::new(&conn, Default::default()).describe(&["public"]),
    )
    .unwrap();
    let table = described
        .table_walkers()
        .find(|table| table.name() == "expression_defaults")
        .unwrap();
    for column in table.columns().filter(|column| column.name() != "id") {
        assert!(
            matches!(column.default().unwrap().kind(), DefaultKind::DbGenerated(_)),
            "{}",
            column.name()
        );
    }
    api.raw_cmd("INSERT INTO expression_defaults(id) VALUES(1)");
    api.query_raw("SELECT a,b,length(d) AS n FROM expression_defaults", &[])
        .assert_single_row(|row| {
            row.assert_int_value("a", 3)
                .assert_int_value("b", 3)
                .assert_int_value("n", 1)
        });
}

#[test_connector(tags(KingbaseMysql))]
fn non_finite_numeric_bindings_fail_without_poisoning_the_connection(mut api: TestApi) {
    api.raw_cmd("CREATE TABLE float_numeric(value NUMERIC(10,2))");
    let conn = tok(Quaint::new(api.connection_string())).unwrap();
    for value in [
        Value::float(f32::NAN),
        Value::float(f32::INFINITY),
        Value::double(f64::NAN),
        Value::double(f64::INFINITY),
        Value::double(f64::NEG_INFINITY),
    ] {
        assert!(tok(conn.execute_raw("INSERT INTO float_numeric VALUES($1)", &[value])).is_err());
    }
    tok(conn.execute_raw("INSERT INTO float_numeric VALUES($1)", &[Value::double(1.25)])).unwrap();
    api.query_raw("SELECT count(*) AS n FROM float_numeric", &[])
        .assert_single_row(|row| row.assert_int_value("n", 1));
}

#[test_connector(tags(KingbaseMysql))]
fn int64_domain_bindings_and_unsigned_small_integer_columns_roundtrip(mut api: TestApi) {
    for (native, value) in [
        ("int1", 1),
        ("int3", 1),
        ("mediumint", 1),
        ("middleint", 1),
        ("year", 2026),
        ("unsignedtinyint", 1),
        ("unsignedsmallint", 1),
        ("unsignedmediumint", 1),
    ] {
        api.query_raw(
            &format!("SELECT CAST($1 AS sys.{native}) AS value"),
            &[Value::int64(value)],
        )
        .assert_single_row(|row| row.assert_int_value("value", value));
    }
    api.raw_cmd("CREATE TABLE unsigned_columns(id INT PRIMARY KEY, a TINYINT UNSIGNED, b SMALLINT UNSIGNED, c MEDIUMINT UNSIGNED)");
    api.query_raw(
        "INSERT INTO unsigned_columns VALUES(1,$1,$2,$3)",
        &[Value::int64(255), Value::int64(65535), Value::int64(16777215)],
    );
    api.raw_cmd("INSERT INTO unsigned_columns(id) VALUES(2)");
    api.query_raw("SELECT a,b,c FROM unsigned_columns WHERE id=1", &[])
        .assert_single_row(|row| {
            row.assert_int_value("a", 255)
                .assert_int_value("b", 65535)
                .assert_int_value("c", 16777215)
        });
    let row = api
        .query_raw("SELECT a,b,c FROM unsigned_columns WHERE id=2", &[])
        .into_single()
        .unwrap();
    for column in ["a", "b", "c"] {
        assert!(row.get(column).unwrap().is_null());
    }
}

#[test_connector(tags(KingbaseOracle))]
fn varbinary_and_available_raw_extension_columns_roundtrip(mut api: TestApi) {
    let has_raw = api
        .query_raw(
            "SELECT count(*) AS n FROM pg_available_extensions WHERE name='kdb_raw'",
            &[],
        )
        .into_single()
        .unwrap()
        .get("n")
        .unwrap()
        .as_integer()
        == Some(1);
    if has_raw {
        api.raw_cmd("CREATE EXTENSION IF NOT EXISTS kdb_raw");
    }
    let mut types = vec!["VARBINARY(16)"];
    if has_raw {
        types.push("RAW(16)");
    } else {
        eprintln!("RAW extension unavailable; VARBINARY only");
    }
    for (index, native) in types.into_iter().enumerate() {
        let table = format!("byte_values_{index}");
        api.raw_cmd(&format!("CREATE TABLE {table}(id INT PRIMARY KEY, value {native})"));
        let bytes = vec![0, 1, 0x80, 0xff];
        api.query_raw(
            &format!("INSERT INTO {table} VALUES(1,$1)"),
            &[Value::bytes(bytes.clone())],
        );
        api.query_raw(&format!("INSERT INTO {table} VALUES(2,$1)"), &[Value::null_bytes()]);
        let row = api
            .query_raw(&format!("SELECT value FROM {table} WHERE id=1"), &[])
            .into_single()
            .unwrap();
        assert_eq!(row.get("value").unwrap().as_bytes(), Some(bytes.as_slice()), "{native}");
        assert!(
            api.query_raw(&format!("SELECT value FROM {table} WHERE id=2"), &[])
                .into_single()
                .unwrap()
                .get("value")
                .unwrap()
                .is_null()
        );
        let empty = api.query_raw(&format!("SELECT value FROM {table} WHERE 1=0"), &[]);
        assert_eq!(empty.types(), &[quaint::connector::ColumnType::Bytes]);
    }
}

#[test_connector(tags(KingbaseOracle))]
fn unicode_character_parameters_use_text_wire_types(api: TestApi) {
    let conn = tok(Quaint::new(api.connection_string())).unwrap();
    for character in ['A', '中', '🦀'] {
        let row = tok(conn.query_raw_typed("SELECT $1 AS value", &[Value::character(character)]))
            .unwrap()
            .into_single()
            .unwrap();
        assert_eq!(row.get("value").unwrap().as_str(), Some(character.to_string().as_str()));
    }
}

#[test_connector(tags(KingbaseMysql))]
fn leap_seconds_bind_as_normalized_mysql_time_durations(mut api: TestApi) {
    let leap = chrono::NaiveTime::from_hms_nano_opt(23, 59, 59, 1_500_000_000).unwrap();
    let row = api
        .query_raw(
            "SELECT CAST(CAST($1 AS sys.time(6)) AS TEXT) AS value",
            &[Value::time(leap)],
        )
        .into_single()
        .unwrap();
    assert!(
        row.get("value").unwrap().as_str().unwrap().starts_with("24:00:00.5"),
        "{row:?}"
    );
}

#[test_connector(tags(KingbaseMysql), preview_features("fullTextIndex"))]
fn fulltext_indexes_and_queries_keep_commas_in_column_names(mut api: TestApi) {
    use quaint::ast::{Column, Comparable, Expression, Select, text_search};
    let schema = "model comma_docs {\n id Int @id\n title String @map(\"title,main\")\n body String @map(\"body,extra\")\n @@fulltext([title,body])\n}";
    api.schema_push_w_datasource(schema).send().assert_green();
    api.raw_cmd("INSERT INTO comma_docs VALUES(1,'needle','other'),(2,'unrelated','text')");
    let search: Expression = text_search(&[Column::from("title,main"), Column::from("body,extra")]).into();
    let query = Select::from_table("comma_docs")
        .column("id")
        .so_that(search.matches("needle"));
    let conn = tok(Quaint::new(api.connection_string())).unwrap();
    tok(conn.query(query.into()))
        .unwrap()
        .assert_single_row(|row| row.assert_int_value("id", 1));
    api.schema_push_w_datasource(schema)
        .send()
        .assert_green()
        .assert_no_steps();
}

#[test_connector(tags(KingbaseOracle))]
fn ambiguous_table_and_column_components_get_independent_sequences(mut api: TestApi) {
    let schema = "model sale_item {\n id Int @id @db.Number(10,0) @default(autoincrement())\n}\nmodel sale {\n item_id Int @id @db.Number(10,0) @default(autoincrement())\n}";
    api.schema_push_w_datasource(schema).send().assert_green();
    api.raw_cmd("INSERT INTO sale_item DEFAULT VALUES; INSERT INTO sale DEFAULT VALUES; INSERT INTO sale_item DEFAULT VALUES; INSERT INTO sale DEFAULT VALUES");
    api.query_raw("SELECT max(id) AS n FROM sale_item", &[])
        .assert_single_row(|row| row.assert_int_value("n", 2));
    api.query_raw("SELECT max(item_id) AS n FROM sale", &[])
        .assert_single_row(|row| row.assert_int_value("n", 2));
    let row=api.query_raw("SELECT CAST(sys_catalog.sys_get_serial_sequence('sale_item','id') AS TEXT) AS a, CAST(sys_catalog.sys_get_serial_sequence('sale','item_id') AS TEXT) AS b",&[]).into_single().unwrap();
    assert!(!row.get("a").unwrap().is_null());
    assert_ne!(row.get("a"), row.get("b"));
    api.schema_push_w_datasource(schema)
        .send()
        .assert_green()
        .assert_no_steps();
    api.raw_cmd("DROP TABLE sale_item; DROP TABLE sale");
    api.query_raw(
        "SELECT count(*) AS n FROM information_schema.sequences WHERE sequence_schema=current_schema()",
        &[],
    )
    .assert_single_row(|row| row.assert_int_value("n", 0));

    // Existing owned sequences keep their actual catalog names after upgrading.
    api.raw_cmd("CREATE SEQUENCE sale_item_id_seq; CREATE TABLE sale_item(id NUMBER(10,0) PRIMARY KEY DEFAULT nextval('sale_item_id_seq')); ALTER SEQUENCE sale_item_id_seq OWNED BY sale_item.id");
    api.schema_push_w_datasource(schema).send().assert_green();
    api.raw_cmd("INSERT INTO sale_item DEFAULT VALUES; INSERT INTO sale DEFAULT VALUES");
    api.schema_push_w_datasource(schema)
        .send()
        .assert_green()
        .assert_no_steps();
    let row = api
        .query_raw(
            "SELECT CAST(sys_catalog.sys_get_serial_sequence('sale_item','id') AS TEXT) AS name",
            &[],
        )
        .into_single()
        .unwrap();
    assert!(row.get("name").unwrap().as_str().unwrap().ends_with("sale_item_id_seq"));
}

#[test_connector(tags(KingbaseOracle))]
fn number_scale_canonicalization_matches_current_server_catalog(mut api: TestApi) {
    api.raw_cmd("CREATE TABLE number_catalog(id NUMBER(10,0) PRIMARY KEY, value NUMBER(2,5)); INSERT INTO number_catalog VALUES(1,0.01234)");
    api.query_raw("SELECT numeric_precision AS p,numeric_scale AS s FROM information_schema.columns WHERE table_schema=current_schema() AND table_name='number_catalog' AND column_name='value'",&[]).assert_single_row(|row| row.assert_int_value("p",5).assert_int_value("s",5));
    let schema = "model number_catalog {\n id Int @id @db.Number(10,0)\n value Decimal? @db.Number(2,5)\n}";
    api.schema_push_w_datasource(schema)
        .send()
        .assert_green()
        .assert_no_steps();
}

#[test_connector(tags(KingbaseOracle))]
fn fresh_default_schema_is_created_before_migration_bookkeeping(mut api: TestApi) {
    let schema = "datasource db {\n provider=\"kingbase-oracle\"\n schemas=[\"APP\",\"App\"]\n}\nmodel upper_item {\n id Int @id\n @@schema(\"APP\")\n}\nmodel mixed_item {\n id Int @id\n @@schema(\"App\")\n}";
    let mut url: url::Url = api.connection_string().parse().unwrap();
    url.query_pairs_mut().append_pair("schema", "APP");
    // Opening and describing a missing namespace must never create it.
    use schema_core::schema_connector::{ConnectorParams, SchemaConnector};
    let params = ConnectorParams::new(url.to_string(), api.preview_features(), None);
    let mut reader = sql_schema_connector::SqlSchemaConnector::new_kingbase_oracle(params).unwrap();
    tok(reader.ensure_connection_validity()).unwrap();
    tok(reader.schema_from_database(None)).unwrap();
    api.query_raw(
        "SELECT count(*) AS n FROM sys_catalog.sys_namespace WHERE nspname='app'",
        &[],
    )
    .assert_single_row(|row| row.assert_int_value("n", 0));

    let mut engine = api.new_engine_with_connection_strings(url.to_string(), None);
    let migrations = api.create_migrations_directory();
    engine.create_migration("01_initial", schema, &migrations).send_sync();
    engine.apply_migrations(&migrations).send_sync();
    engine.schema_push(schema).send().assert_green().assert_no_steps();
    api.query_raw(
        "SELECT table_schema FROM information_schema.tables WHERE table_name='_prisma_migrations'",
        &[],
    )
    .assert_single_row(|row| row.assert_text_value("table_schema", "app"));
    api.query_raw("SELECT count(*) AS n FROM information_schema.tables WHERE (table_schema='app' AND table_name='upper_item') OR (table_schema='App' AND table_name='mixed_item')",&[]).assert_single_row(|row| row.assert_int_value("n",2));
}
