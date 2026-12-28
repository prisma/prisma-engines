use psl::parser_database::NoExtensionTypes;
use schema_core::schema_connector::{DiffTarget, SchemaConnector};
use sql_migration_tests::test_api::*;

#[test_connector(tags(KingbaseOracle))]
fn external_tables_respect_oracle_identifier_case(mut api: TestApi) {
    use schema_core::schema_connector::SchemaFilter;
    api.raw_cmd(r#"CREATE TABLE users(id INT PRIMARY KEY); CREATE TABLE "MyExtTable"(id INT PRIMARY KEY)"#);
    let namespace = api.schema_name();
    let dialect = api.connector.schema_dialect();
    let empty = api.datamodel_with_provider("");
    let filter = SchemaFilter {
        external_tables: vec![
            format!("{}.USERS", namespace.to_ascii_uppercase()),
            format!("{namespace}.MyExtTable"),
        ],
        external_enums: vec![],
    };
    let before = tok(api.connector.schema_from_database(None)).unwrap();
    let after = dialect
        .schema_from_datamodel(
            vec![("schema.prisma".into(), empty.into())],
            Some(&namespace),
            &NoExtensionTypes,
        )
        .unwrap();
    let migration = dialect.diff(before, after, &filter);
    let script = dialect.render_script(&migration, &Default::default()).unwrap();
    assert!(!script.contains("DROP TABLE"), "{script}");
    api.query_raw("SELECT count(*) AS n FROM users", &[])
        .assert_single_row(|row| row.assert_int_value("n", 0));
    api.query_raw(r#"SELECT count(*) AS n FROM "MyExtTable""#, &[])
        .assert_single_row(|row| row.assert_int_value("n", 0));
}

#[test_connector(tags(KingbaseMysql))]
fn int64_parameters_bind_to_small_native_types(mut api: TestApi) {
    use quaint::Value;
    for (native, value, expected) in [
        ("TINYINT", -128, "-128"),
        ("TINYINT", 127, "127"),
        ("BOOL", 1, "1"),
        ("pg_catalog.bool", 1, "1"),
        ("pg_catalog.bool", 0, "0"),
        // R3 casts a MySQL BIT value to its byte representation as TEXT.
        ("BIT(1)", 1, "\u{1}"),
    ] {
        let sql = format!("SELECT CAST(CAST($1 AS {native}) AS TEXT) AS value");
        api.query_raw(&sql, &[Value::int64(value)])
            .assert_single_row(|row| row.assert_text_value("value", expected));
        let result = api.query_raw(&sql, &[Value::null_int64()]).into_single().unwrap();
        assert!(result.get("value").unwrap().is_null());
    }
}

#[test_connector(tags(KingbaseOracle))]
fn datetime_and_json_text_bind_to_native_wire_types(mut api: TestApi) {
    use quaint::Value;
    let timestamp = chrono::DateTime::parse_from_rfc3339("2026-01-02T12:34:56Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    for (native, expected) in [
        ("pg_catalog.date", "2026-01-02"),
        ("TIME", "12:34:56"),
        ("TIMETZ", "12:34:56+00"),
    ] {
        let sql = format!("SELECT CAST(CAST($1 AS {native}) AS TEXT) AS value");
        api.query_raw(&sql, &[Value::datetime(timestamp)])
            .assert_single_row(|row| row.assert_text_value("value", expected));
        assert!(
            api.query_raw(&sql, &[Value::null_datetime()])
                .into_single()
                .unwrap()
                .get("value")
                .unwrap()
                .is_null()
        );
    }
    for native in ["JSON", "JSONB"] {
        let sql = format!("SELECT CAST(CAST($1 AS {native}) AS TEXT) AS value");
        let row = api
            .query_raw(&sql, &[Value::text(r#"{"value":42}"#)])
            .into_single()
            .unwrap();
        let actual: serde_json::Value = serde_json::from_str(row.get("value").unwrap().as_str().unwrap()).unwrap();
        assert_eq!(actual, serde_json::json!({"value":42}));
    }
}

#[test_connector(tags(KingbaseOracle))]
fn merge_upserts_handle_alias_collisions_and_empty_updates(mut api: TestApi) {
    use quaint::{
        ast::{Insert, OnConflict, Update},
        visitor::{KingbaseOracle, Visitor},
    };
    for table in ["users", "source", "_prisma_source"] {
        api.raw_cmd(&format!(
            r#"CREATE TABLE "{table}"(id INT PRIMARY KEY, name VARCHAR2(20))"#
        ));
        for (id, name, empty) in [
            (1, "created", false),
            (1, "updated", false),
            (1, "ignored", true),
            (2, "inserted", true),
        ] {
            let insert: Insert<'_> = Insert::single_into(table).value("id", id).value("name", name).into();
            let update = if empty {
                Update::table(table)
            } else {
                Update::table(table).set("name", name)
            };
            let (sql, params) =
                KingbaseOracle::build(insert.on_conflict(OnConflict::Update(update, vec!["id".into()]))).unwrap();
            api.query_raw(&sql, &params);
        }
        api.query_raw(&format!(r#"SELECT name FROM "{table}" WHERE id=1"#), &[])
            .assert_single_row(|row| row.assert_text_value("name", "updated"));
        api.query_raw(&format!(r#"SELECT name FROM "{table}" WHERE id=2"#), &[])
            .assert_single_row(|row| row.assert_text_value("name", "inserted"));
    }
}

#[test_connector(tags(KingbaseMysql, KingbaseOracle))]
fn pgbouncer_connections_initialize_schema_after_startup(mut api: TestApi) {
    use quaint::{prelude::Queryable, single::Quaint};
    api.raw_cmd(r#"CREATE SCHEMA "pool tenant""#);
    let mut url: url::Url = api.connection_string().parse().unwrap();
    url.query_pairs_mut()
        .clear()
        .append_pair("schema", "pool tenant")
        .append_pair("pgbouncer", "true");
    let conn = tok(Quaint::new(url.as_str())).unwrap();
    let row = tok(conn.query_raw("SELECT current_schema() AS name", &[]))
        .unwrap()
        .into_single()
        .unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("pool tenant"));
}

#[test_connector(tags(KingbaseMysql))]
fn alter_columns_omit_client_json_and_binary_literal_defaults(mut api: TestApi) {
    for (before, after) in [
        ("Json?", "Json @default(\"{}\")"),
        ("Bytes?", "Bytes @default(\"aGVsbG8=\")"),
        ("String?", "Json? @default(\"{}\")"),
        ("String?", "Bytes? @default(\"aGVsbG8=\")"),
    ] {
        let initial = format!("model literal_default {{\n id Int @id\n value {before}\n}}");
        api.schema_push_w_datasource(&initial).send().assert_green();
        let next = format!("model literal_default {{\n id Int @id\n value {after}\n}}");
        let schema = api.datamodel_with_provider(&next);
        let script = api.connector_diff(
            DiffTarget::Database,
            DiffTarget::Datamodel(vec![("schema.prisma".into(), schema.into())], &NoExtensionTypes),
            None,
        );
        assert!(
            !script.contains("DEFAULT {}") && !script.contains("DEFAULT aGVsbG8="),
            "{script}"
        );
        api.schema_push_w_datasource(&next).send().assert_green();
        api.schema_push_w_datasource(&next)
            .send()
            .assert_green()
            .assert_no_steps();
        api.raw_cmd("DROP TABLE literal_default");
    }
}

#[test_connector(tags(KingbaseOracle))]
fn renamed_unique_constraints_release_the_old_name(mut api: TestApi) {
    let initial = "model unique_rename {\n id Int @id\n a Int @unique(map:\"uq_old\")\n b Int\n}";
    api.schema_push_w_datasource(initial).send().assert_green();
    let renamed = initial.replace("uq_old", "uq_new");
    let schema = api.datamodel_with_provider(&renamed);
    let script = api.connector_diff(
        DiffTarget::Database,
        DiffTarget::Datamodel(vec![("schema.prisma".into(), schema.into())], &NoExtensionTypes),
        None,
    );
    assert!(
        script.contains("ALTER INDEX") && script.contains("RENAME TO"),
        "{script}"
    );
    api.schema_push_w_datasource(&renamed).send().assert_green();
    let reused = renamed.replace("b Int", "b Int @unique(map:\"uq_old\")");
    api.schema_push_w_datasource(&reused)
        .force(true)
        .send()
        .assert_executable();
    api.schema_push_w_datasource(&reused)
        .send()
        .assert_green()
        .assert_no_steps();
    api.query_raw("SELECT count(*) AS n FROM sys_catalog.sys_constraint WHERE conrelid='unique_rename'::regclass AND conname IN ('uq_old','uq_new')",&[]).assert_single_row(|row| row.assert_int_value("n",2));
    api.raw_cmd("INSERT INTO unique_rename VALUES(1,11,21)");
    assert!(
        tok(api
            .connector
            .db_execute("INSERT INTO unique_rename VALUES(2,11,22)".into()))
        .is_err()
    );
    assert!(
        tok(api
            .connector
            .db_execute("INSERT INTO unique_rename VALUES(3,12,21)".into()))
        .is_err()
    );
}

#[test_connector(tags(KingbaseMysql))]
fn transaction_variants_keep_logical_index_names_current(mut api: TestApi) {
    use quaint::{
        error::{DatabaseConstraint, ErrorKind},
        prelude::Queryable,
        single::Quaint,
    };
    api.raw_cmd("CREATE TABLE tx_names(id INT); CREATE UNIQUE INDEX `_prisma_idx_txcache` ON tx_names(id); COMMENT ON INDEX `_prisma_idx_txcache` IS 'prisma:logical-index:before'; INSERT INTO tx_names VALUES(1)");
    let conn = tok(Quaint::new(api.connection_string())).unwrap();
    for (begin, end) in [
        ("START TRANSACTION", "ROLLBACK TRANSACTION"),
        (" /* before */ BEGIN ISOLATION LEVEL READ COMMITTED", "COMMIT WORK"),
    ] {
        api.raw_cmd("COMMENT ON INDEX `_prisma_idx_txcache` IS 'prisma:logical-index:before'");
        tok(conn.raw_cmd(begin)).unwrap();
        tok(conn.raw_cmd("SAVEPOINT s; ROLLBACK WORK TO SAVEPOINT s")).unwrap();
        let error = tok(conn.execute_raw("INSERT INTO tx_names VALUES(1)", &[])).unwrap_err();
        assert!(
            matches!(error.kind(),ErrorKind::UniqueConstraintViolation {constraint:DatabaseConstraint::Index(name)} if name=="before"),
            "{error:?}"
        );
        tok(conn.raw_cmd(end)).unwrap();
        api.raw_cmd("COMMENT ON INDEX `_prisma_idx_txcache` IS 'prisma:logical-index:after'");
        let error = tok(conn.execute_raw("INSERT INTO tx_names VALUES(1)", &[])).unwrap_err();
        assert!(
            matches!(error.kind(),ErrorKind::UniqueConstraintViolation {constraint:DatabaseConstraint::Index(name)} if name=="after"),
            "{error:?}"
        );
    }
    tok(conn.raw_cmd("BEGIN; SELECT 1; COMMIT;")).unwrap();
    let error = tok(conn.raw_cmd("BEGIN; INSERT INTO tx_names VALUES(1)")).unwrap_err();
    assert!(
        matches!(error.kind(),ErrorKind::UniqueConstraintViolation {constraint:DatabaseConstraint::Index(name)} if name=="after"),
        "{error:?}"
    );
    tok(conn.raw_cmd("ROLLBACK")).unwrap();
}

#[test_connector(tags(KingbaseMysql, KingbaseOracle))]
fn deleted_covering_index_keeps_the_correct_foreign_keys(mut api: TestApi) {
    let initial = r#"
        model parent {
            id Int @id
            ac child[] @relation("a")
            bc child[] @relation("b")
        }
        model child {
            id Int @id
            a Int
            b Int
            c Int?
            x Int
            pa parent @relation("a", fields:[a], references:[id])
            pb parent @relation("b", fields:[b], references:[id])
            @@index([b,x])
        }
    "#;
    for add_new_fk in [false, true] {
        api.schema_push_w_datasource(initial).send().assert_green();
        let mut next = initial
            .replace("            ac child[] @relation(\"a\")\n", "")
            .replace(
                "            pa parent @relation(\"a\", fields:[a], references:[id])\n",
                "",
            )
            .replace("            @@index([b,x])\n", "");
        if add_new_fk {
            next = next.replace("bc child[] @relation(\"b\")", "bc child[] @relation(\"b\")\n cc child[] @relation(\"c\")")
                .replace("pb parent @relation(\"b\", fields:[b], references:[id])", "pb parent @relation(\"b\", fields:[b], references:[id])\n pc parent? @relation(\"c\", fields:[c], references:[id])");
        }
        let schema = api.datamodel_with_provider(&next);
        let script = api.connector_diff(
            DiffTarget::Database,
            DiffTarget::Datamodel(vec![("schema.prisma".into(), schema.into())], &NoExtensionTypes),
            None,
        );
        assert!(script.contains("DROP INDEX"), "{script}");
        assert!(
            !script.contains("ADD CONSTRAINT \"child_b_fkey\"") && !script.contains("ADD CONSTRAINT `child_b_fkey`"),
            "{script}"
        );
        api.schema_push_w_datasource(&next).send().assert_green();
        api.assert_schema().assert_table("child", |table| {
            table
                .assert_foreign_keys_count(if add_new_fk { 2 } else { 1 })
                .assert_fk_on_columns(&["b"], |fk| fk.assert_references("parent", &["id"]))
        });
        api.schema_push_w_datasource(&next)
            .send()
            .assert_green()
            .assert_no_steps();
    }
}

#[test_connector(tags(KingbaseMysql))]
fn recreated_column_restores_unique_and_regular_indexes(mut api: TestApi) {
    let initial =
        "model index_rebuild {\n id Int @id\n c Bytes? @db.Blob @unique\n @@index([c], map:\"kept_index\")\n}";
    api.schema_push_w_datasource(initial).send().assert_green();
    let next = initial.replace("Bytes? @db.Blob", "Int?");
    let schema = api.datamodel_with_provider(&next);
    let script = api.connector_diff(
        DiffTarget::Database,
        DiffTarget::Datamodel(vec![("schema.prisma".into(), schema.into())], &NoExtensionTypes),
        None,
    );
    assert!(
        script.contains("DROP COLUMN") && script.contains("ADD COLUMN"),
        "{script}"
    );
    assert!(
        script.contains("CREATE UNIQUE INDEX") && script.contains("CREATE INDEX"),
        "{script}"
    );
    api.schema_push_w_datasource(&next)
        .force(true)
        .send()
        .assert_executable();
    api.assert_schema()
        .assert_table("index_rebuild", |table| table.assert_indexes_count(2));
    api.raw_cmd("INSERT INTO index_rebuild VALUES(1,7)");
    assert!(tok(api.connector.db_execute("INSERT INTO index_rebuild VALUES(2,7)".into())).is_err());
    api.schema_push_w_datasource(&next)
        .send()
        .assert_green()
        .assert_no_steps();
}

#[test_connector(tags(KingbaseMysql))]
fn using_type_conversion_adds_and_removes_autoincrement(mut api: TestApi) {
    for add in [true, false] {
        let initial = format!(
            "model auto_probe {{\n id Int @id @db.SmallInt {}\n}}",
            if add { "" } else { "@default(autoincrement())" }
        );
        api.schema_push_w_datasource(&initial).send().assert_green();
        api.raw_cmd("INSERT INTO auto_probe(id) VALUES(41)");
        let next = format!(
            "model auto_probe {{\n id Int @id {}\n}}",
            if add { "@default(autoincrement())" } else { "" }
        );
        api.schema_push_w_datasource(&next)
            .force(true)
            .send()
            .assert_executable();
        if add {
            api.raw_cmd("INSERT INTO auto_probe DEFAULT VALUES");
            api.query_raw("SELECT MAX(id) AS id FROM auto_probe", &[])
                .assert_single_row(|row| row.assert_int_value("id", 42));
        } else {
            let row = api.query_raw("SELECT extra FROM information_schema.columns WHERE table_schema=current_schema() AND table_name='auto_probe' AND column_name='id'",&[]).into_single().unwrap();
            assert_ne!(row.get("extra").unwrap().as_str(), Some("auto_increment"));
            let row = api
                .query_raw(
                    "SELECT count(*) AS n FROM information_schema.sequences WHERE sequence_schema=current_schema()",
                    &[],
                )
                .into_single()
                .unwrap();
            assert_eq!(row.get("n").unwrap().as_integer(), Some(0));
        }
        api.schema_push_w_datasource(&next)
            .send()
            .assert_green()
            .assert_no_steps();
        api.raw_cmd("DROP TABLE auto_probe");
    }
}

#[test_connector(tags(KingbaseMysql), preview_features("fullTextIndex"))]
fn multi_column_fulltext_indexes_remain_stable(mut api: TestApi) {
    for count in [3, 4] {
        let columns = (0..count)
            .map(|n| format!("c{n} String @db.Text"))
            .collect::<Vec<_>>()
            .join("\n");
        let names = (0..count).map(|n| format!("c{n}")).collect::<Vec<_>>();
        let schema = format!(
            "model fts_probe {{\n id Int @id\n{columns}\n @@fulltext([{}])\n}}",
            names.join(",")
        );
        api.schema_push_w_datasource(&schema).send().assert_green();
        api.assert_schema().assert_table("fts_probe", |table| {
            table.assert_index_on_columns(&names.iter().map(String::as_str).collect::<Vec<_>>(), |index| {
                index.assert_is_fulltext()
            })
        });
        api.schema_push_w_datasource(&schema)
            .send()
            .assert_green()
            .assert_no_steps();
        api.raw_cmd("DROP TABLE fts_probe");
    }
}

#[test_connector(tags(KingbaseMysql))]
fn using_type_conversion_clears_old_defaults_before_casting(mut api: TestApi) {
    for (before, after) in [
        ("String? @default(\"abc\")", "Json?"),
        ("String? @default(\"123\")", "Decimal? @db.Decimal(10,2)"),
        ("DateTime? @default(now())", "Decimal? @db.Decimal(16,2)"),
    ] {
        let initial = format!("model default_probe {{\n id Int @id\n value {before}\n}}");
        api.schema_push_w_datasource(&initial).send().assert_green();
        let next = format!("model default_probe {{\n id Int @id\n value {after}\n}}");
        let schema = api.datamodel_with_provider(&next);
        let script = api.connector_diff(
            DiffTarget::Database,
            DiffTarget::Datamodel(vec![("schema.prisma".into(), schema.into())], &NoExtensionTypes),
            None,
        );
        assert!(
            script.find("DROP DEFAULT").unwrap() < script.find(" TYPE ").unwrap(),
            "{script}"
        );
        api.schema_push_w_datasource(&next)
            .force(true)
            .send()
            .assert_executable();
        let row=api.query_raw("SELECT column_default FROM information_schema.columns WHERE table_schema=current_schema() AND table_name='default_probe' AND column_name='value'",&[]).into_single().unwrap();
        assert!(row.get("column_default").unwrap().is_null());
        api.schema_push_w_datasource(&next)
            .send()
            .assert_green()
            .assert_no_steps();
        api.raw_cmd("DROP TABLE default_probe");
    }
}

#[test_connector(tags(KingbaseOracle))]
fn oracle_type_changes_handle_old_defaults_and_owned_sequences(mut api: TestApi) {
    for (before, after) in [
        ("String @db.VarChar2(20) @default(\"abc\")", "Int @default(0)"),
        ("String @db.VarChar2(20) @default(\"abc\")", "Int"),
        ("Int @default(autoincrement()) @unique", "String @unique"),
        (
            "Int @db.Number(10,0) @default(autoincrement()) @unique",
            "String @unique",
        ),
        (
            "BigInt @db.Number(18,0) @default(autoincrement()) @unique",
            "String @unique",
        ),
    ] {
        let initial = format!("model oracle_default_probe {{\n id Int @id\n value {before}\n}}");
        api.schema_push_w_datasource(&initial).send().assert_green();
        let next = format!("model oracle_default_probe {{\n id Int @id\n value {after}\n}}");
        api.schema_push_w_datasource(&next)
            .force(true)
            .send()
            .assert_executable();
        api.schema_push_w_datasource(&next)
            .send()
            .assert_green()
            .assert_no_steps();
        if after == "Int @default(0)" {
            api.raw_cmd("INSERT INTO oracle_default_probe(id) VALUES(1)");
            api.query_raw("SELECT CAST(value AS BIGINT) AS value FROM oracle_default_probe", &[])
                .assert_single_row(|row| row.assert_int_value("value", 0));
        } else {
            let row=api.query_raw("SELECT column_default FROM information_schema.columns WHERE table_schema=current_schema() AND table_name='oracle_default_probe' AND column_name='value'",&[]).into_single().unwrap();
            let default = row.get("column_default").unwrap();
            // R2 records DEFAULT NULL as a typed expression in this view.
            assert!(
                default.is_null()
                    || default
                        .as_str()
                        .is_some_and(|value| value == "NULL" || value.starts_with("NULL::"))
            );
            let row = api
                .query_raw(
                    "SELECT count(*) AS n FROM information_schema.sequences WHERE sequence_schema=current_schema()",
                    &[],
                )
                .into_single()
                .unwrap();
            assert_eq!(row.get("n").unwrap().as_integer(), Some(0));
        }
        api.raw_cmd("DROP TABLE oracle_default_probe");
    }
}
