//! The app uses only text, integer, boolean and nullable text parameters. Keep them
//! bound to the native driver, including the remote libSQL transaction stream.
use super::{remote_error, Database, Transaction};
use sqlx::{mysql::MySqlRow, postgres::PgRow, sqlite::SqliteRow, Error, FromRow};
use std::{borrow::Cow, marker::PhantomData};

pub(crate) enum Param<'a> {
    Text(Cow<'a, str>),
    Null,
    Integer(i64),
    Bool(bool),
}
impl<'a> From<&'a str> for Param<'a> {
    fn from(v: &'a str) -> Self {
        Self::Text(v.into())
    }
}
impl<'a> From<&'a String> for Param<'a> {
    fn from(v: &'a String) -> Self {
        v.as_str().into()
    }
}
impl From<String> for Param<'_> {
    fn from(v: String) -> Self {
        Self::Text(v.into())
    }
}
impl<'a> From<Option<&'a str>> for Param<'a> {
    fn from(v: Option<&'a str>) -> Self {
        v.map_or(Self::Null, Self::from)
    }
}
impl From<i64> for Param<'_> {
    fn from(v: i64) -> Self {
        Self::Integer(v)
    }
}
impl From<bool> for Param<'_> {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

pub(crate) trait Record:
    for<'r> FromRow<'r, PgRow>
    + for<'r> FromRow<'r, MySqlRow>
    + for<'r> FromRow<'r, SqliteRow>
    + serde::de::DeserializeOwned
    + Send
    + Unpin
{
    fn remote(row: &libsql::Row) -> Result<Self, Error>
    where
        Self: Sized,
    {
        libsql::de::from_row(row).map_err(|e| Error::Decode(Box::new(e)))
    }
}

macro_rules! tuple {
    ($($n:literal: $t:ty),+) => {
        impl Record for ($($t,)+) {
            fn remote(row:&libsql::Row)->Result<Self,Error>{ Ok(($(row.get::<$t>($n).map_err(remote_error)?,)+)) }
        }
    };
}
tuple!(0:String);
tuple!(0:bool);
tuple!(0:i64);
tuple!(0:String,1:String);
tuple!(0:bool,1:bool,2:bool);
tuple!(0:String,1:Option<String>,2:bool);
tuple!(0:i64,1:String);
tuple!(0:i64,1:i64,2:i64,3:i64,4:i64,5:i64,6:i64,7:i64,8:i64);

pub(crate) enum Executor<'a> {
    Pool(&'a Database),
    Tx(&'a mut Transaction),
}
impl<'a> From<&'a Database> for Executor<'a> {
    fn from(db: &'a Database) -> Self {
        Self::Pool(db)
    }
}
impl<'a> From<&'a mut Transaction> for Executor<'a> {
    fn from(tx: &'a mut Transaction) -> Self {
        Self::Tx(tx)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Dialect {
    SQLite,
    MySql,
    Postgres,
}
impl Executor<'_> {
    fn dialect(&self) -> Dialect {
        match self {
            Self::Pool(Database::Pg(_)) | Self::Tx(Transaction::Pg(_)) => Dialect::Postgres,
            Self::Pool(Database::My(_)) | Self::Tx(Transaction::My(_)) => Dialect::MySql,
            _ => Dialect::SQLite,
        }
    }
}

pub(crate) struct Query<'a, T> {
    sql: &'a str,
    args: Vec<Param<'a>>,
    record: PhantomData<T>,
}

pub(crate) fn query(sql: &str) -> Query<'_, ()> {
    query_as(sql)
}
pub(crate) fn query_as<T>(sql: &str) -> Query<'_, T> {
    Query {
        sql,
        args: Vec::new(),
        record: PhantomData,
    }
}

impl<'a, T> Query<'a, T> {
    pub(crate) fn bind(mut self, arg: impl Into<Param<'a>>) -> Self {
        self.args.push(arg.into());
        self
    }
    // Only application SQL templates use these tokens. Literal question marks
    // and numbered placeholders are not part of the template language.
    fn sql(&self, dialect: Dialect) -> Cow<'a, str> {
        let sql = self.sql;
        if dialect == Dialect::SQLite {
            return Cow::Borrowed(sql.trim_end_matches(" FOR UPDATE"));
        }
        let mut sql = Cow::Borrowed(sql);
        let mut substitute = |from: &str, to: &str| {
            if sql.contains(from) {
                sql = Cow::Owned(sql.replace(from, to));
            }
        };
        substitute("rowid", "sort_id");
        if dialect == Dialect::MySql {
            substitute("datetime('now')", "UTC_TIMESTAMP()");
            substitute("unixepoch()", "UNIX_TIMESTAMP()");
            substitute("by_number.student_no =", "by_number.student_no_key =");
            substitute(
                "ON CONFLICT(id) DO UPDATE SET frontend_url=excluded.frontend_url",
                "ON DUPLICATE KEY UPDATE frontend_url=VALUES(frontend_url)",
            );
            return sql;
        }
        substitute(
            "datetime('now')",
            "to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')",
        );
        substitute(
            "unixepoch()",
            "floor(extract(epoch FROM statement_timestamp()))::bigint",
        );
        substitute("instr(", "strpos(");
        if self.args.is_empty() {
            return sql;
        }
        let mut out = String::with_capacity(sql.len() + self.args.len() * 2);
        for (n, part) in sql.split('?').enumerate() {
            if n != 0 {
                use std::fmt::Write;
                write!(out, "${n}").unwrap();
            }
            out.push_str(part);
        }
        out.into()
    }
    fn params(self) -> Vec<libsql::Value> {
        self.args
            .into_iter()
            .map(|arg| match arg {
                Param::Text(v) => v.into_owned().into(),
                Param::Integer(v) => v.into(),
                Param::Bool(v) => v.into(),
                Param::Null => libsql::Value::Null,
            })
            .collect()
    }
}

// SQLx's generic Any driver cannot decode all the MySQL TEXT and BOOL types.
// Dispatch here to keep SQLx FromRow and the driver's native type checks.
macro_rules! dispatch {
    ($executor:expr, $query:expr, $sql:ident, $native:expr, $method:ident, |$conn:ident| $remote:expr) => {{
        use Executor::*;
        let executor = $executor.into();
        let $sql = $query.sql(Executor::dialect(&executor));
        macro_rules! run {
                ($db:expr) => {{
                    let mut q = $native;
                    for arg in &$query.args {
                        q = match arg {
                            Param::Text(s) => q.bind(s.as_ref()), Param::Integer(i) => q.bind(*i),
                            Param::Bool(b) => q.bind(*b), Param::Null => q.bind(None::<&str>),
                        };
                    }
                    dispatch!(@result $method, q.$method($db).await)
                }};
            }
        match executor {
            Pool(Database::SQLite(p)) => run!(p),
            Tx(Transaction::SQLite(t)) => run!(&mut **t),
            Pool(Database::Pg(p)) => run!(p),
            Tx(Transaction::Pg(t)) => run!(&mut **t),
            Pool(Database::My(p)) => run!(p),
            Tx(Transaction::My(t)) => run!(&mut **t),
            Pool(Database::Remote($conn)) => $remote,
            Tx(Transaction::Remote($conn)) => $remote,
        }
    }};
    (@result execute, $value:expr) => {
        $value.map(|result| result.rows_affected())
    };
    (@result $method:ident, $value:expr) => {
        $value
    };
}

impl Query<'_, ()> {
    pub(crate) async fn execute<'e>(self, db: impl Into<Executor<'e>>) -> Result<u64, Error> {
        dispatch!(db, self, sql, sqlx::query(&sql), execute, |conn| {
            conn.execute(&sql, self.params())
                .await
                .map_err(remote_error)
        })
    }
}
impl<T: Record> Query<'_, T> {
    pub(crate) async fn fetch_all<'e>(self, db: impl Into<Executor<'e>>) -> Result<Vec<T>, Error> {
        dispatch!(
            db,
            self,
            sql,
            sqlx::query_as::<_, T>(&sql),
            fetch_all,
            |conn| {
                let mut rows = conn
                    .query(&sql, self.params())
                    .await
                    .map_err(remote_error)?;
                let mut values = Vec::new();
                while let Some(row) = rows.next().await.map_err(remote_error)? {
                    values.push(T::remote(&row)?);
                }
                Ok(values)
            }
        )
    }
    pub(crate) async fn fetch_optional<'e>(
        self,
        db: impl Into<Executor<'e>>,
    ) -> Result<Option<T>, Error> {
        dispatch!(
            db,
            self,
            sql,
            sqlx::query_as::<_, T>(&sql),
            fetch_optional,
            |conn| {
                let mut rows = conn
                    .query(&sql, self.params())
                    .await
                    .map_err(remote_error)?;
                rows.next()
                    .await
                    .map_err(remote_error)?
                    .as_ref()
                    .map(T::remote)
                    .transpose()
            }
        )
    }
    pub(crate) async fn fetch_one<'e>(self, db: impl Into<Executor<'e>>) -> Result<T, Error> {
        self.fetch_optional(db).await?.ok_or(Error::RowNotFound)
    }
}
