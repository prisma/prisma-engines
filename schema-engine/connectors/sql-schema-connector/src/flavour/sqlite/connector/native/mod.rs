//! All the quaint-wrangling for the sqlite connector should happen here.

pub(crate) use quaint::connector::rusqlite;

use psl::datamodel_connector::Flavour;
use quaint::connector::{AdapterName, ColumnType, DescribedColumn, DescribedParameter, GetRow, ToColumnNames};
use schema_connector::{BoxFuture, ConnectorError, ConnectorParams, ConnectorResult};
use sql_schema_describer::SqlSchema;
use sqlx_core::{column::Column, type_info::TypeInfo};
use sqlx_sqlite::SqliteColumn;
use std::sync::Mutex;
use user_facing_errors::schema_engine::ApplyMigrationError;

use crate::flavour::validate_connection_infos_do_not_match;

pub type State = crate::flavour::State<Params, Connection>;

pub struct Params {
    connector_params: ConnectorParams,
    file_path: String,
}

impl Params {
    pub fn new(connector_params: ConnectorParams) -> ConnectorResult<Self> {
        if let Some(shadow_db_url) = &connector_params.shadow_database_connection_string {
            validate_connection_infos_do_not_match(
                Flavour::Sqlite,
                &connector_params.connection_string,
                shadow_db_url,
            )?;
        }

        let quaint::connector::SqliteParams { file_path, .. } =
            quaint::connector::SqliteParams::try_from(connector_params.connection_string.as_str())
                .map_err(ConnectorError::url_parse_error)?;

        Ok(Self {
            connector_params,
            file_path,
        })
    }

    pub fn new_inmem(preview_features: psl::PreviewFeatures) -> Self {
        Self {
            connector_params: ConnectorParams::new(":memory:".to_owned(), preview_features, None),
            file_path: ":memory:".to_string(),
        }
    }
}

pub struct Connection(Mutex<rusqlite::Connection>);

impl Connection {
    pub fn new(params: &Params) -> ConnectorResult<Self> {
        Ok(Self(Mutex::new(
            rusqlite::Connection::open(&params.file_path).map_err(convert_error)?,
        )))
    }

    pub fn new_inmem() -> ConnectorResult<Self> {
        Ok(Self(Mutex::new(
            rusqlite::Connection::open_in_memory().map_err(convert_error)?,
        )))
    }

    pub fn as_connector(&self) -> &Mutex<rusqlite::Connection> {
        &self.0
    }

    pub fn adapter_name(&self) -> Option<AdapterName> {
        None
    }

    pub async fn raw_cmd(&self, sql: &str) -> ConnectorResult<()> {
        tracing::debug!(query_type = "raw_cmd", sql);
        let conn = self.0.lock().unwrap();
        conn.execute_batch(sql).map_err(convert_error)
    }

    pub async fn query(&self, query: quaint::ast::Query<'_>) -> ConnectorResult<quaint::prelude::ResultSet> {
        use quaint::visitor::Visitor;
        let (sql, params) = quaint::visitor::Sqlite::build(query).unwrap();
        self.query_raw(&sql, &params).await
    }

    pub async fn query_raw(
        &self,
        sql: &str,
        params: &[quaint::prelude::Value<'_>],
    ) -> ConnectorResult<quaint::prelude::ResultSet> {
        tracing::debug!(query_type = "query_raw", sql);
        let conn = self.0.lock().unwrap();
        let mut stmt = conn.prepare_cached(sql).map_err(convert_error)?;

        let column_types = stmt.columns().iter().map(ColumnType::from).collect::<Vec<_>>();
        let mut rows = stmt
            .query(rusqlite::params_from_iter(params.iter()))
            .map_err(convert_error)?;
        let column_names = rows.to_column_names();
        let mut converted_rows = Vec::new();
        while let Some(row) = rows.next().map_err(convert_error)? {
            converted_rows.push(row.get_result_row().unwrap());
        }

        Ok(quaint::prelude::ResultSet::new(
            column_names,
            column_types,
            converted_rows,
        ))
    }

    pub fn version(&self) -> BoxFuture<'_, ConnectorResult<Option<String>>> {
        super::ready(Ok(Some(quaint::connector::sqlite_version().to_owned())))
    }

    pub async fn describe_query(
        &self,
        sql: &str,
        params: &Params,
    ) -> ConnectorResult<quaint::connector::DescribedQuery> {
        tracing::debug!(query_type = "describe_query", sql);
        // SQLite only provides type information for _declared_ column types. That means any expression will not contain type information.
        // Sqlx works around this by running an `EXPLAIN` query and inferring types by interpreting sqlite bytecode.
        // If you're curious, here's the code: https://github.com/launchbadge/sqlx/blob/16e3f1025ad1e106d1acff05f591b8db62d688e2/sqlx-sqlite/src/connection/explain.rs#L557
        // We use SQLx's as a fallback for when quaint's infers Unknown.
        let describe = sqlx_sqlite::describe_blocking(sql, &params.file_path)
            .map_err(|err| ConnectorError::from_source(err, "Error describing the query."))?;
        let conn = self.0.lock().unwrap();
        let stmt = conn.prepare_cached(sql).map_err(convert_error)?;

        let parameters = (1..=stmt.parameter_count())
            .map(|idx| match stmt.parameter_name(idx) {
                Some(name) => {
                    // SQLite parameter names are prefixed with a colon. We remove it here so that the js doc parser can match the names.
                    let name = name.strip_prefix(':').unwrap_or(name);

                    DescribedParameter::new_named(name, ColumnType::Unknown)
                }
                None => DescribedParameter::new_unnamed(idx, ColumnType::Unknown),
            })
            .collect();
        let columns = stmt
            .columns()
            .iter()
            .zip(&describe.nullable)
            .enumerate()
            .map(|(idx, (col, nullable))| {
                let typ = match ColumnType::from(col) {
                    // If the column type is unknown, we try to infer it from the describe.
                    ColumnType::Unknown => describe.column(idx).to_column_type(),
                    typ => typ,
                };

                DescribedColumn::new_named(col.name(), typ).is_nullable(nullable.unwrap_or(true))
            })
            .collect();

        Ok(quaint::connector::DescribedQuery {
            columns,
            parameters,
            enum_names: None,
        })
    }

    pub async fn apply_migration_script(&self, migration_name: &str, script: &str) -> ConnectorResult<()> {
        tracing::debug!(query_type = "raw_cmd", sql = script);
        let conn = self.0.lock().unwrap();
        conn.execute_batch(script).map_err(|sqlite_error: rusqlite::Error| {
            let database_error_code = match sqlite_error {
                rusqlite::Error::SqliteFailure(rusqlite::ffi::Error { extended_code, .. }, _)
                | rusqlite::Error::SqlInputError {
                    error: rusqlite::ffi::Error { extended_code, .. },
                    ..
                } => extended_code.to_string(),
                _ => "none".to_owned(),
            };

            ConnectorError::user_facing(ApplyMigrationError {
                migration_name: migration_name.to_owned(),
                database_error_code,
                database_error: sqlite_error.to_string(),
            })
        })
    }

    pub async fn reset(&self, params: &Params) -> ConnectorResult<()> {
        let file_path = &params.file_path;

        self.raw_cmd("PRAGMA main.locking_mode=NORMAL").await?;
        self.raw_cmd("PRAGMA main.quick_check").await?;

        // Truncating the file from outside SQLite is only safe in rollback journal
        // mode. In WAL mode the connection keeps using its cached WAL index and the
        // old WAL frames, which corrupts the database once they are checkpointed into
        // the emptied file. Leaving WAL checkpoints it and removes the -wal/-shm files.
        let was_wal = self
            .query_raw("PRAGMA main.journal_mode", &[])
            .await?
            .into_iter()
            .next()
            .and_then(|row| row.get("journal_mode").and_then(|value| value.to_string()))
            .is_some_and(|mode| mode.eq_ignore_ascii_case("wal"));

        if was_wal {
            self.raw_cmd("PRAGMA main.journal_mode=DELETE").await?;
        }

        tracing::debug!("Truncating {:?}", file_path);

        let truncate_result = std::fs::File::create(file_path).map_err(|io_error| {
            ConnectorError::from_source(
                io_error,
                "Failed to truncate sqlite file. Please check that you have write permissions on the directory.",
            )
        });

        // Restore WAL even when truncation fails, so the database is not left in
        // DELETE mode without the caller knowing it changed.
        if was_wal {
            let restore_result = self.raw_cmd("PRAGMA main.journal_mode=WAL").await;
            truncate_result?;
            restore_result?;
        } else {
            truncate_result?;
        }

        super::acquire_lock(self).await
    }
}

pub fn connect_to_shadow_db() -> ConnectorResult<Connection> {
    Connection::new_inmem()
}

pub async fn create_database(state: &State) -> ConnectorResult<String> {
    let params = state.get_unwrapped_params();
    let path = std::path::Path::new(&params.file_path);

    if path.exists() {
        return Ok(params.file_path.clone());
    }

    let dir = path.parent();

    if let Some((dir, false)) = dir.map(|dir| (dir, dir.exists())) {
        std::fs::create_dir_all(dir)
            .map_err(|err| ConnectorError::from_source(err, "Creating SQLite database parent directory."))?;
    }

    Connection::new(params)?;

    Ok(params.file_path.clone())
}

pub async fn drop_database(state: &State) -> ConnectorResult<()> {
    let params = state.get_unwrapped_params();
    let file_path = &params.file_path;
    std::fs::remove_file(file_path)
        .map_err(|err| ConnectorError::from_msg(format!("Failed to delete SQLite database at `{file_path}`.\n{err}")))
}

pub async fn ensure_connection_validity(state: &mut State) -> ConnectorResult<()> {
    let params = state.get_unwrapped_params();
    let path = std::path::Path::new(&params.file_path);
    // we use metadata() here instead of Path::exists() because we want accurate diagnostics:
    // if the file is not reachable because of missing permissions, we don't want to return
    // that the file doesn't exist.
    match std::fs::metadata(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(ConnectorError::user_facing(
            user_facing_errors::common::DatabaseDoesNotExist {
                database_name: path
                    .file_name()
                    .map(|osstr| osstr.to_string_lossy().into_owned())
                    .unwrap_or_else(|| params.file_path.clone()),
            },
        )),
        Err(err) => Err(ConnectorError::from_source(err, "Failed to open SQLite database.")),
    }
}

pub async fn introspect(state: &mut State) -> ConnectorResult<SqlSchema> {
    if let Some(params) = state.params() {
        let path = std::path::Path::new(&params.file_path);
        if std::fs::metadata(path).is_err() {
            return Err(ConnectorError::user_facing(
                user_facing_errors::common::DatabaseDoesNotExist {
                    database_name: path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                },
            ));
        }
    }

    super::describe_schema(get_connection_and_params(state)?.0).await
}

pub fn get_connection_and_params(state: &mut State) -> ConnectorResult<(&mut Connection, &mut Params)> {
    match state {
        super::State::Initial => panic!("logic error: Initial"),
        super::State::Connected(params, conn) => Ok((conn, params)),
        super::State::WithParams(p) => {
            let conn = Connection::new(p)?;
            let params = match std::mem::replace(state, super::State::Initial) {
                super::State::WithParams(p) => p,
                _ => unreachable!(),
            };
            *state = super::State::Connected(params, conn);
            get_connection_and_params(state)
        }
    }
}

pub fn set_preview_features(state: &mut State, preview_features: enumflags2::BitFlags<psl::PreviewFeature>) {
    match state {
        super::State::Initial => {
            if !preview_features.is_empty() {
                tracing::warn!("set_preview_feature on Initial state has no effect ({preview_features}).");
            }
        }
        super::State::WithParams(params) | super::State::Connected(params, _) => {
            params.connector_params.preview_features = preview_features
        }
    }
}

pub fn get_preview_features(state: &State) -> psl::PreviewFeatures {
    state
        .params()
        .map(|p| p.connector_params.preview_features)
        .unwrap_or_default()
}

pub fn get_shadow_db_url(state: &State) -> Option<&str> {
    state
        .params()?
        .connector_params
        .shadow_database_connection_string
        .as_deref()
}

pub async fn dispose(_state: &State) -> ConnectorResult<()> {
    // Nothing to on dispose, the connection is disposed in Drop
    Ok(())
}

fn convert_error(err: rusqlite::Error) -> ConnectorError {
    ConnectorError::from_source(err, "SQLite database error")
}

trait ToColumnTypeExt {
    fn to_column_type(&self) -> ColumnType;
}

impl ToColumnTypeExt for &SqliteColumn {
    fn to_column_type(&self) -> ColumnType {
        let ty = self.type_info();

        match ty.name() {
            "NULL" => ColumnType::Null,
            "TEXT" => ColumnType::Text,
            "REAL" => ColumnType::Double,
            "BLOB" => ColumnType::Bytes,
            "INTEGER" => ColumnType::Int64,
            // Not supported by sqlx-sqlite
            "NUMERIC" => ColumnType::Numeric,

            // non-standard extensions
            "BOOLEAN" => ColumnType::Boolean,
            "DATE" => ColumnType::Date,
            "TIME" => ColumnType::Time,
            "DATETIME" => ColumnType::DateTime,
            _ => ColumnType::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("prisma-sqlite-reset-{name}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn reset_keeps_wal_database_valid_with_uncheckpointed_wal() {
        let dir = test_dir("wal");
        let source = dir.join("source.db");

        {
            let conn = rusqlite::Connection::open(&source).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            conn.execute_batch(
                "CREATE TABLE Item (id INTEGER PRIMARY KEY, body TEXT);
                 INSERT INTO Item (body) VALUES ('x');",
            )
            .unwrap();

            // Copy the database with its -wal file still uncheckpointed, the state left
            // behind when a process is killed without closing its connection.
            std::fs::copy(&source, dir.join("test.db")).unwrap();
            std::fs::copy(dir.join("source.db-wal"), dir.join("test.db-wal")).unwrap();
        }

        let file_path = dir.join("test.db");
        let url = format!(
            "file:{}",
            file_path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
        );
        let params = Params::new(ConnectorParams::new(url, Default::default(), None)).unwrap();
        let connection = Connection::new(&params).unwrap();

        connection.reset(&params).await.unwrap();

        let check = rusqlite::Connection::open(&file_path).unwrap();
        let integrity: String = check.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(integrity, "ok");
        let tables: i64 = check
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(tables, 0);
        let journal_mode: String = check.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
        assert_eq!(journal_mode.to_lowercase(), "wal");
    }
}
