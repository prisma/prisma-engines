use sql_introspection_tests::test_api::*;
use test_macros::test_connector;

#[test_connector(tags(KingbaseMysql))]
async fn native_type_columns_are_introspected(api: &mut TestApi) -> TestResult {
    api.raw_cmd(
        r#"
        CREATE TABLE native_types (
            id INT NOT NULL AUTO_INCREMENT PRIMARY KEY,
            small_int SMALLINT NOT NULL,
            tiny_bool TINYINT(1) NOT NULL,
            tiny_int TINYINT NOT NULL,
            medium_int MEDIUMINT NOT NULL,
            big_int BIGINT NOT NULL,
            decimal_value DECIMAL(5, 3) NOT NULL,
            numeric_value NUMERIC(4, 1) NOT NULL,
            float_value FLOAT NOT NULL,
            double_value DOUBLE NOT NULL,
            bits BIT(8) NOT NULL,
            char_value CHAR(10) NOT NULL,
            varchar_value VARCHAR(32) NOT NULL,
            binary_value BINARY(8) NOT NULL,
            varbinary_value VARBINARY(8) NOT NULL,
            tiny_blob TINYBLOB NOT NULL,
            blob_value BLOB NOT NULL,
            medium_blob MEDIUMBLOB NOT NULL,
            long_blob LONGBLOB NOT NULL,
            tiny_text TINYTEXT NOT NULL,
            text_value TEXT NOT NULL,
            medium_text MEDIUMTEXT NOT NULL,
            long_text LONGTEXT NOT NULL,
            date_value DATE NOT NULL,
            time_value TIME(3) NOT NULL,
            datetime_value DATETIME(3) NOT NULL,
            timestamp_value TIMESTAMP(3) NOT NULL,
            year_value YEAR NOT NULL,
            json_value JSON NOT NULL
        );
    "#,
    )
    .await;

    let dml = api.introspect_dml().await?;
    let normalized = dml
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n");

    for expected in [
        "small_int Int @db.SmallInt",
        "tiny_bool Int @db.TinyInt",
        "tiny_int Int @db.TinyInt",
        "medium_int Int @db.MediumInt",
        "big_int BigInt",
        "decimal_value Decimal @db.Decimal(5, 3)",
        "numeric_value Decimal @db.Decimal(4, 1)",
        "float_value Float @db.Float",
        "double_value Float",
        "bits Bytes @db.Bit(8)",
        "char_value String @db.Char(10)",
        "varchar_value String @db.VarChar(32)",
        "binary_value Bytes @db.Binary(8)",
        "varbinary_value Bytes @db.VarBinary(8)",
        "tiny_blob Bytes @db.TinyBlob",
        "blob_value Bytes @db.Blob",
        "medium_blob Bytes @db.MediumBlob",
        "long_blob Bytes",
        "tiny_text String @db.TinyText",
        "text_value String @db.Text",
        "medium_text String @db.MediumText",
        "long_text String @db.LongText",
        "date_value DateTime @db.Date",
        "time_value DateTime @db.Time(3)",
        "datetime_value DateTime",
        "timestamp_value DateTime @db.Timestamp(3)",
        "year_value Int @db.Year",
        "json_value Json",
    ] {
        assert!(
            normalized.lines().any(|line| line == expected),
            "missing exact field in:\\n{dml}"
        );
    }

    Ok(())
}

#[test_connector(tags(KingbaseMysql))]
async fn unbounded_native_types_introspect_and_recreate_without_changes(api: &mut TestApi) -> TestResult {
    use psl::parser_database::NoExtensionTypes;
    use schema_connector::{SchemaConnector, SchemaFilter};

    api.raw_cmd(
        r#"
        CREATE TABLE legacy_unbounded (
            id INT PRIMARY KEY,
            bare_varchar VARCHAR DEFAULT 'kept',
            bare_bpchar BPCHAR DEFAULT 'tag',
            amount pg_catalog.numeric DEFAULT 12345678901234567890.123456789,
            bare_numeric NUMERIC,
            bare_number NUMBER,
            bare_char CHAR,
            bare_binary BINARY,
            sized_varchar VARCHAR(23),
            sized_char CHAR(8),
            sized_varbinary VARBINARY(12),
            sized_numeric NUMERIC(12,3),
            zero_char CHAR(0),
            zero_varchar VARCHAR(0)
        );
        CREATE INDEX legacy_unbounded_varchar_idx ON legacy_unbounded(bare_varchar);
        CREATE INDEX legacy_unbounded_bpchar_idx ON legacy_unbounded(bare_bpchar);
        INSERT INTO legacy_unbounded(id) VALUES(1);
        "#,
    )
    .await;

    let catalog_query = r#"
        SELECT attname, pg_catalog.format_type(atttypid, atttypmod) AS physical_type
        FROM pg_catalog.pg_attribute
        WHERE attrelid = 'legacy_unbounded'::regclass AND attnum > 0 AND NOT attisdropped
        ORDER BY attnum
    "#;
    let original_types = api.database().query_raw(catalog_query, &[]).await?;
    let dml = api.introspect_dml().await?;
    let normalized = dml
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "bare_varchar Unsupported(\"varchar\")?",
        "bare_bpchar Unsupported(\"bpchar\")?",
        "amount Unsupported(\"pg_catalog.numeric\")?",
        "bare_numeric Decimal? @db.Decimal(10, 0)",
        "bare_number Decimal? @db.Decimal(10, 0)",
        "bare_char String? @db.Char(1)",
        "bare_binary Bytes? @db.Binary(1)",
        "sized_varchar String? @db.VarChar(23)",
        "sized_char String? @db.Char(8)",
        "sized_varbinary Bytes? @db.VarBinary(12)",
        "sized_numeric Decimal? @db.Decimal(12, 3)",
        "zero_char String? @db.Char(0)",
        "zero_varchar String? @db.VarChar(0)",
    ] {
        assert!(normalized.contains(expected), "missing {expected} in:\n{dml}");
    }
    let schema = format!("{}\n{dml}", api.pure_config());
    psl::parse_schema_without_extensions(&schema).unwrap();
    assert_eq!(api.re_introspect_dml(&dml).await?, dml);

    let dialect = api.api.schema_dialect();
    let default_namespace = api.api.default_runtime_namespace().map(str::to_owned);
    let calculated = dialect.schema_from_datamodel(
        vec![("schema.prisma".into(), schema.into())],
        default_namespace.as_deref(),
        &NoExtensionTypes,
    )?;
    let described = api.api.schema_from_database(None).await?;
    let migration = dialect.diff(described, calculated, &SchemaFilter::default());
    assert!(
        dialect.migration_is_empty(&migration),
        "{}",
        dialect.migration_summary(&migration)
    );

    let described = api.api.schema_from_database(None).await?;
    let recreate = dialect.diff(dialect.empty_database_schema(), described, &SchemaFilter::default());
    let script = dialect.render_script(&recreate, &Default::default())?;
    assert!(script.contains("pg_catalog.numeric"), "{script}");
    api.raw_cmd("DROP TABLE legacy_unbounded").await;
    api.raw_cmd(&script).await;
    let recreated_types = api.database().query_raw(catalog_query, &[]).await?;
    let physical_types = |rows: quaint::prelude::ResultSet| {
        rows.into_iter()
            .map(|row| {
                (
                    row.get("attname").unwrap().as_str().unwrap().to_owned(),
                    row.get("physical_type").unwrap().as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(physical_types(original_types), physical_types(recreated_types));
    assert_eq!(api.introspect_dml().await?, dml);

    // Replaying DECIMAL without a precision would turn the amount into (10,0)
    // and reject this default. Check the exact value after a real insertion.
    api.raw_cmd("INSERT INTO legacy_unbounded(id) VALUES(2)").await;
    let row = api
        .database()
        .query_raw(
            "SELECT bare_varchar, bare_bpchar, CAST(amount AS TEXT) AS amount FROM legacy_unbounded",
            &[],
        )
        .await?
        .into_single()?;
    assert_eq!(row.get("bare_varchar").unwrap().as_str(), Some("kept"));
    assert_eq!(row.get("bare_bpchar").unwrap().as_str(), Some("tag"));
    assert_eq!(
        row.get("amount").unwrap().as_str(),
        Some("12345678901234567890.123456789")
    );
    Ok(())
}

#[test_connector(tags(KingbaseMysql))]
async fn full_column_text_and_blob_keys_introspect_to_valid_psl(api: &mut TestApi) -> TestResult {
    for (index, native_type) in [
        "TEXT",
        "TINYTEXT",
        "MEDIUMTEXT",
        "LONGTEXT",
        "BLOB",
        "TINYBLOB",
        "MEDIUMBLOB",
        "LONGBLOB",
    ]
    .into_iter()
    .enumerate()
    {
        for (shape, columns) in [("single", "value"), ("compound", "value, other")] {
            for kind in ["normal", "unique", "primary"] {
                let table = format!("key_{index}_{shape}_{kind}");
                let key = match kind {
                    "normal" => format!("CREATE INDEX {table}_ix ON {table}({columns});"),
                    "unique" => format!("CREATE UNIQUE INDEX {table}_ix ON {table}({columns});"),
                    _ => String::new(),
                };
                let id = if kind == "primary" {
                    format!(", PRIMARY KEY({columns})")
                } else {
                    ", id INT PRIMARY KEY".into()
                };
                api.raw_cmd(&format!(
                    "CREATE TABLE {table}(value {native_type} NOT NULL, other {native_type} NOT NULL {id}); {key}"
                ))
                .await;
            }
        }
    }
    // Parsing the complete introspected schema catches invalid native-key rules,
    // including default native types whose @db annotation is omitted.
    let schema = api.introspect().await?;
    let parsed = psl::parse_schema_without_extensions(&schema).unwrap();
    assert_eq!(parsed.db.walk_models().count(), 48);
    for model in parsed.db.walk_models() {
        if model.name().ends_with("primary") {
            assert!(model.primary_key().is_some(), "{}", model.name());
        } else {
            let indexes = model.indexes().collect::<Vec<_>>();
            assert_eq!(indexes.len(), 1, "{}", model.name());
            assert_eq!(indexes[0].is_unique(), model.name().ends_with("unique"));
        }
    }
    Ok(())
}

#[test_connector(tags(KingbaseMysql))]
async fn extended_native_parameters_introspect_to_valid_psl(api: &mut TestApi) -> TestResult {
    api.raw_cmd(
        "CREATE TABLE native_limits(id INT PRIMARY KEY, c CHAR(256), v VARCHAR(655350), \
         p DECIMAL(66,20), s DECIMAL(44,33), n DECIMAL(2,4), c0 CHAR(0), v0 VARCHAR(0), \
         max_char CHAR(10485760), max_varchar VARCHAR(10485760), max_decimal DECIMAL(1000,1000));",
    )
    .await;
    let schema = api.introspect().await?;
    psl::parse_schema_without_extensions(&schema).unwrap();
    let expected = expect![[r#"
        model native_limits {
          id          Int      @id
          c           String?  @db.Char(256)
          v           String?  @db.VarChar(655350)
          p           Decimal? @db.Decimal(66, 20)
          s           Decimal? @db.Decimal(44, 33)
          n           Decimal? @db.Decimal(4, 4)
          c0          String?  @db.Char(0)
          v0          String?  @db.VarChar(0)
          max_char    String?  @db.Char(10485760)
          max_varchar String?  @db.VarChar(10485760)
          max_decimal Decimal? @db.Decimal(1000, 1000)
        }
    "#]];
    expected.assert_eq(&api.introspect_dml().await?);
    Ok(())
}
