use crate::{
    migration_pair::MigrationPair,
    sql_migration::{AlterColumn, AlterEnum, AlterTable, RedefineTable, TableChange},
    sql_renderer::{Quoted, QuotedWithPrefix, SqlRenderer},
};
use itertools::Itertools;
use psl::builtin_connectors::{KingbaseOracleNumberArguments, KingbaseOracleType};
use sql_ddl::{IndexColumn, SortOrder, kingbase_oracle as ddl};
use sql_schema_describer::{
    self as sql, ColumnTypeFamily, DefaultKind, DefaultValue, ForeignKeyAction, PrismaValue, SQLSortOrder, SqlSchema,
    walkers::{
        EnumWalker, ForeignKeyWalker, IndexWalker, TableColumnWalker, TableWalker, UserDefinedTypeWalker, ViewWalker,
    },
};
use std::{borrow::Cow, fmt::Write as _};

/// DDL renderer for KingbaseES in Oracle compatibility mode.
///
/// Oracle-mode public types and `ALTER TABLE ... MODIFY` are emitted here.
/// KES enum evolution is implemented locally, independently of PG version rules.
#[derive(Debug, Default)]
pub(crate) struct KingbaseOracleRenderer;

impl SqlRenderer for KingbaseOracleRenderer {
    fn quote<'a>(&self, name: &'a str) -> Quoted<&'a str> {
        Quoted::OracleIdentifier(name)
    }

    fn render_add_foreign_key(&self, foreign_key: ForeignKeyWalker<'_>) -> String {
        ddl::AlterTable {
            table_name: &quoted_table(foreign_key.table()),
            clauses: vec![ddl::AlterTableClause::AddForeignKey(ddl::ForeignKey {
                constraint_name: foreign_key.constraint_name().map(Into::into),
                constrained_columns: foreign_key
                    .constrained_columns()
                    .map(|column| column.name().into())
                    .collect(),
                referenced_table: &quoted_table(foreign_key.referenced_table()),
                referenced_columns: foreign_key
                    .referenced_columns()
                    .map(|column| column.name().into())
                    .collect(),
                on_delete: render_foreign_key_action(foreign_key.on_delete_action()),
                on_update: render_foreign_key_action(foreign_key.on_update_action()),
            })],
        }
        .to_string()
    }

    fn render_alter_enum(&self, alter_enum: &AlterEnum, schemas: MigrationPair<&SqlSchema>) -> Vec<String> {
        render_oracle_alter_enum(alter_enum, schemas)
    }

    fn render_rename_index(&self, indexes: MigrationPair<IndexWalker<'_>>) -> Vec<String> {
        vec![format!(
            "ALTER INDEX {} RENAME TO {}",
            quoted_index(indexes.previous),
            self.quote(indexes.next.name())
        )]
    }

    fn render_alter_table(&self, alter_table: &AlterTable, schemas: MigrationPair<&SqlSchema>) -> Vec<String> {
        let tables = schemas.walk(alter_table.table_ids);
        let table = quoted_table(tables.previous);
        let mut statements = Vec::new();

        for change in &alter_table.changes {
            match change {
                TableChange::DropPrimaryKey => {
                    let primary_key = tables
                        .previous
                        .primary_key()
                        .expect("drop primary key without a primary key");
                    statements.push(format!(
                        "ALTER TABLE {table} DROP CONSTRAINT {}",
                        self.quote(owning_constraint_name(primary_key))
                    ));
                }
                TableChange::RenamePrimaryKey => {
                    let previous = tables
                        .previous
                        .primary_key()
                        .expect("rename primary key without a primary key");
                    let next = tables
                        .next
                        .primary_key()
                        .expect("rename primary key without a primary key");
                    statements.push(format!(
                        "ALTER TABLE {table} RENAME CONSTRAINT {} TO {}",
                        self.quote(owning_constraint_name(previous)),
                        self.quote(next.name())
                    ));
                }
                TableChange::AddPrimaryKey => {
                    let primary_key = tables
                        .next
                        .primary_key()
                        .expect("add primary key without a primary key");
                    let columns = primary_key.columns().map(|column| self.quote(column.name())).join(", ");
                    statements.push(format!(
                        "ALTER TABLE {table} ADD CONSTRAINT {} PRIMARY KEY ({columns})",
                        self.quote(primary_key.name())
                    ));
                }
                TableChange::AddColumn { column_id, .. } => {
                    let column = tables.next.walk(*column_id);
                    statements.extend(render_add_column(&table, column));
                }
                TableChange::DropColumn { column_id } => {
                    let column = tables.previous.walk(*column_id);
                    statements.push(
                        ddl::AlterTable {
                            table_name: &table,
                            clauses: vec![ddl::AlterTableClause::DropColumn(column.name().into())],
                        }
                        .to_string(),
                    );
                }
                TableChange::AlterColumn(AlterColumn { column_id, changes, .. }) => {
                    let columns = schemas.walk(*column_id);
                    statements.extend(render_alter_column(&table, columns, changes));
                }
                TableChange::DropAndRecreateColumn { column_id, .. } => {
                    let columns = schemas.walk(*column_id);
                    statements.push(
                        ddl::AlterTable {
                            table_name: &table,
                            clauses: vec![ddl::AlterTableClause::DropColumn(columns.previous.name().into())],
                        }
                        .to_string(),
                    );
                    statements.extend(render_add_column(&table, columns.next));
                }
            }
        }

        statements
    }

    fn render_create_enum(&self, create_enum: EnumWalker<'_>) -> Vec<String> {
        vec![create_enum_statement(
            &quoted_name(create_enum.explicit_namespace(), create_enum.name()).to_string(),
            create_enum.values(),
        )]
    }

    fn render_create_index(&self, index: IndexWalker<'_>) -> String {
        assert_ne!(
            index.index_type(),
            sql::IndexType::Fulltext,
            "Kingbase Oracle does not support Prisma full-text indexes"
        );

        // Oracle foreign keys may reference UNIQUE constraints, but not a
        // standalone unique index. Descending indexes cannot back constraints.
        if index.is_unique()
            && !index
                .columns()
                .any(|column| column.sort_order() == Some(SQLSortOrder::Desc))
        {
            return ddl::AlterTable {
                table_name: &quoted_table(index.table()),
                clauses: vec![ddl::AlterTableClause::AddUnique {
                    constraint_name: index.name().into(),
                    columns: index.column_names().map(Into::into).collect(),
                }],
            }
            .to_string();
        }
        ddl::CreateIndex {
            index_name: index.name().into(),
            table_name: &quoted_table(index.table()),
            columns: index
                .columns()
                .map(|column| IndexColumn {
                    name: column.as_column().name().into(),
                    length: None,
                    sort_order: column.sort_order().map(|order| match order {
                        SQLSortOrder::Asc => SortOrder::Asc,
                        SQLSortOrder::Desc => SortOrder::Desc,
                    }),
                    operator_class: None,
                })
                .collect(),
            is_unique: index.is_unique(),
        }
        .to_string()
    }

    fn render_create_table(&self, table: TableWalker<'_>) -> String {
        render_create_table_with_sequences(table, quoted_table(table), table.name())
    }

    fn render_create_table_as(&self, table: TableWalker<'_>, table_name: QuotedWithPrefix<&str>) -> String {
        let escape = |quoted| match quoted {
            #[cfg(feature = "kingbase-mysql")]
            Quoted::KingbaseMysqlIdentifier(name) => Quoted::OracleIdentifier(name),
            Quoted::Double(name)
            | Quoted::Single(name)
            | Quoted::Backticks(name)
            | Quoted::SquareBrackets(name)
            | Quoted::OracleIdentifier(name)
            | Quoted::OracleString(name) => Quoted::OracleIdentifier(name),
        };
        let table_name = QuotedWithPrefix(table_name.0.map(escape), escape(table_name.1));
        render_create_table_with_sequences(table, table_name, table.name())
    }

    fn render_drop_and_recreate_index(&self, indexes: MigrationPair<IndexWalker<'_>>) -> Vec<String> {
        vec![
            self.render_drop_index(None, indexes.previous),
            self.render_create_index(indexes.next),
        ]
    }

    fn render_drop_enum(&self, namespace: Option<&str>, dropped_enum: EnumWalker<'_>) -> Vec<String> {
        let enum_name = quoted_name(namespace, dropped_enum.name());
        vec![format!("DROP TYPE {enum_name}")]
    }

    fn render_drop_foreign_key(&self, _namespace: Option<&str>, foreign_key: ForeignKeyWalker<'_>) -> String {
        format!(
            "ALTER TABLE {} DROP CONSTRAINT IF EXISTS {}",
            quoted_table(foreign_key.table()),
            self.quote(foreign_key.constraint_name().expect("foreign key name is required"))
        )
    }

    fn render_drop_index(&self, namespace: Option<&str>, index: IndexWalker<'_>) -> String {
        use sql::kingbase_oracle::KingbaseOracleSchemaExt;
        let ext: &KingbaseOracleSchemaExt = index.schema.downcast_connector_data();
        if ext.owning_constraint_names.contains_key(&index.id) {
            return format!(
                "ALTER TABLE {} DROP CONSTRAINT {}",
                quoted_table(index.table()),
                self.quote(owning_constraint_name(index))
            );
        }
        let index_name = quoted_name(namespace.or_else(|| index.table().explicit_namespace()), index.name());
        format!("DROP INDEX {index_name}")
    }

    fn render_redefine_tables(&self, tables: &[RedefineTable], schemas: MigrationPair<&SqlSchema>) -> Vec<String> {
        let mut statements = Vec::new();

        for redefine_table in tables {
            let tables = schemas.walk(redefine_table.table_ids);
            let temporary_name = format!("_prisma_new_{}", tables.next.name());
            let temporary_table = quoted_name(tables.next.explicit_namespace(), temporary_name.as_str());
            statements.push(render_create_table_with_sequences(
                tables.next,
                temporary_table,
                &temporary_name,
            ));

            let columns = redefine_table
                .column_pairs
                .iter()
                .map(|(column_ids, _, _)| self.quote(schemas.walk(*column_ids).next.name()).to_string())
                .join(", ");
            if !columns.is_empty() {
                statements.push(format!(
                    "INSERT INTO {temporary_table} ({columns}) SELECT {columns} FROM {}",
                    quoted_table(tables.previous)
                ));
            }

            statements.push(format!("DROP TABLE {} CASCADE", quoted_table(tables.previous)));
            statements.push(self.render_rename_table(
                tables.next.explicit_namespace(),
                &temporary_name,
                tables.next.name(),
            ));

            for index in tables.next.indexes().filter(|index| !index.is_primary_key()) {
                statements.push(self.render_create_index(index));
            }
            for foreign_key in tables.next.foreign_keys() {
                statements.push(self.render_add_foreign_key(foreign_key));
            }
        }

        statements
    }

    fn render_rename_table(&self, namespace: Option<&str>, name: &str, new_name: &str) -> String {
        ddl::AlterTable {
            table_name: &quoted_name(namespace, name),
            clauses: vec![ddl::AlterTableClause::RenameTo(new_name.into())],
        }
        .to_string()
    }

    fn render_drop_view(&self, namespace: Option<&str>, view: ViewWalker<'_>) -> String {
        format!("DROP VIEW {}", quoted_name(namespace, view.name()))
    }

    fn render_drop_user_defined_type(&self, _namespace: Option<&str>, _udt: &UserDefinedTypeWalker<'_>) -> String {
        unreachable!("Kingbase Oracle does not support Prisma extension types")
    }

    fn render_rename_foreign_key(&self, fks: MigrationPair<ForeignKeyWalker<'_>>) -> String {
        format!(
            "ALTER TABLE {} RENAME CONSTRAINT {} TO {}",
            quoted_table(fks.next.table()),
            self.quote(fks.previous.constraint_name().expect("foreign key name is required")),
            self.quote(fks.next.constraint_name().expect("foreign key name is required")),
        )
    }

    fn render_create_namespace(&self, namespace: sql::NamespaceWalker<'_>) -> Vec<String> {
        vec![format!("CREATE SCHEMA IF NOT EXISTS {}", self.quote(namespace.name()))]
    }
}

fn create_enum_statement<'a>(name: &str, values: impl Iterator<Item = &'a str>) -> String {
    ddl::CreateEnum {
        enum_name: &name,
        variants: values.map(Into::into).collect(),
    }
    .to_string()
}

/// Oracle 19c has no schema enum type. Use the documented KES enum interface,
/// including an atomic replacement when labels are removed; no PG version policy.
fn render_oracle_alter_enum(alter: &AlterEnum, schemas: MigrationPair<&SqlSchema>) -> Vec<String> {
    let enums = schemas.walk(alter.id);
    let old_name = quoted_name(enums.previous.explicit_namespace(), enums.previous.name()).to_string();
    // A newly added value cannot be used until ADD VALUE commits. A complete
    // migration is submitted as one script, so defaults in existing/new columns
    // must instead use a replacement type whose labels are immediately usable.
    let default_needs_new_value = schemas.next.walk_table_columns().any(|column| {
        !alter.external_tables.next.contains(&column.table().id)
            && column
                .column_type_family_as_enum()
                .is_some_and(|enm| enm.id == enums.next.id)
            && column.default().is_some_and(|default| match default.kind() {
                DefaultKind::Value(PrismaValue::Enum(value) | PrismaValue::String(value)) => {
                    alter.created_variants.contains(value)
                }
                // Do not guess which labels an arbitrary SQL expression uses.
                DefaultKind::DbGenerated(_) => true,
                _ => false,
            })
    });
    if alter.dropped_variants.is_empty() && !default_needs_new_value {
        return alter
            .created_variants
            .iter()
            .map(|value| format!("ALTER TYPE {old_name} ADD VALUE {}", Quoted::OracleString(value)))
            .collect();
    }
    // A fixed hash makes repeated diffs identical. Probe the known type names
    // as well: a deterministic name must not collide with a user enum or UDT.
    let hash = std::iter::once(enums.previous.namespace().unwrap_or_default())
        .chain(std::iter::once(enums.previous.name()))
        .chain(enums.previous.values())
        .chain(std::iter::once("->"))
        .chain(enums.next.values())
        .flat_map(|part| part.bytes().chain([0xff]))
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    let mut collision = 0_u32;
    let (new_local, old_local) = loop {
        let suffix = if collision == 0 {
            format!("{hash:016x}")
        } else {
            format!("{hash:016x}_{collision}")
        };
        let new_local = format!("_prisma_enum_new_{suffix}");
        let old_local = format!("_prisma_enum_old_{suffix}");
        let occupied = [schemas.previous, schemas.next].into_iter().any(|schema| {
            schema
                .enum_walkers()
                .any(|enm| enm.name() == new_local || enm.name() == old_local)
                || schema
                    .table_walkers()
                    .any(|table| table.name() == new_local || table.name() == old_local)
                || schema
                    .view_walkers()
                    .any(|view| view.name() == new_local || view.name() == old_local)
                || schema.get_user_defined_type(&new_local).is_some()
                || schema.get_user_defined_type(&old_local).is_some()
        });
        if !occupied {
            break (new_local, old_local);
        }
        collision += 1;
    };
    let new_name = quoted_name(enums.next.explicit_namespace(), new_local.as_str()).to_string();
    let retired_name = quoted_name(enums.previous.explicit_namespace(), old_local.as_str()).to_string();
    let mut sql = vec![
        "BEGIN".to_owned(),
        create_enum_statement(&new_name, enums.next.values()),
    ];
    // Enum OIDs change during replacement, including on otherwise unchanged
    // FK columns. Release all affected FKs before converting either endpoint.
    let affected_fks: Vec<_> = schemas
        .previous
        .walk_foreign_keys()
        .filter(|fk| !alter.external_tables.previous.contains(&fk.table().id))
        .filter(|fk| {
            fk.constrained_columns().chain(fk.referenced_columns()).any(|column| {
                column
                    .column_type_family_as_enum()
                    .is_some_and(|enm| enm.id == enums.previous.id)
            })
        })
        .collect();
    let renderer = KingbaseOracleRenderer;
    for fk in &affected_fks {
        sql.push(renderer.render_drop_foreign_key(None, *fk));
    }
    for (previous, _) in alter.previous_usages_as_default.iter().filter(|(previous, _)| {
        !alter
            .external_tables
            .previous
            .contains(&schemas.previous.walk(*previous).table().id)
    }) {
        let column = schemas.previous.walk(*previous);
        sql.push(format!(
            "ALTER TABLE {} MODIFY {} DEFAULT NULL",
            quoted_table(column.table()),
            Quoted::OracleIdentifier(column.name())
        ));
    }
    // Only existing columns that survive this migration can be converted here.
    for column in schemas.previous.walk_table_columns().filter(|column| {
        !alter.external_tables.previous.contains(&column.table().id)
            && column
                .column_type_family_as_enum()
                .is_some_and(|enm| enm.id == enums.previous.id)
    }) {
        let table = column.table();
        let survives = schemas
            .next
            .table_walkers()
            .find(|next| next.name() == table.name() && next.namespace() == table.namespace())
            .and_then(|next| next.column(column.name()))
            .is_some_and(|next| {
                next.column_type_family_as_enum()
                    .is_some_and(|enm| enm.id == enums.next.id)
            });
        if survives {
            sql.push(format!(
                "ALTER TABLE {} ALTER COLUMN {} TYPE {new_name} USING (CAST(CAST({} AS TEXT) AS {new_name}))",
                quoted_table(table),
                Quoted::OracleIdentifier(column.name()),
                Quoted::OracleIdentifier(column.name())
            ));
        } else {
            sql.push(format!(
                "ALTER TABLE {} ALTER COLUMN {} TYPE TEXT USING (CAST({} AS TEXT))",
                quoted_table(table),
                Quoted::OracleIdentifier(column.name()),
                Quoted::OracleIdentifier(column.name())
            ));
        }
    }
    sql.push(format!(
        "ALTER TYPE {old_name} RENAME TO {}",
        Quoted::OracleIdentifier(old_local.as_str())
    ));
    sql.push(format!(
        "ALTER TYPE {new_name} RENAME TO {}",
        Quoted::OracleIdentifier(enums.next.name())
    ));
    sql.push(format!("DROP TYPE {retired_name}"));
    for (previous, next) in alter.previous_usages_as_default.iter().filter(|(previous, _)| {
        !alter
            .external_tables
            .previous
            .contains(&schemas.previous.walk(*previous).table().id)
    }) {
        if let Some(next) = next.and_then(|id| schemas.next.walk(id).default()) {
            let column = schemas.previous.walk(*previous);
            sql.push(format!(
                "ALTER TABLE {} MODIFY {} DEFAULT {}",
                quoted_table(column.table()),
                Quoted::OracleIdentifier(column.name()),
                render_default(next.inner())
            ));
        }
    }
    // Restore the previous constraint when both endpoint columns still use
    // this enum. Ordinary migration steps can subsequently rename, replace or
    // remove it. Retiring columns must not regain incompatible constraints.
    for fk in affected_fks {
        let columns_survive = fk.constrained_columns().chain(fk.referenced_columns()).all(|column| {
            schemas
                .next
                .table_walkers()
                .find(|t| t.name() == column.table().name() && t.namespace() == column.table().namespace())
                .and_then(|t| t.column(column.name()))
                .is_some_and(|next| {
                    if column
                        .column_type_family_as_enum()
                        .is_some_and(|enm| enm.id == enums.previous.id)
                    {
                        next.column_type_family_as_enum()
                            .is_some_and(|enm| enm.id == enums.next.id)
                    } else {
                        true
                    }
                })
        });
        if columns_survive {
            sql.push(renderer.render_add_foreign_key(fk));
        }
    }
    sql.push("COMMIT".to_owned());
    sql
}

fn render_alter_column(
    table: &QuotedWithPrefix<&str>,
    columns: MigrationPair<TableColumnWalker<'_>>,
    changes: &crate::sql_schema_differ::ColumnChanges,
) -> Vec<String> {
    let column_name = Quoted::OracleIdentifier(columns.previous.name());
    let mut statements = Vec::new();
    let ext: &sql::kingbase_oracle::KingbaseOracleSchemaExt = columns.previous.schema.downcast_connector_data();
    let generation = ext.column_generations.get(&columns.previous.id);
    let removing_identity = changes.autoincrement_changed()
        && !columns.next.is_autoincrement()
        && matches!(generation, Some(sql::kingbase_oracle::ColumnGeneration::Identity));
    if removing_identity {
        statements.push(format!("ALTER TABLE {table} ALTER COLUMN {column_name} DROP IDENTITY"));
    }

    if changes.type_changed() {
        // R2 keeps native IDENTITY only on integer-family columns. The
        // ordinary Oracle BigInt mapping (NUMBER) is not accepted here.
        let column_type = if super::schema_differ::uses_native_bigint_for_type_change(columns) {
            Cow::Borrowed("BIGINT")
        } else {
            render_column_type(columns.next)
        };
        statements.push(format!("ALTER TABLE {table} MODIFY ({column_name} {column_type})"));
    }

    if changes.default_changed() {
        match columns.next.default() {
            Some(default) if !matches!(default.kind(), DefaultKind::DbGenerated(None)) => statements.push(format!(
                "ALTER TABLE {table} MODIFY {column_name} DEFAULT {}",
                render_default(default.inner())
            )),
            _ => statements.push(format!("ALTER TABLE {table} MODIFY {column_name} DEFAULT NULL")),
        }
    }

    if changes.arity_changed() {
        let nullability = if columns.next.arity().is_required() {
            "NOT NULL"
        } else {
            "NULL"
        };
        statements.push(format!("ALTER TABLE {table} MODIFY ({column_name} {nullability})"));
    }

    if changes.autoincrement_changed() {
        if columns.next.is_autoincrement() {
            let sequence_name = quoted_sequence(columns.next, columns.next.table().name());
            // Keep calibration and installing the default atomic for schema
            // push as well as script execution. The table lock prevents writes
            // between reading MAX and enabling the generated default.
            let commands = [
                format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE"),
                format!("CREATE SEQUENCE {sequence_name}"),
                format!(
                    "SELECT sys_catalog.setval({}, CAST(GREATEST(COALESCE(MAX(CAST({column_name} AS NUMERIC)), 0) + 1, 1) AS BIGINT), false) FROM {table}",
                    Quoted::OracleString(&sequence_name)
                ),
                format!(
                    "ALTER TABLE {table} MODIFY {column_name} DEFAULT nextval({})",
                    Quoted::OracleString(&sequence_name)
                ),
                format!("ALTER SEQUENCE {sequence_name} OWNED BY {table}.{column_name}"),
            ];
            let body = format!(
                "BEGIN\n{}\nEND;",
                commands
                    .iter()
                    .map(|sql| format!("EXECUTE IMMEDIATE {};", Quoted::OracleString(sql)))
                    .join("\n")
            );
            statements.push(body);
        } else {
            // A simultaneous default change (e.g. autoincrement() -> 3) above
            // must survive removing the old sequence.
            if !changes.default_changed() && !removing_identity {
                statements.push(format!("ALTER TABLE {table} MODIFY {column_name} DEFAULT NULL"));
            }
            if let Some(sql::kingbase_oracle::ColumnGeneration::OwnedSequence {
                namespace,
                name,
                shared,
            }) = generation
            {
                let sequence = quoted_name(Some(namespace), name);
                statements.push(if *shared {
                    format!("ALTER SEQUENCE {sequence} OWNED BY NONE")
                } else {
                    format!("DROP SEQUENCE {sequence}")
                });
            }
        }
    }

    statements
}

fn render_create_table_with_sequences(
    table: TableWalker<'_>,
    table_name: QuotedWithPrefix<&str>,
    sequence_table_name: &str,
) -> String {
    let create_table = ddl::CreateTable {
        table_name: &table_name,
        columns: table
            .columns()
            .map(|column| render_column(column, sequence_table_name))
            .collect(),
        primary_key: table.primary_key().map(|primary_key| ddl::PrimaryKey {
            constraint_name: primary_key.name().into(),
            columns: primary_key.columns().map(|column| column.name().into()).collect(),
        }),
    }
    .to_string();
    let mut statements = table
        .columns()
        .filter(|column| column.is_autoincrement())
        .map(|column| render_create_sequence(column, sequence_table_name))
        .collect::<Vec<_>>();

    statements.push(create_table);
    statements.extend(
        table
            .columns()
            .filter(|column| column.is_autoincrement())
            .map(|column| render_own_sequence(column, &table_name, sequence_table_name)),
    );

    statements.join(";\n")
}

fn render_add_column(table: &QuotedWithPrefix<&str>, column: TableColumnWalker<'_>) -> Vec<String> {
    let mut statements = Vec::new();

    if column.is_autoincrement() {
        statements.push(render_create_sequence(column, column.table().name()));
    }

    statements.push(
        ddl::AlterTable {
            table_name: table,
            clauses: vec![ddl::AlterTableClause::AddColumn(render_column(
                column,
                column.table().name(),
            ))],
        }
        .to_string(),
    );

    if column.is_autoincrement() {
        statements.push(render_own_sequence(column, table, column.table().name()));
    }

    statements
}

fn render_column<'a>(column: TableColumnWalker<'a>, sequence_table_name: &str) -> ddl::Column<'a> {
    let default = if column.is_autoincrement() {
        let sequence = quoted_sequence(column, sequence_table_name);
        Some(format!("nextval({})", ddl::OracleString(&sequence)).into())
    } else {
        column
            .default()
            .filter(|default| {
                !matches!(
                    default.kind(),
                    DefaultKind::DbGenerated(None) | DefaultKind::Sequence(_)
                )
            })
            .map(|default| render_default(default.inner()))
    };
    ddl::Column {
        name: column.name().into(),
        r#type: render_column_type(column),
        not_null: column.arity().is_required(),
        default,
    }
}

fn render_column_type(column: TableColumnWalker<'_>) -> Cow<'static, str> {
    if let Some(enm) = column.column_type_family_as_enum() {
        return quoted_name(enm.explicit_namespace(), enm.name()).to_string().into();
    }

    if let ColumnTypeFamily::Unsupported(description) = &column.column_type().family {
        return description.to_owned().into();
    }

    let native_type = column
        .column_native_type::<KingbaseOracleType>()
        .expect("missing Kingbase Oracle native type in renderer");

    optional_argument_type(native_type)
}

fn optional_argument_type(native_type: &KingbaseOracleType) -> Cow<'static, str> {
    fn optional_argument(prefix: &str, argument: Option<u32>) -> Cow<'static, str> {
        match argument {
            Some(argument) => format!("{prefix}({argument})").into(),
            None => prefix.to_owned().into(),
        }
    }

    match native_type {
        KingbaseOracleType::Number(KingbaseOracleNumberArguments::Unspecified) => "NUMBER".into(),
        KingbaseOracleType::Number(KingbaseOracleNumberArguments::Precision(precision)) => {
            format!("NUMBER({precision})").into()
        }
        KingbaseOracleType::Number(KingbaseOracleNumberArguments::PrecisionAndScale(precision, scale)) => {
            format!("NUMBER({precision},{scale})").into()
        }
        KingbaseOracleType::TinyInt => "TINYINT".into(),
        KingbaseOracleType::BinaryInteger => "sys.binary_integer".into(),
        KingbaseOracleType::Float(precision) => optional_argument("FLOAT", *precision),
        KingbaseOracleType::BinaryFloat => "BINARY_FLOAT".into(),
        KingbaseOracleType::BinaryDouble => "BINARY_DOUBLE".into(),
        KingbaseOracleType::Char(length) => optional_argument("CHAR", *length),
        KingbaseOracleType::VarChar2(length) => optional_argument("VARCHAR2", *length),
        KingbaseOracleType::CharByte(length) => format!("CHAR({length} BYTE)").into(),
        KingbaseOracleType::VarChar2Byte(length) => format!("VARCHAR2({length} BYTE)").into(),
        KingbaseOracleType::RowId => "ROWID".into(),
        KingbaseOracleType::URowId(length) => optional_argument("UROWID", *length),
        KingbaseOracleType::NChar(length) => optional_argument("NCHAR", *length),
        KingbaseOracleType::NVarChar2(length) => optional_argument("NVARCHAR2", *length),
        KingbaseOracleType::Clob => "CLOB".into(),
        KingbaseOracleType::NClob => "NCLOB".into(),
        KingbaseOracleType::Blob => "BLOB".into(),
        KingbaseOracleType::Date => "DATE".into(),
        KingbaseOracleType::Timestamp(precision) => optional_argument("TIMESTAMP", *precision),
        KingbaseOracleType::TimestampTz(precision) => match precision {
            Some(precision) => format!("TIMESTAMP({precision}) WITH TIME ZONE").into(),
            None => "TIMESTAMP WITH TIME ZONE".into(),
        },
        KingbaseOracleType::TimestampLocalTz(precision) => match precision {
            Some(precision) => format!("TIMESTAMP({precision}) WITH LOCAL TIME ZONE").into(),
            None => "TIMESTAMP WITH LOCAL TIME ZONE".into(),
        },
        KingbaseOracleType::Boolean => "BOOLEAN".into(),
        KingbaseOracleType::Json => "JSON".into(),
        KingbaseOracleType::Uuid => "UUID".into(),
        KingbaseOracleType::Xml => "XML".into(),
    }
}

fn render_default(default: &DefaultValue) -> Cow<'_, str> {
    match default.kind() {
        DefaultKind::DbGenerated(Some(value)) => value.as_str().into(),
        DefaultKind::DbGenerated(None) | DefaultKind::Sequence(_) => Cow::Borrowed(""),
        DefaultKind::Now => Cow::Borrowed("CURRENT_TIMESTAMP"),
        DefaultKind::UniqueRowid => unreachable!("Kingbase Oracle does not support unique_rowid()"),
        DefaultKind::Value(PrismaValue::String(value) | PrismaValue::Enum(value) | PrismaValue::Json(value)) => {
            format!("'{}'", value.replace('\'', "''")).into()
        }
        DefaultKind::Value(PrismaValue::DateTime(value)) => Quoted::OracleString(value).to_string().into(),
        DefaultKind::Value(PrismaValue::Bytes(value)) => {
            let mut encoded = String::with_capacity(value.len() * 2);
            for byte in value {
                write!(encoded, "{byte:02x}").unwrap();
            }
            format!("decoding({}, 'hex')", Quoted::OracleString(&encoded)).into()
        }
        DefaultKind::Value(value) => value.to_string().into(),
    }
}

fn render_foreign_key_action(action: ForeignKeyAction) -> ddl::ForeignKeyAction {
    match action {
        ForeignKeyAction::Cascade => ddl::ForeignKeyAction::Cascade,
        ForeignKeyAction::NoAction => ddl::ForeignKeyAction::NoAction,
        ForeignKeyAction::Restrict => ddl::ForeignKeyAction::Restrict,
        ForeignKeyAction::SetDefault => ddl::ForeignKeyAction::SetDefault,
        ForeignKeyAction::SetNull => ddl::ForeignKeyAction::SetNull,
    }
}

fn quoted_name<'a>(namespace: Option<&'a str>, name: &'a str) -> QuotedWithPrefix<&'a str> {
    QuotedWithPrefix(namespace.map(Quoted::OracleIdentifier), Quoted::OracleIdentifier(name))
}

fn quoted_table(table: TableWalker<'_>) -> QuotedWithPrefix<&str> {
    quoted_name(table.explicit_namespace(), table.name())
}

fn quoted_index(index: IndexWalker<'_>) -> QuotedWithPrefix<&str> {
    quoted_name(index.table().explicit_namespace(), index.name())
}

fn owning_constraint_name(index: IndexWalker<'_>) -> &str {
    let ext: &sql::kingbase_oracle::KingbaseOracleSchemaExt = index.schema.downcast_connector_data();
    ext.owning_constraint_names
        .get(&index.id)
        .map(String::as_str)
        .unwrap_or_else(|| index.name())
}

pub(super) fn sequence_name(table_name: &str, column_name: &str) -> String {
    let name = format!("{table_name}_{column_name}_seq");
    let ambiguous_boundary = table_name.contains('_') || column_name.contains('_');
    if !ambiguous_boundary && name.len() <= 63 && name == name.to_lowercase() {
        return name;
    }
    let input = if ambiguous_boundary {
        // The separator is not legal inside an identifier, so sale_item.id
        // cannot hash to the same input as sale.item_id.
        format!("{table_name}\0{column_name}")
    } else {
        name.clone()
    };
    let hash = input.bytes().fold(0xcbf29ce484222325_u64, |state, byte| {
        (state ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    let mut prefix = name.to_lowercase();
    while prefix.len() > 40 {
        prefix.pop();
    }
    format!("{prefix}_{hash:016x}")
}

fn quoted_sequence(column: TableColumnWalker<'_>, table_name: &str) -> String {
    let sequence_name = sequence_name(table_name, column.name());
    quoted_name(column.table().explicit_namespace(), &sequence_name).to_string()
}

fn render_create_sequence(column: TableColumnWalker<'_>, table_name: &str) -> String {
    format!("CREATE SEQUENCE {}", quoted_sequence(column, table_name))
}

fn render_own_sequence(
    column: TableColumnWalker<'_>,
    table_name: &QuotedWithPrefix<&str>,
    sequence_table_name: &str,
) -> String {
    format!(
        "ALTER SEQUENCE {} OWNED BY {table_name}.{}",
        quoted_sequence(column, sequence_table_name),
        Quoted::OracleIdentifier(column.name())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_sequence_names_preserve_component_boundaries() {
        let a = sequence_name("sale_item", "id");
        let b = sequence_name("sale", "item_id");
        assert_ne!(a, b);
        assert_eq!(a, sequence_name("sale_item", "id"));
        assert_eq!(sequence_name("sale", "id"), "sale_id_seq");
        for (table, column) in [
            ("长".repeat(50), "列".repeat(30)),
            ("MixedCase".into(), "field".into()),
            ("x".repeat(63), "id".into()),
        ] {
            let name = sequence_name(&table, &column);
            assert!(name.len() <= 63, "{name}");
            assert_eq!(name, name.to_lowercase());
        }
    }

    #[test]
    fn enum_replacement_names_are_stable_and_avoid_existing_types() {
        let mut previous = SqlSchema::default();
        let ns = previous.push_namespace("public".into());
        let id = previous.push_enum(ns, "State".into(), None);
        previous.push_enum_variant(id, "A".into());
        previous.push_enum_variant(id, "B".into());
        let mut next = SqlSchema::default();
        let next_ns = next.push_namespace("public".into());
        let next_id = next.push_enum(next_ns, "State".into(), None);
        next.push_enum_variant(next_id, "A".into());
        let alter = AlterEnum {
            external_tables: Default::default(),
            id: MigrationPair::new(id, next_id),
            created_variants: vec![],
            dropped_variants: vec!["B".into()],
            previous_usages_as_default: vec![],
        };
        let render = |previous: &SqlSchema, next: &SqlSchema| {
            KingbaseOracleRenderer.render_alter_enum(&alter, MigrationPair::new(previous, next))
        };
        let first = render(&previous, &next);
        assert_eq!(first, render(&previous, &next));
        let name = first[1]
            .split('"')
            .find(|part| part.starts_with("_prisma_enum_new_"))
            .unwrap();
        assert!(name.starts_with("_prisma_enum_new_"), "{name}");
        previous.push_enum(ns, name.into(), None);
        let second = render(&previous, &next);
        assert_ne!(first[1], second[1]);
        assert_eq!(second, render(&previous, &next));
        assert!(second[1].contains(&format!("{name}_1")), "{second:?}");
        let row_type = second[1]
            .split('"')
            .find(|part| part.starts_with("_prisma_enum_new_"))
            .unwrap();
        next.push_table(row_type.into(), next_ns, None);
        let third = render(&previous, &next);
        assert_ne!(second[1], third[1]);
        assert_eq!(third, render(&previous, &next));
    }

    #[test]
    fn enum_replacement_excludes_external_tables_present_or_absent_in_target() {
        use psl::parser_database::NoExtensionTypes;
        use schema_connector::{SchemaDialect, SchemaFilter};
        let dialect = crate::SqlSchemaDialect::kingbase_oracle();
        let calculate = |body: &str| {
            dialect
                .schema_from_datamodel(
                    vec![(
                        "schema.prisma".into(),
                        format!("datasource db {{\n provider = \"kingbase-oracle\"\n}}\n{body}").into(),
                    )],
                    Some("public"),
                    &NoExtensionTypes,
                )
                .unwrap()
        };
        let managed = "model Managed {\n id Int @id\n state Status @unique\n}";
        let external = "model ext_audit {\n id Int @id\n state Status @default(A)\n}";
        let before = format!("enum Status {{\n A\n B\n}}\n{managed}\n{external}");
        let filter = SchemaFilter {
            external_tables: vec!["public.ext_audit".into()],
            external_enums: vec![],
        };
        for external in [external, ""] {
            let after = format!("enum Status {{\n A\n}}\n{managed}\n{external}");
            let migration = dialect.diff(calculate(&before), calculate(&after), &filter);
            let script = dialect.render_script(&migration, &Default::default()).unwrap();
            assert!(
                script.contains("ALTER TABLE \"Managed\" ALTER COLUMN \"state\""),
                "{script}"
            );
            assert!(!script.contains("ext_audit"), "{script}");
        }
    }

    #[test]
    fn native_integer_widening_preserves_identity_and_number_mappings() {
        use psl::parser_database::NoExtensionTypes;
        use schema_connector::SchemaDialect;

        let dialect = crate::SqlSchemaDialect::kingbase_oracle();
        let calculate = |scalar: &str, auto: bool| {
            let default = if auto { "@default(autoincrement())" } else { "" };
            dialect.schema_from_datamodel(
                vec![("schema.prisma".into(), format!(
                    "datasource db {{\n provider = \"kingbase-oracle\"\n}}\nmodel Item {{\n id {scalar} @id {default}\n}}"
                ).into())], None, &NoExtensionTypes,
            ).unwrap()
        };
        for (identity, keep_auto, target, expected_type) in [
            (true, true, "BigInt", "BIGINT"),
            (false, true, "BigInt", "NUMBER(19,0)"),
            (true, false, "BigInt", "NUMBER(19,0)"),
            (true, true, "BigInt @db.Number(18,0)", "NUMBER(18,0)"),
        ] {
            let mut previous = *crate::database_schema::SqlDatabaseSchema::from_erased(calculate("Int", true));
            if identity {
                let column = previous.describer_schema.walk_table_columns().next().unwrap().id;
                previous
                    .describer_schema
                    .downcast_connector_data_mut::<sql::kingbase_oracle::KingbaseOracleSchemaExt>()
                    .column_generations
                    .insert(column, sql::kingbase_oracle::ColumnGeneration::Identity);
            }
            let migration = dialect.diff(previous.into(), calculate(target, keep_auto), &Default::default());
            let script = dialect.render_script(&migration, &Default::default()).unwrap();
            assert!(script.contains(&format!("MODIFY (\"id\" {expected_type})")), "{script}");
            assert_eq!(script.contains("DROP IDENTITY"), identity && !keep_auto, "{script}");
            if identity && !keep_auto {
                assert!(
                    !script.contains("CREATE SEQUENCE") && !script.contains("DO "),
                    "{script}"
                );
            }
            if expected_type == "BIGINT" {
                assert!(!script.contains("DROP CONSTRAINT"), "{script}");
            }
            if keep_auto {
                assert!(
                    !script.contains("DEFAULT NULL") && !script.contains("CREATE SEQUENCE"),
                    "{script}"
                );
            }
        }

        let migration = dialect.diff(calculate("Int", false), calculate("Int", true), &Default::default());
        let script = dialect.render_script(&migration, &Default::default()).unwrap();
        assert!(script.contains("BEGIN\nEXECUTE IMMEDIATE 'LOCK TABLE"), "{script}");
        assert!(script.contains("MODIFY \"id\" DEFAULT nextval("), "{script}");
        assert!(!script.contains("DO '"), "{script}");
    }

    #[test]
    fn ddl_layout_preserves_migration_scripts() {
        use psl::parser_database::NoExtensionTypes;
        use schema_connector::SchemaDialect;

        let dialect = crate::SqlSchemaDialect::kingbase_oracle();
        let datasource = "datasource db {\n provider = \"kingbase-oracle\"\n}\n";
        let models = r#"
enum Status {
  READY
  DONE
}
model Parent {
  id Int @id @default(autoincrement())
  name String @default("O'Reilly\\path") @map("na\"me")
  state Status @default(READY)
  children Child[]
  @@map("Pa\"rent")
  @@index([name(sort: Desc)], map: "name\"index")
}
model Child {
  id Int @id
  parentId Int
  parent Parent @relation(fields: [parentId], references: [id], onDelete: Cascade, map: "fk\"parent")
  code String? @unique(map: "code\"unique")
}
"#;
        let source = format!("{datasource}{models}");
        let calculate = |source: String| {
            dialect
                .schema_from_datamodel(
                    vec![("schema.prisma".into(), source.into())],
                    Some("public"),
                    &NoExtensionTypes,
                )
                .unwrap()
        };
        let target = source
            .replace("@default(\"O'Reilly\\\\path\")", "@default(\"changed\")")
            .replace("code String?", "code String");
        let create = dialect.diff(
            calculate(datasource.into()),
            calculate(source.clone()),
            &Default::default(),
        );
        let alter = dialect.diff(calculate(source), calculate(target), &Default::default());
        let create =
            crate::apply_migration::render_script(&create, &Default::default(), &KingbaseOracleRenderer).unwrap();
        let alter =
            crate::apply_migration::render_script(&alter, &Default::default(), &KingbaseOracleRenderer).unwrap();
        let scripts = format!("{create}\n{alter}");
        expect_test::expect![[r#"
-- CreateEnum
CREATE TYPE "Status" AS ENUM ('READY', 'DONE');

-- CreateTable
CREATE SEQUENCE "pa""rent_id_seq_16d279fb84efd911";
CREATE TABLE "Pa""rent" (
    "id" NUMBER(10,0) DEFAULT nextval('"pa""rent_id_seq_16d279fb84efd911"') NOT NULL,
    "na""me" VARCHAR2(4000) DEFAULT 'O''Reilly\path' NOT NULL,
    "state" "Status" DEFAULT 'READY' NOT NULL,
    CONSTRAINT "Pa""rent_pkey" PRIMARY KEY ("id")
);
ALTER SEQUENCE "pa""rent_id_seq_16d279fb84efd911" OWNED BY "Pa""rent"."id";

-- CreateTable
CREATE TABLE "Child" (
    "id" NUMBER(10,0) NOT NULL,
    "parentId" NUMBER(10,0) NOT NULL,
    "code" VARCHAR2(4000),
    CONSTRAINT "Child_pkey" PRIMARY KEY ("id")
);

-- CreateIndex
CREATE INDEX "name""index" ON "Pa""rent" ("na""me" DESC);

-- CreateIndex
ALTER TABLE "Child" ADD CONSTRAINT "code""unique" UNIQUE ("code");

-- AddForeignKey
ALTER TABLE "Child" ADD CONSTRAINT "fk""parent" FOREIGN KEY ("parentId") REFERENCES "Pa""rent" ("id") ON DELETE CASCADE ON UPDATE CASCADE;

-- AlterTable
ALTER TABLE "Pa""rent" MODIFY "na""me" DEFAULT 'changed';

-- AlterTable
ALTER TABLE "Child" MODIFY ("code" NOT NULL);
"#]].assert_eq(&scripts);
    }

    #[test]
    fn drops_the_actual_owning_constraint_instead_of_the_index_name() {
        use sql::kingbase_oracle::KingbaseOracleSchemaExt;
        let mut schema = SqlSchema::default();
        let table = schema.push_table("items".into(), Default::default(), None);
        let owned = schema.push_unique_constraint(table, "supporting_index".into());
        let standalone = schema.push_unique_constraint(table, "standalone_unique".into());
        let mut ext = KingbaseOracleSchemaExt::default();
        ext.owning_constraint_names.insert(owned, "actual_constraint".into());
        schema.set_connector_data(Box::new(ext));
        let renderer = KingbaseOracleRenderer;
        assert_eq!(
            renderer.render_drop_index(None, schema.walk(owned)),
            "ALTER TABLE \"items\" DROP CONSTRAINT \"actual_constraint\""
        );
        assert_eq!(
            renderer.render_drop_index(None, schema.walk(standalone)),
            "DROP INDEX \"standalone_unique\""
        );
    }

    #[test]
    fn multiple_enum_additions_do_not_inherit_postgresql_version_advice() {
        let mut previous = SqlSchema::default();
        let ns = previous.push_namespace("public".into());
        let old = previous.push_enum(ns, "State".into(), None);
        previous.push_enum_variant(old, "old".into());
        let mut next = previous.clone();
        next.push_enum_variant(old, "new1".into());
        next.push_enum_variant(old, "new2".into());
        let alter = AlterEnum {
            external_tables: Default::default(),
            id: MigrationPair::new(old, old),
            created_variants: vec!["new1".into(), "new2".into()],
            dropped_variants: vec![],
            previous_usages_as_default: vec![],
        };
        let statements = KingbaseOracleRenderer.render_alter_enum(&alter, MigrationPair::new(&previous, &next));
        assert_eq!(statements.len(), 2);
        assert!(
            statements
                .iter()
                .all(|s| s.starts_with("ALTER TYPE ") && !s.contains("PostgreSQL"))
        );
    }

    #[test]
    fn renders_oracle_native_type_names() {
        assert_eq!(
            optional_argument_type(&KingbaseOracleType::TimestampTz(Some(3))),
            "TIMESTAMP(3) WITH TIME ZONE"
        );
        assert_eq!(
            optional_argument_type(&KingbaseOracleType::Number(
                KingbaseOracleNumberArguments::PrecisionAndScale(10, 2)
            )),
            "NUMBER(10,2)"
        );
    }

    #[test]
    fn renders_binary_defaults_as_decoding_calls() {
        assert_eq!(
            render_default(&DefaultValue::value(PrismaValue::Bytes(vec![0xab, 0xcd]))),
            "decoding('abcd', 'hex')"
        );
    }

    #[test]
    fn string_defaults_escape_quotes_without_changing_backslashes() {
        assert_eq!(
            render_default(&DefaultValue::value(PrismaValue::String("'potassium'\\path".into()))),
            "'''potassium''\\path'"
        );
    }
    #[test]
    fn rebuilding_an_index_without_an_explicit_namespace_still_qualifies_it() {
        let mut schema = SqlSchema::default();
        let namespace = schema.push_namespace("tenant".into());
        let table = schema.push_table("items".into(), namespace, None);
        let index = schema.push_index(table, "items_name".into());
        schema.set_connector_data(Box::new(sql::kingbase_oracle::KingbaseOracleSchemaExt::default()));
        assert_eq!(
            KingbaseOracleRenderer.render_drop_index(None, schema.walk(index)),
            "DROP INDEX \"tenant\".\"items_name\""
        );
    }
}
