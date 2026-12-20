//! All the quaint-wrangling for the postgres connector should happen here.

pub mod shadow_db;

use std::{collections::HashMap, iter};

use either::Either;
use enumflags2::BitFlags;
use indoc::indoc;
use psl::{PreviewFeature, datamodel_connector::Flavour};
use quaint::{
    connector::{self, MakeTlsConnectorManager, PostgresUrl, tokio_postgres::error::ErrorPosition},
    prelude::{NativeConnectionInfo, Queryable},
};
use schema_connector::{ConnectorError, ConnectorParams, ConnectorResult};
use url::Url;
use user_facing_errors::{
    UserFacingError,
    common::{DatabaseAccessDenied, DatabaseDoesNotExist},
    schema_engine::{self, ApplyMigrationError},
};

use crate::{
    flavour::{postgres::connection_string, validate_connection_infos_do_not_match},
    sql_renderer::IteratorJoin,
};

use super::{Circumstances, MigratePostgresUrl, PostgresProvider};

pub type State = crate::flavour::State<Params, (BitFlags<Circumstances>, Connection)>;

#[derive(Debug, Clone)]
pub struct Params {
    connector_params: ConnectorParams,
    url: MigratePostgresUrl,
}

impl Params {
    pub fn new(connector_params: ConnectorParams) -> ConnectorResult<Self> {
        if let Some(shadow_db_url) = &connector_params.shadow_database_connection_string {
            validate_connection_infos_do_not_match(
                Flavour::Postgres,
                &connector_params.connection_string,
                shadow_db_url,
            )?;
        }

        let url = connection_string::parse(&connector_params.connection_string)?;
        let url = MigratePostgresUrl::new(url)?;

        Ok(Self { connector_params, url })
    }
}

pub struct Connection(connector::PostgreSqlWithNoCache);

impl Connection {
    pub async fn new(params: &Params) -> ConnectorResult<Connection> {
        let quaint = match &params.url.0 {
            PostgresUrl::Native(native_url) => {
                let tls_manager = MakeTlsConnectorManager::new(native_url.as_ref().clone());
                connector::PostgreSqlWithNoCache::new(native_url.as_ref().clone(), &tls_manager).await
            }
            PostgresUrl::WebSocket(ws_url) => connector::PostgreSql::new_with_websocket(ws_url.clone()).await,
        }
        .map_err(quaint_error_mapper(params))?;

        let version = quaint.version().await.map_err(quaint_error_mapper(params))?;

        if let Some(version) = version {
            let cockroach_version_prefix = "CockroachDB CCL v";

            let semver: Option<(u8, u8)> = version.strip_prefix(cockroach_version_prefix).and_then(|v| {
                let semver_unparsed: String = v.chars().take_while(|&c| c.is_ascii_digit() || c == '.').collect();

                // we only consider the major and minor version, as the patch version is not interesting for us
                semver_unparsed.split_once('.').and_then(|(major, minor_and_patch)| {
                    let major = major.parse::<u8>().ok();

                    let minor = minor_and_patch
                        .chars()
                        .take_while(|&c| c != '.')
                        .collect::<String>()
                        .parse::<u8>()
                        .ok();

                    major.zip(minor)
                })
            });

            match semver {
                Some((major, minor)) if (major == 22 && minor >= 2) || major >= 23 => {
                    // we're on 22.2+ or 23+
                    //
                    // first config issue: https://github.com/prisma/prisma/issues/16909
                    // second config value: Currently at least version 22.2.5, enums are
                    // not case-sensitive without this.
                    quaint
                        .raw_cmd(indoc! {r#"
                            SET enable_implicit_transaction_for_batch_statements=false;
                            SET use_declarative_schema_changer=off
                        "#})
                        .await
                        .map_err(quaint_error_mapper(params))?;
                }
                None | Some(_) => (),
            };
        }

        Ok(Self(quaint))
    }

    pub fn as_connector(&self) -> &connector::PostgreSqlWithNoCache {
        &self.0
    }

    // Query methods return quaint::Result directly to let the caller decide how to convert
    // the error. This is needed for errors that use information related to the connection.

    pub async fn raw_cmd(&self, sql: &str) -> quaint::Result<()> {
        tracing::debug!(query_type = "raw_cmd", sql);
        self.0.raw_cmd(sql).await
    }

    pub async fn query(&self, query: quaint::ast::Query<'_>) -> quaint::Result<quaint::prelude::ResultSet> {
        use quaint::visitor::Visitor;
        let (sql, params) = quaint::visitor::Postgres::build(query).unwrap();
        self.query_raw(&sql, &params).await
    }

    pub async fn query_raw(
        &self,
        sql: &str,
        params: &[quaint::prelude::Value<'_>],
    ) -> quaint::Result<quaint::prelude::ResultSet> {
        tracing::debug!(query_type = "query_raw", sql, ?params);
        self.0.query_raw(sql, params).await
    }

    pub async fn version(&self) -> quaint::Result<Option<String>> {
        tracing::debug!(query_type = "version");
        self.0.version().await
    }

    pub async fn describe_query(&self, sql: &str) -> quaint::Result<quaint::connector::DescribedQuery> {
        tracing::debug!(query_type = "describe_query", sql);
        self.0.describe_query(sql).await
    }

    pub async fn apply_migration_script(&self, migration_name: &str, script: &str) -> ConnectorResult<()> {
        tracing::debug!(query_type = "raw_cmd", script);
        let client = self.0.client();

        let mut stmt_offset = 0;
        // The Postgres simple protocol wraps everything it receives in one query in a transaction,
        // so a migration is applied all or nothing as long as it goes out in one piece. Only the
        // statements that cannot run inside a transaction (e.g. `CREATE INDEX CONCURRENTLY`) are
        // sent on their own, and the statements between them are sent together.
        for stmt in split_script_into_segments(script) {
            match client.simple_query(stmt).await {
                Ok(_) => stmt_offset += stmt.len(),
                Err(err) => {
                    let (database_error_code, database_error): (Option<&str>, _) = if let Some(db_error) =
                        err.as_db_error()
                    {
                        let position = if let Some(&ErrorPosition::Original(position)) = db_error.position() {
                            // Adjust the error position to be relative to the start of the script.
                            let position = stmt_offset + char_position_to_byte_position(stmt, position as usize);
                            let mut previous_lines = [""; 5];
                            let mut byte_index = 0;
                            let mut error_position = String::new();

                            for (line_idx, line) in script.lines().enumerate() {
                                // Line numbers start at 1, not 0.
                                let line_number = line_idx + 1;
                                byte_index += line.len() + 1; // + 1 for the \n character.

                                if position <= byte_index {
                                    let numbered_lines = previous_lines
                                        .iter()
                                        .enumerate()
                                        .filter_map(|(idx, line)| {
                                            line_number
                                                .checked_sub(previous_lines.len() - idx)
                                                .map(|idx| (idx, line))
                                        })
                                        .map(|(idx, line)| {
                                            format!(
                                                "\x1b[1m{:>3}\x1b[0m{}{}",
                                                idx,
                                                if line.is_empty() { "" } else { " " },
                                                line
                                            )
                                        })
                                        .join("\n");

                                    error_position = format!(
                                        "\n\nPosition:\n{numbered_lines}\n\x1b[1m{line_number:>3}\x1b[1;31m {line}\x1b[0m"
                                    );
                                    break;
                                } else {
                                    previous_lines = [
                                        previous_lines[1],
                                        previous_lines[2],
                                        previous_lines[3],
                                        previous_lines[4],
                                        line,
                                    ];
                                }
                            }

                            error_position
                        } else {
                            String::new()
                        };

                        let database_error = format!("{db_error}{position}\n\n{db_error:?}");

                        (Some(db_error.code().code()), database_error)
                    } else {
                        (err.code().map(|c| c.code()), err.to_string())
                    };

                    return Err(ConnectorError::user_facing(ApplyMigrationError {
                        migration_name: migration_name.to_owned(),
                        database_error_code: database_error_code.unwrap_or("none").to_owned(),
                        database_error,
                    }));
                }
            }
        }
        Ok(())
    }

    pub async fn close(self) {
        self.0.close().await
    }
}

/// Splits a SQL script into the pieces that are sent to Postgres as one query each: every statement
/// that cannot run inside a transaction on its own, and the runs of other statements between them.
/// A script without such statements stays in one piece, so it is applied atomically.
fn split_script_into_segments(script: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut run_start = None;
    let mut offset = 0;

    for stmt in split_script_into_statements(script) {
        if cannot_run_in_transaction(stmt) {
            if let Some(start) = run_start.take() {
                segments.push(&script[start..offset]);
            }
            segments.push(stmt);
        } else if run_start.is_none() {
            run_start = Some(offset);
        }
        offset += stmt.len();
    }

    if let Some(start) = run_start {
        segments.push(&script[start..offset]);
    }

    segments
}

/// Postgres reports error positions as 1-based character counts into the query it received; the
/// error formatter counts bytes. Converts the former into the latter (still 1-based).
fn char_position_to_byte_position(query: &str, position: usize) -> usize {
    query
        .char_indices()
        .nth(position.saturating_sub(1))
        .map_or(query.len(), |(idx, _)| idx)
        + 1
}

/// Whether Postgres refuses to run the statement inside a transaction block.
fn cannot_run_in_transaction(stmt: &str) -> bool {
    use sqlparser::dialect::PostgreSqlDialect;
    use sqlparser::tokenizer::{Token, Tokenizer};

    let Ok(tokens) = Tokenizer::new(&PostgreSqlDialect {}, stmt).tokenize() else {
        return false;
    };

    let words: Vec<String> = tokens
        .iter()
        .filter_map(|token| match token {
            Token::Word(word) if word.quote_style.is_none() => Some(word.value.to_ascii_uppercase()),
            _ => None,
        })
        .collect();

    let word = |idx: usize| words.get(idx).map(String::as_str);

    // `CONCURRENTLY` is only a keyword at its place in the command syntax; anywhere else it is an
    // identifier or an alias, so each command checks the exact position.
    let concurrently = words.iter().enumerate().any(|(idx, w)| {
        w == "CONCURRENTLY"
            && match word(0) {
                // CREATE [UNIQUE] INDEX CONCURRENTLY
                Some("CREATE") => {
                    (idx == 2 && word(1) == Some("INDEX"))
                        || (idx == 3 && word(1) == Some("UNIQUE") && word(2) == Some("INDEX"))
                }
                // DROP INDEX CONCURRENTLY
                Some("DROP") => idx == 2 && word(1) == Some("INDEX"),
                // REINDEX [(options)] { INDEX | TABLE | SCHEMA | DATABASE | SYSTEM } CONCURRENTLY
                Some("REINDEX") => matches!(
                    idx.checked_sub(1).and_then(word),
                    Some("INDEX" | "TABLE" | "SCHEMA" | "DATABASE" | "SYSTEM")
                ),
                // REFRESH MATERIALIZED VIEW CONCURRENTLY
                Some("REFRESH") => idx == 3 && word(1) == Some("MATERIALIZED") && word(2) == Some("VIEW"),
                // ALTER TABLE t DETACH PARTITION p CONCURRENTLY
                Some("ALTER") => {
                    (0..idx).any(|d| word(d) == Some("DETACH") && word(d + 1) == Some("PARTITION") && idx > d + 1)
                }
                _ => false,
            }
    });

    concurrently
        || word(0) == Some("VACUUM")
        // `CALL` can run a procedure that commits, which fails inside the transaction of a grouped query.
        || word(0) == Some("CALL")
        || (word(0) == Some("DISCARD") && word(1) == Some("ALL"))
        || (matches!(word(0), Some("CREATE" | "DROP")) && matches!(word(1), Some("DATABASE" | "TABLESPACE")))
        || (word(0) == Some("ALTER") && word(1) == Some("SYSTEM"))
}

/// Splits a SQL script into individual statements using sqlparser.
/// If the script cannot be parsed, returns an iterator with the original script as the only item.
fn split_script_into_statements(script: &str) -> impl Iterator<Item = &str> {
    use sqlparser::dialect::PostgreSqlDialect;
    use sqlparser::parser::{Parser, ParserError};
    use sqlparser::tokenizer::{Location, Token};

    fn detect_statement_terminators(mut parser: Parser<'_>) -> Result<Vec<Location>, ParserError> {
        let mut terminators = vec![];
        while parser.peek_token_ref() != &Token::EOF {
            // We ignore the actual statement and just record the location of the semicolon,
            // because the `span` in the returned AST does not actually represent the entire
            // statement. It only accounts for a union of the spans of all user-provided
            // identifiers and constants, excluding keywords and some other tokens.
            parser.parse_statement()?;
            terminators.push(parser.peek_token_ref().span.start);
            let _ = parser.consume_token(&Token::SemiColon);
        }
        Ok(terminators)
    }

    fn split_by_locations(script: &str, locations: Vec<Location>) -> impl Iterator<Item = &str> {
        // Precompute byte offsets for the start of every line for efficient span lookup.
        let line_offsets = iter::once(0)
            .chain(script.match_indices('\n').map(|(idx, _)| idx + 1))
            .collect::<Vec<_>>();

        let mut current_offset = 0;
        locations.into_iter().map(move |offset| {
            let start = current_offset;
            let end = if offset == Location::empty() {
                // The EOF token is marked with an empty location.
                script.len()
            } else {
                let end_line_offset = line_offsets[offset.line as usize - 1];
                // Iterate over the characters rather than slicing directly to account for
                // multi-byte characters.
                let end_line_length = script[end_line_offset..]
                    .char_indices()
                    .nth(offset.column as usize - 1)
                    .map(|(idx, ch)| idx + ch.len_utf8())
                    .expect("offset column should be within the line");
                end_line_offset + end_line_length
            };

            current_offset = end;
            &script[start..end]
        })
    }

    Parser::new(&PostgreSqlDialect {})
        .try_with_sql(script)
        .and_then(detect_statement_terminators)
        .map_or(
            // If we can't parse the script, we attempt to submit it to Postgres anyway,
            // to make sure we do not break any existing behavior not supported by the parser.
            Either::Left(iter::once(script)),
            |stmt_terminators| Either::Right(split_by_locations(script, stmt_terminators)),
        )
}

pub async fn create_database(state: &State) -> ConnectorResult<String> {
    let params = state.get_unwrapped_params();
    let schema_name = params.url.schema();
    let db_name = params.url.dbname();

    let (admin_conn, admin_params) = create_postgres_admin_conn(params.clone()).await?;

    let query = format!("CREATE DATABASE \"{db_name}\"");

    let mut database_already_exists_error = None;

    match admin_conn
        .raw_cmd(&query)
        .await
        .map_err(quaint_error_mapper(&admin_params))
    {
        Ok(_) => (),
        Err(err) if err.is_user_facing_error::<user_facing_errors::common::DatabaseAlreadyExists>() => {
            database_already_exists_error = Some(err)
        }
        Err(err) if err.is_user_facing_error::<user_facing_errors::query_engine::UniqueKeyViolation>() => {
            database_already_exists_error = Some(err)
        }
        Err(err) => return Err(err),
    };

    // Now create the schema
    let conn = Connection::new(params).await?;

    let schema_sql = format!("CREATE SCHEMA IF NOT EXISTS \"{schema_name}\";");

    conn.raw_cmd(&schema_sql).await.map_err(quaint_error_mapper(params))?;

    if let Some(err) = database_already_exists_error {
        return Err(err);
    }

    conn.close().await;

    Ok(db_name.into_owned())
}

pub async fn drop_database(state: &State) -> ConnectorResult<()> {
    let params = state.get_unwrapped_params();
    let db_name = params.url.dbname();
    assert!(!db_name.is_empty(), "Database name should not be empty.");

    let (admin_conn, admin_params) = create_postgres_admin_conn(params.clone()).await?;

    admin_conn
        .raw_cmd(&format!("DROP DATABASE \"{db_name}\""))
        .await
        .map_err(quaint_error_mapper(&admin_params))?;

    admin_conn.close().await;

    Ok(())
}

pub fn get_circumstances(state: &State) -> Option<BitFlags<Circumstances>> {
    match state {
        State::Connected(_, (circumstances, _)) => Some(*circumstances),
        _ => None,
    }
}

pub fn get_default_schema(state: &State) -> &str {
    state.get_unwrapped_params().url.schema()
}

pub async fn get_connection_and_params_and_circumstances(
    state: &mut State,
    provider: PostgresProvider,
) -> ConnectorResult<(&Connection, &Params, BitFlags<Circumstances>)> {
    match state {
        State::Initial => panic!("logic error: Initial"),
        State::Connected(params, (circumstances, conn)) => Ok((conn, params, *circumstances)),
        State::WithParams(params) => {
            let conn = Connection::new(params).await?;
            let circumstances = super::setup_connection(&conn, params, provider, params.url.schema()).await?;
            *state = State::Connected(params.clone(), (circumstances, conn));

            let State::Connected(params, (circumstances, conn)) = state else {
                unreachable!();
            };
            Ok((conn, params, *circumstances))
        }
    }
}

pub async fn get_connection_and_params(
    state: &mut State,
    provider: PostgresProvider,
) -> ConnectorResult<(&Connection, &Params)> {
    let (conn, params, _) = get_connection_and_params_and_circumstances(state, provider).await?;
    Ok((conn, params))
}

pub fn get_preview_features(state: &State) -> BitFlags<PreviewFeature> {
    state.get_unwrapped_params().connector_params.preview_features
}

pub fn set_preview_features(state: &mut State, preview_features: BitFlags<PreviewFeature>) {
    match state {
        State::Initial => {
            if !preview_features.is_empty() {
                tracing::warn!("set_preview_feature on Initial state has no effect ({preview_features}).");
            }
        }
        State::WithParams(params) | State::Connected(params, _) => {
            params.connector_params.preview_features = preview_features
        }
    }
}

pub fn get_shadow_db_url(state: &State) -> Option<&str> {
    state
        .params()?
        .connector_params
        .shadow_database_connection_string
        .as_deref()
}

pub async fn dispose(state: &mut State) -> ConnectorResult<()> {
    if let State::Connected(_, (_, conn)) = std::mem::replace(state, State::Initial) {
        conn.close().await;
    }
    Ok(())
}

pub fn quaint_error_mapper(params: &Params) -> impl Fn(quaint::error::Error) -> ConnectorError + use<'_> {
    |err| crate::flavour::quaint_error_to_connector_error(err, Some(&NativeConnectionInfo::from(params.url.clone())))
}

/// Try to connect as an admin to a postgres database. We try to pick a default database from which
/// we can create another database.
async fn create_postgres_admin_conn(mut params: Params) -> ConnectorResult<(Connection, Params)> {
    // "postgres" is the default database on most postgres installations,
    // "template1" is guaranteed to exist, and "defaultdb" is the only working
    // option on DigitalOcean managed postgres databases.
    const CANDIDATE_DEFAULT_DATABASES: &[&str] = &["postgres", "template1", "defaultdb"];

    let mut conn = None;

    let mut url = Url::parse(&params.connector_params.connection_string).map_err(ConnectorError::url_parse_error)?;
    strip_schema_param_from_url(&mut url);

    for database_name in CANDIDATE_DEFAULT_DATABASES {
        url.set_path(&format!("/{database_name}"));
        params.url = MigratePostgresUrl::new(url.clone())?;

        match Connection::new(&params).await {
            // If the database does not exist, try the next one.
            Err(err) => match &err.error_code() {
                Some(DatabaseDoesNotExist::ERROR_CODE) => (),
                Some(DatabaseAccessDenied::ERROR_CODE) => (),
                _ => {
                    conn = Some(Err(err));
                    break;
                }
            },
            // If the outcome is anything else, use this.
            other_outcome => {
                conn = Some(other_outcome.map(|conn| (conn, params)));
                break;
            }
        }
    }

    let conn = conn.ok_or_else(|| {
        ConnectorError::user_facing(schema_engine::DatabaseCreationFailed { database_error: "Prisma could not connect to a default database (`postgres` or `template1`), it cannot create the specified database.".to_owned() })
    })??;

    Ok(conn)
}

fn strip_schema_param_from_url(url: &mut Url) {
    let mut params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    params.remove("schema");
    let params: Vec<String> = params.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    let params: String = params.join("&");
    url.set_query(Some(&params));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_script_into_segments_keeps_a_plain_script_in_one_piece() {
        let script = "CREATE TABLE a (id INT);\nINSERT INTO a VALUES (1);\nSELECT 1/0;";
        assert_eq!(split_script_into_segments(script), vec![script]);
    }

    #[test]
    fn split_script_into_segments_isolates_concurrent_statements() {
        let script = "CREATE TABLE a (id INT);\nINSERT INTO a VALUES (1);\nCREATE INDEX CONCURRENTLY i ON a(id);\nDROP TABLE b;\nDROP TABLE c;";
        assert_eq!(
            split_script_into_segments(script),
            vec![
                "CREATE TABLE a (id INT);\nINSERT INTO a VALUES (1);",
                "\nCREATE INDEX CONCURRENTLY i ON a(id);",
                "\nDROP TABLE b;\nDROP TABLE c;",
            ]
        );
    }

    #[test]
    fn split_script_into_segments_covers_the_whole_script() {
        let script = "VACUUM a;\nCREATE TABLE b (id INT);\nREINDEX INDEX CONCURRENTLY i;\nCREATE TABLE c (id INT)";
        assert_eq!(split_script_into_segments(script).concat(), script);
    }

    #[test]
    fn char_position_to_byte_position_counts_multibyte_characters() {
        assert_eq!(char_position_to_byte_position("SELECT missing;", 8), 8);
        // 'é' takes two bytes, so character 4 starts at byte 5 (1-based).
        assert_eq!(char_position_to_byte_position("ééé x", 4), 7);
        assert_eq!(char_position_to_byte_position("é", 99), 3);
    }

    #[test]
    fn cannot_run_in_transaction_ignores_strings_and_comments() {
        assert!(cannot_run_in_transaction("CREATE INDEX CONCURRENTLY i ON a(id);"));
        assert!(cannot_run_in_transaction("-- note\nvacuum a;"));
        assert!(cannot_run_in_transaction("ALTER SYSTEM SET work_mem = '64MB';"));
        assert!(!cannot_run_in_transaction("INSERT INTO a VALUES ('CONCURRENTLY');"));
        assert!(!cannot_run_in_transaction("-- CONCURRENTLY\nCREATE TABLE a (id INT);"));
        assert!(!cannot_run_in_transaction("CREATE TABLE \"VACUUM\" (id INT);"));
        assert!(!cannot_run_in_transaction("SELECT 1 AS concurrently;"));
        assert!(!cannot_run_in_transaction("DISCARD PLANS;"));
        assert!(cannot_run_in_transaction("DISCARD ALL;"));
        assert!(cannot_run_in_transaction("CALL p();"));
        assert!(cannot_run_in_transaction("REFRESH MATERIALIZED VIEW CONCURRENTLY v;"));
        assert!(cannot_run_in_transaction("DROP INDEX CONCURRENTLY IF EXISTS i;"));
        assert!(cannot_run_in_transaction("REINDEX (VERBOSE) INDEX CONCURRENTLY i;"));
        assert!(cannot_run_in_transaction(
            "ALTER TABLE a DETACH PARTITION p CONCURRENTLY;"
        ));
        assert!(cannot_run_in_transaction(
            "CREATE UNIQUE INDEX CONCURRENTLY i ON a(id);"
        ));
        assert!(!cannot_run_in_transaction(
            "CREATE TABLE detach AS SELECT 1 AS concurrently;"
        ));
        assert!(!cannot_run_in_transaction(
            "CREATE VIEW v AS SELECT 1 AS view, 2 AS concurrently;"
        ));
        assert!(!cannot_run_in_transaction(
            "CREATE TABLE t AS SELECT 1 AS index concurrently;"
        ));
    }

    #[test]
    fn split_script_into_statements_single_statement() {
        let script = "CREATE TABLE users (id SERIAL PRIMARY KEY, name VARCHAR(255));";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(statements, vec![script]);
    }

    #[test]
    fn split_script_into_statements_multiple_statements() {
        let script =
            "CREATE TABLE users (id SERIAL PRIMARY KEY);\nINSERT INTO users (id) VALUES (1);\nDROP TABLE users;";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(
            statements,
            vec![
                "CREATE TABLE users (id SERIAL PRIMARY KEY);",
                "\nINSERT INTO users (id) VALUES (1);",
                "\nDROP TABLE users;"
            ]
        );
    }

    #[test]
    fn split_script_into_statements_with_whitespace() {
        let script = "  CREATE TABLE test (id INT);  \n  \n  INSERT INTO test VALUES (1);  ";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(
            statements,
            vec![
                "  CREATE TABLE test (id INT);",
                "  \n  \n  INSERT INTO test VALUES (1);"
            ]
        );
    }

    #[test]
    fn split_script_into_statements_no_semicolon() {
        let script = "CREATE TABLE test (id INT)";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(statements, vec!["CREATE TABLE test (id INT)"]);
    }

    #[test]
    fn split_script_into_statements_empty_script() {
        let script = "";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(statements, Vec::<&str>::new());
    }

    #[test]
    fn split_script_into_statements_semicolon_only() {
        let script = ";";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(statements, vec![";"]);
    }

    #[test]
    fn split_script_into_statements_complex_multiline() {
        let script = indoc! {"
            CREATE TABLE users (
                id SERIAL PRIMARY KEY,
                name VARCHAR(255) NOT NULL
            );

            INSERT INTO users (name)
            VALUES ('Alice'), ('Bob');

            CREATE INDEX idx_users_name ON users(name);
        "};
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(
            statements,
            vec![
                indoc! {"
                    CREATE TABLE users (
                        id SERIAL PRIMARY KEY,
                        name VARCHAR(255) NOT NULL
                    );"},
                indoc! {"


                    INSERT INTO users (name)
                    VALUES ('Alice'), ('Bob');"},
                indoc! {"


                    CREATE INDEX idx_users_name ON users(name);"}
            ]
        );
    }

    #[test]
    fn split_script_into_statements_invalid_sql_fallback() {
        // This should fall back to returning the entire script as one statement
        // since it contains invalid SQL that can't be parsed
        let script = "CREATE TABLE invalid syntax here; MORE invalid stuff;";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        // When parsing fails, it should return the entire script as a single statement
        assert_eq!(statements, vec![script]);
    }

    #[test]
    fn split_script_into_statements_with_comments() {
        let script =
            "-- This is a comment\nCREATE TABLE test (id INT); /* block comment */\nINSERT INTO test VALUES (1);";
        let statements: Vec<&str> = split_script_into_statements(script).collect();
        assert_eq!(
            statements,
            vec![
                "-- This is a comment\nCREATE TABLE test (id INT);",
                " /* block comment */\nINSERT INTO test VALUES (1);"
            ]
        );
    }
}
