//! One query layer for SQLite and Postgres over sqlx::Any. SQL is written with `?` placeholders
//! and rewritten to `$n` for Postgres. All integers are BIGINT, booleans are 0/1, ids are TEXT.

use sqlx::{
    any::{AnyPoolOptions, AnyRow},
    AnyPool, Row,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

pub enum Val {
    S(String),
    Os(Option<String>),
    I(i64),
    Oi(Option<i64>),
    B(Vec<u8>),
    Ob(Option<Vec<u8>>),
}
impl From<&str> for Val {
    fn from(v: &str) -> Self {
        Val::S(v.into())
    }
}
impl From<String> for Val {
    fn from(v: String) -> Self {
        Val::S(v)
    }
}
impl From<&String> for Val {
    fn from(v: &String) -> Self {
        Val::S(v.clone())
    }
}
impl From<i64> for Val {
    fn from(v: i64) -> Self {
        Val::I(v)
    }
}
impl From<Vec<u8>> for Val {
    fn from(v: Vec<u8>) -> Self {
        Val::B(v)
    }
}
impl From<Option<String>> for Val {
    fn from(v: Option<String>) -> Self {
        Val::Os(v)
    }
}
impl From<Option<&str>> for Val {
    fn from(v: Option<&str>) -> Self {
        Val::Os(v.map(String::from))
    }
}
impl From<Option<i64>> for Val {
    fn from(v: Option<i64>) -> Self {
        Val::Oi(v)
    }
}
impl From<Option<Vec<u8>>> for Val {
    fn from(v: Option<Vec<u8>>) -> Self {
        Val::Ob(v)
    }
}

#[macro_export]
macro_rules! p {
    ($($x:expr),* $(,)?) => { vec![$($crate::db::Val::from($x)),*] };
}

#[derive(Clone)]
pub struct Db {
    pub pool: AnyPool,
    pub pg: bool,
}

/// (table, column, definition) for columns that older databases do not have yet.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("api_keys", "allowed_ips", "TEXT"),
    ("users", "approval", "TEXT NOT NULL DEFAULT 'approved'"),
    ("users", "display_name", "TEXT"),
    ("apps", "aibot_mode", "TEXT"),
    ("apps", "bot_id", "TEXT"),
    ("apps", "conn_state", "TEXT"),
    ("apps", "conn_since", "BIGINT"),
    ("apps", "last_ping_at", "BIGINT"),
    ("apps", "last_error", "TEXT"),
    ("apps", "welcome_text", "TEXT"),
    ("apps", "auto_stream", "BIGINT NOT NULL DEFAULT 0"),
    ("apps", "sync_reply", "BIGINT NOT NULL DEFAULT 0"),
    ("apps", "stream_placeholder", "TEXT"),
    ("outbox", "recalled_at", "BIGINT"),
];

const SCHEMA: &str = include_str!("../migrations/schema.sql");

impl Db {
    pub async fn connect(url: &str) -> anyhow::Result<Db> {
        sqlx::any::install_default_drivers();
        let pg = url.starts_with("postgres");
        if !pg && !url.starts_with("sqlite") {
            anyhow::bail!("DATABASE_URL must start with sqlite:// or postgres://");
        }
        if !pg {
            if let Some(path) = url.strip_prefix("sqlite://").map(|s| s.split('?').next().unwrap_or("")) {
                if let Some(dir) = std::path::Path::new(path).parent() {
                    if !dir.as_os_str().is_empty() {
                        std::fs::create_dir_all(dir)?;
                    }
                }
            }
        }
        // SQLite: a single connection serializes writers and avoids SQLITE_BUSY. We never hold one across awaits.
        let pool = AnyPoolOptions::new().max_connections(if pg { 10 } else { 1 }).connect(url).await?;
        let db = Db { pool, pg };
        if !pg {
            db.exec("PRAGMA journal_mode=WAL", vec![]).await?;
            db.exec("PRAGMA busy_timeout=5000", vec![]).await?;
        }
        db.migrate().await?;
        Ok(db)
    }

    async fn migrate(&self) -> anyhow::Result<()> {
        let blob = if self.pg { "BYTEA" } else { "BLOB" };
        let sql = SCHEMA.replace("{BLOB}", blob);
        for stmt in sql.split(';') {
            let s = stmt.trim();
            if !s.is_empty() {
                self.exec(s, vec![]).await?;
            }
        }
        // Columns added after v0.1: probe, then ALTER (CREATE IF NOT EXISTS does not add columns).
        for (table, col, def) in ADDED_COLUMNS {
            if self.exec(&format!("SELECT {col} FROM {table} LIMIT 0"), vec![]).await.is_err() {
                self.exec(&format!("ALTER TABLE {table} ADD COLUMN {col} {def}"), vec![]).await?;
            }
        }
        Ok(())
    }

    fn rewrite(&self, sql: &str) -> String {
        if !self.pg {
            return sql.to_string();
        }
        let mut out = String::with_capacity(sql.len() + 8);
        let mut n = 0;
        for ch in sql.chars() {
            if ch == '?' {
                n += 1;
                out.push('$');
                out.push_str(&n.to_string());
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn bind<'q>(
        q: sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>>,
        v: Val,
    ) -> sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments<'q>> {
        match v {
            Val::S(x) => q.bind(x),
            Val::Os(x) => q.bind(x),
            Val::I(x) => q.bind(x),
            Val::Oi(x) => q.bind(x),
            Val::B(x) => q.bind(x),
            Val::Ob(x) => q.bind(x),
        }
    }

    pub async fn exec(&self, sql: &str, args: Vec<Val>) -> anyhow::Result<u64> {
        let sql = self.rewrite(sql);
        let mut q = sqlx::query(&sql);
        for a in args {
            q = Self::bind(q, a);
        }
        Ok(q.execute(&self.pool).await?.rows_affected())
    }

    pub async fn all(&self, sql: &str, args: Vec<Val>) -> anyhow::Result<Vec<AnyRow>> {
        let sql = self.rewrite(sql);
        let mut q = sqlx::query(&sql);
        for a in args {
            q = Self::bind(q, a);
        }
        Ok(q.fetch_all(&self.pool).await?)
    }

    pub async fn one(&self, sql: &str, args: Vec<Val>) -> anyhow::Result<Option<AnyRow>> {
        let sql = self.rewrite(sql);
        let mut q = sqlx::query(&sql);
        for a in args {
            q = Self::bind(q, a);
        }
        Ok(q.fetch_optional(&self.pool).await?)
    }

    pub async fn count(&self, sql: &str, args: Vec<Val>) -> anyhow::Result<i64> {
        Ok(self.one(sql, args).await?.map(|r| r.try_get::<i64, _>(0).unwrap_or(0)).unwrap_or(0))
    }

    /// Suffix for queue claims: Postgres lets concurrent workers skip rows another worker holds.
    pub fn skip_locked(&self) -> &'static str {
        if self.pg {
            " FOR UPDATE SKIP LOCKED"
        } else {
            ""
        }
    }
}

pub fn s(r: &AnyRow, c: &str) -> String {
    r.try_get::<String, _>(c).unwrap_or_default()
}
pub fn os(r: &AnyRow, c: &str) -> Option<String> {
    r.try_get::<Option<String>, _>(c).ok().flatten()
}
pub fn i(r: &AnyRow, c: &str) -> i64 {
    r.try_get::<i64, _>(c).unwrap_or(0)
}
pub fn oi(r: &AnyRow, c: &str) -> Option<i64> {
    r.try_get::<Option<i64>, _>(c).ok().flatten()
}
pub fn ob(r: &AnyRow, c: &str) -> Option<Vec<u8>> {
    r.try_get::<Option<Vec<u8>>, _>(c).ok().flatten()
}
pub fn b(r: &AnyRow, c: &str) -> Vec<u8> {
    r.try_get::<Vec<u8>, _>(c).unwrap_or_default()
}




/// Best-effort bookkeeping writes log instead of disappearing: a failed state
/// update used to vanish into `let _ =`, leaving stale rows with no trace.
pub fn note<T>(r: anyhow::Result<T>, what: &str) {
    if let Err(e) = r {
        tracing::warn!("db write failed ({what}): {e:#}");
    }
}
