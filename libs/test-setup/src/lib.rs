#![deny(unsafe_code, rust_2018_idioms)]
#![allow(clippy::derive_partial_eq_without_eq)]

//! This crate contains constants and utilities that are useful for writing tests across the
//! engines.

mod kingbase_mysql;
mod kingbase_oracle;
pub mod mssql;
pub mod mysql;
pub mod postgres;
/// Tokio test runtime utils.
pub mod runtime;

mod capabilities;
mod diff;
mod logging;
mod sqlite;
mod tags;
mod test_api_args;

pub use capabilities::Capabilities;
pub use diff::panic_with_diff;
pub use enumflags2::BitFlags;
pub use mssql::reset_schema as reset_mssql_schema;
pub use sqlite::sqlite_test_url;
pub use tags::{Tags, tags_from_comma_separated_list};
pub use test_api_args::{DatasourceBlock, TestApiArgs};

type AnyError = Box<dyn std::error::Error + Send + Sync + 'static>;

// Both modes drop and recreate the selected fixture. Honor the same isolation
// prefix so parallel runs cannot overwrite each other's databases.
fn kingbase_test_database_name(name: &str) -> Result<String, AnyError> {
    let prefix = std::env::var("TEST_KINGBASE_DATABASE_PREFIX").unwrap_or_default();
    if prefix.len() > 16 || !prefix.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return Err(
            "TEST_KINGBASE_DATABASE_PREFIX must contain at most 16 ASCII letters, digits or underscores".into(),
        );
    }
    let mut name = format!("{prefix}{name}");
    name.truncate(name.floor_char_boundary(63));
    Ok(name)
}

/// Isolate both the test session and its maintenance connection from any
/// database override in TEST_DATABASE_URL. Keep the test schema off the admin session.
fn kingbase_test_urls(base: &url::Url, name: &str) -> (url::Url, url::Url) {
    let mut test = base.clone();
    test.set_path(name);
    test.query_pairs_mut()
        .clear()
        .extend_pairs(base.query_pairs().filter(|(key, _)| key != "dbname"));

    let mut admin = test.clone();
    admin.set_path(if name.eq_ignore_ascii_case("test") {
        "template1"
    } else {
        "test"
    });
    admin
        .query_pairs_mut()
        .clear()
        .extend_pairs(test.query_pairs().filter(|(key, _)| key != "schema"));
    (test, admin)
}

#[test]
fn kingbase_test_connections_ignore_inherited_database_names() {
    for scheme in ["kingbase-mysql", "kingbase-oracle"] {
        let base = url::Url::parse(&format!(
            "{scheme}://localhost/ignored?dbname=app&db%6eame=other&schema=tenant&port=54321"
        ))
        .unwrap();
        let (test, admin) = kingbase_test_urls(&base, "fixture");
        assert_eq!(test.path(), "/fixture");
        assert_eq!(test.query(), Some("schema=tenant&port=54321"));
        assert_eq!(admin.path(), "/test");
        assert_eq!(admin.query(), Some("port=54321"));
        assert_eq!(kingbase_test_urls(&base, "test").1.path(), "/template1");
    }
}

#[macro_export]
macro_rules! only {
    ($($tag:ident),*) => {
        ::test_setup::only!($($tag),* ; exclude: )
    };

    ($($tag:ident),* ; exclude: $($excludeTag:ident),*) => {
        {
            use ::test_setup::Tags;
            let (skip, db) = ::test_setup::only_impl(
                ::enumflags2::make_bitflags!(Tags::{$($tag)|*}),
                ::enumflags2::make_bitflags!(Tags::{$($excludeTag)|*})
            );
            if skip { return }
            db
        }
    };
}

pub struct TestDb(&'static test_api_args::DbUnderTest);

impl TestDb {
    pub fn url(&self) -> &'static str {
        &self.0.database_url
    }
}

#[doc(hidden)]
#[inline(never)]
pub fn only_impl(include_tagged: BitFlags<Tags>, exclude_tags: BitFlags<Tags>) -> (bool, TestDb) {
    let db = TestDb(test_api_args::db_under_test());
    if !include_tagged.intersects(db.0.tags) {
        println!("Test skipped");
        return (true, db);
    }

    if exclude_tags.intersects(db.0.tags) {
        println!("Test skipped");
        return (true, db);
    }

    (false, db)
}

#[inline(never)]
pub fn should_skip_test(
    include_tagged: BitFlags<Tags>,
    exclude_tags: BitFlags<Tags>,
    capabilities: BitFlags<Capabilities>,
) -> bool {
    let db = test_api_args::db_under_test();

    if !capabilities.is_empty() && !db.capabilities.contains(capabilities) {
        println!("Test skipped");
        return true;
    }

    if !include_tagged.is_empty() && !include_tagged.intersects(db.tags) {
        println!("Test skipped");
        return true;
    }

    if exclude_tags.intersects(db.tags) {
        println!("Test skipped");
        return true;
    }

    false
}
