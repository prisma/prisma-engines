// `clippy::empty_docs` is required because of the `tsify` crate.
#![allow(unused_imports, clippy::empty_docs)]

use std::str::FromStr;

use quaint::connector::{ColumnType as QuaintColumnType, ExternalConnectionInfo, SqlFamily};
use tsify::Tsify;

use crate::conversion::{JSArg, JSArgType};
pub use quaint::connector::external::AdapterProvider;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JsConnectionInfo {
    pub schema_name: Option<String>,
    pub max_bind_values: Option<u32>,
    pub supports_relation_joins: bool,
}

impl JsConnectionInfo {
    pub fn into_external_connection_info(self, provider: &AdapterProvider) -> ExternalConnectionInfo {
        ExternalConnectionInfo::new(
            SqlFamily::from(provider),
            self.schema_name(provider).map(ToOwned::to_owned),
            self.max_bind_values.map(|v| v as usize),
            self.supports_relation_joins,
        )
    }

    fn schema_name(&self, provider: &AdapterProvider) -> Option<&str> {
        self.schema_name
            .as_deref()
            .or_else(|| self.default_schema_name(provider))
    }

    fn default_schema_name(&self, provider: &AdapterProvider) -> Option<&str> {
        match provider {
            #[cfg(feature = "mysql")]
            AdapterProvider::Mysql => None,
            #[cfg(feature = "postgresql")]
            AdapterProvider::Postgres => Some(quaint::connector::DEFAULT_POSTGRES_SCHEMA),
            #[cfg(feature = "kingbase-oracle")]
            AdapterProvider::KingbaseOracle => Some(quaint::connector::DEFAULT_KINGBASE_ORACLE_SCHEMA),
            #[cfg(feature = "sqlite")]
            AdapterProvider::Sqlite => Some(quaint::connector::DEFAULT_SQLITE_DATABASE),
            #[cfg(feature = "mssql")]
            AdapterProvider::SqlServer => Some(quaint::connector::DEFAULT_MSSQL_SCHEMA),
        }
    }
}

/// This result set is more convenient to be manipulated from both Rust and NodeJS.
/// Quaint's version of ResultSet is:
///
/// pub struct ResultSet {
///     pub(crate) columns: Arc<Vec<String>>,
///     pub(crate) rows: Vec<Vec<Value<'static>>>,
///     pub(crate) last_insert_id: Option<u64>,
/// }
///
/// If we used this ResultSet would we would have worse ergonomics as quaint::Value is a structured
/// enum and cannot be used directly with the #[napi(Object)] macro. Thus requiring us to implement
/// the FromNapiValue and ToNapiValue traits for quaint::Value, and use a different custom type
/// representing the Value in javascript.
///
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsResultSet {
    pub column_types: Vec<ColumnType>,
    pub column_names: Vec<String>,
    // Note this might be encoded differently for performance reasons
    pub rows: Vec<Vec<serde_json::Value>>,
    pub last_insert_id: Option<String>,
}

impl JsResultSet {
    pub fn len(&self) -> usize {
        self.rows.len()
    }
}

macro_rules! js_column_type {
    ($($(#[$($attrss:tt)*])*$name:ident($val:expr) => $quaint_name:ident,)*) => {
        #[derive(Clone, Copy, Debug, Deserialize_repr)]
        #[repr(u8)]
        pub enum ColumnType {
            $(
                $(#[$($attrss)*])*
                $name = $val,
            )*
        }

        impl From<&ColumnType> for QuaintColumnType {
            fn from(value: &ColumnType) -> Self {
                match value {
                    $(ColumnType::$name => QuaintColumnType::$quaint_name,)*
                }
            }
        }
    };
}

// JsColumnType(discriminant) => quaint::ColumnType
js_column_type! {
    /// [PLANETSCALE_TYPE] (MYSQL_TYPE) -> [TypeScript example]
    /// The following PlanetScale type IDs are mapped into Int32:
    /// - INT8 (TINYINT) -> e.g. `127`
    /// - INT16 (SMALLINT) -> e.g. `32767`
    /// - INT24 (MEDIUMINT) -> e.g. `8388607`
    /// - INT32 (INT) -> e.g. `2147483647`
    Int32(0) => Int32,

    /// The following PlanetScale type IDs are mapped into Int64:
    /// - INT64 (BIGINT) -> e.g. `"9223372036854775807"` (String-encoded)
    Int64(1) => Int64,

    /// The following PlanetScale type IDs are mapped into Float:
    /// - FLOAT32 (FLOAT) -> e.g. `3.402823466`
    Float(2) => Float,

    /// The following PlanetScale type IDs are mapped into Double:
    /// - FLOAT64 (DOUBLE) -> e.g. `1.7976931348623157`
    Double(3) => Double,

    /// The following PlanetScale type IDs are mapped into Numeric:
    /// - DECIMAL (DECIMAL) -> e.g. `"99999999.99"` (String-encoded)
    Numeric(4) => Numeric,

    /// The following PlanetScale type IDs are mapped into Boolean:
    /// - BOOLEAN (BOOLEAN) -> e.g. `1`
    Boolean(5) => Boolean,


    Character(6) => Char,

    /// The following PlanetScale type IDs are mapped into Text:
    /// - TEXT (TEXT) -> e.g. `"foo"` (String-encoded)
    /// - VARCHAR (VARCHAR) -> e.g. `"foo"` (String-encoded)
    Text(7) => Text,

    /// The following PlanetScale type IDs are mapped into Date:
    /// - DATE (DATE) -> e.g. `"2023-01-01"` (String-encoded, yyyy-MM-dd)
    Date(8) => Date,

    /// The following PlanetScale type IDs are mapped into Time:
    /// - TIME (TIME) -> e.g. `"23:59:59"` (String-encoded, HH:mm:ss)
    Time(9) => Time,


    /// The following PlanetScale type IDs are mapped into DateTime:
    /// - DATETIME (DATETIME) -> e.g. `"2023-01-01 23:59:59"` (String-encoded, yyyy-MM-dd HH:mm:ss)
    /// - TIMESTAMP (TIMESTAMP) -> e.g. `"2023-01-01 23:59:59"` (String-encoded, yyyy-MM-dd HH:mm:ss)
    DateTime(10) => DateTime,

    /// The following PlanetScale type IDs are mapped into Json:
    /// - JSON (JSON) -> e.g. `"{\"key\": \"value\"}"` (String-encoded)
    Json(11) => Json,

    /// The following PlanetScale type IDs are mapped into Enum:
    /// - ENUM (ENUM) -> e.g. `"foo"` (String-encoded)
    Enum(12) => Enum,


    /// The following PlanetScale type IDs are mapped into Bytes:
    /// - BLOB (BLOB) -> e.g. `"\u0012"` (String-encoded)
    /// - VARBINARY (VARBINARY) -> e.g. `"\u0012"` (String-encoded)
    /// - BINARY (BINARY) -> e.g. `"\u0012"` (String-encoded)
    /// - GEOMETRY (GEOMETRY) -> e.g. `"\u0012"` (String-encoded)
    Bytes(13) => Bytes,


    /// The following PlanetScale type IDs are mapped into Set:
    /// - SET (SET) -> e.g. `"foo,bar"` (String-encoded, comma-separated)
    /// This is currently unhandled, and will panic if encountered.
    Set(14) => Text,

    /// UUID from postgres-flavored driver adapters is mapped to this type.
    Uuid(15) => Uuid,

    /// Int32 array (INT2_ARRAY and INT4_ARRAY in PostgreSQL)
    Int32Array(64) => Int32Array,

    /// Int64 array (INT8_ARRAY in PostgreSQL)
    Int64Array(65) => Int64Array,

    /// Float array (FLOAT4_ARRAY in PostgreSQL)
    FloatArray(66) => FloatArray,

    /// Double array (FLOAT8_ARRAY in PostgreSQL)
    DoubleArray(67) => DoubleArray,

    /// Numeric array (NUMERIC_ARRAY, MONEY_ARRAY etc in PostgreSQL)
    NumericArray(68) => NumericArray,

    /// Boolean array (BOOL_ARRAY in PostgreSQL)
    BooleanArray(69) => BooleanArray,

    /// Char array (CHAR_ARRAY in PostgreSQL)
    CharacterArray(70) => CharArray,

    /// Text array (TEXT_ARRAY in PostgreSQL)
    TextArray(71) => TextArray,

    /// Date array (DATE_ARRAY in PostgreSQL)
    DateArray(72) => DateArray,

    /// Time array (TIME_ARRAY in PostgreSQL)
    TimeArray(73) => TimeArray,

    /// DateTime array (TIMESTAMP_ARRAY in PostgreSQL)
    DateTimeArray(74) => DateTimeArray,

    /// Json array (JSON_ARRAY in PostgreSQL)
    JsonArray(75) => JsonArray,

    /// Enum array (ENUM_ARRAY in PostgreSQL)
    EnumArray(76) => TextArray,

    /// Bytes array (BYTEA_ARRAY in PostgreSQL)
    BytesArray(77) => BytesArray,

    /// Uuid array (UUID_ARRAY in PostgreSQL)
    UuidArray(78) => UuidArray,

    /*
     * Below there are custom types that don't have a 1:1 translation with a quaint::Value.
     * enum variant.
     */
    /// UnknownNumber is used when the type of the column is a number but of unknown particular type
    /// and precision.
    ///
    /// It's used by some driver adapters, like libsql to return aggregation values like AVG, or
    /// COUNT, and it can be mapped to either Int64, or Double
    UnknownNumber(128) => Unknown,
}

#[derive(Debug, Default)]
pub struct Query {
    pub sql: String,
    pub args: Vec<JSArg>,
    pub arg_types: Vec<JSArgType>,
}

#[derive(Debug, Default, Deserialize, Tsify)]
#[serde(rename_all = "camelCase")]
pub struct TransactionOptions {
    /// Whether or not to run a phantom query (i.e., a query that only influences Prisma event logs, but not the database itself)
    /// before opening a transaction, committing, or rollbacking.
    pub use_phantom_query: bool,
}

#[cfg(all(test, feature = "kingbase-oracle"))]
mod kingbase_oracle_tests {
    use super::{AdapterProvider, JsConnectionInfo, SqlFamily};

    #[test]
    fn connection_info_keeps_oracle_family_and_schema() {
        for (schema_name, expected_schema) in [(None, "public"), (Some("custom_schema"), "custom_schema")] {
            let info = JsConnectionInfo {
                schema_name: schema_name.map(ToOwned::to_owned),
                max_bind_values: Some(32766),
                supports_relation_joins: true,
            }
            .into_external_connection_info(&AdapterProvider::KingbaseOracle);

            assert_eq!(info.sql_family, SqlFamily::KingbaseOracle);
            assert_eq!(info.schema_name.as_deref(), Some(expected_schema));
            assert_eq!(info.max_bind_values, Some(32766));
            assert!(info.supports_relation_joins);
        }
    }
}
