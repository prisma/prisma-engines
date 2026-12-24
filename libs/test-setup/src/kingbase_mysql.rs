use crate::AnyError;
use quaint::{prelude::Queryable, single::Quaint};
use url::Url;

/// Returns a connection string for an isolated Kingbase MySQL-compatible test database.
pub async fn create_kingbase_mysql_database(database_url: &str, db_name: &str) -> Result<(String, String), AnyError> {
    let base: Url = database_url.parse()?;
    let db_name = crate::kingbase_test_database_name(db_name)?;
    let (url, maintenance_url) = crate::kingbase_test_urls(&base, &db_name);
    let conn = Quaint::new(maintenance_url.as_ref()).await?;
    conn.raw_cmd(&format!("DROP DATABASE IF EXISTS `{db_name}`")).await?;
    conn.raw_cmd(&format!("CREATE DATABASE `{db_name}`")).await?;

    Ok((db_name, url.to_string()))
}
