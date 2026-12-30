use av_core::error::{AppError, AppResult};
use r2d2::{Pool, PooledConnection};
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub type DbConn = PooledConnection<SqliteConnectionManager>;

#[derive(Debug)]
struct SqliteInit;

impl r2d2::CustomizeConnection<Connection, rusqlite::Error> for SqliteInit {
    fn on_acquire(&self, conn: &mut Connection) -> Result<(), rusqlite::Error> {
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", -8000)?; // ~8 MiB cap per conn
        Ok(())
    }
}

#[derive(Clone)]
pub struct DbPool {
    pool: Pool<SqliteConnectionManager>,
    path: PathBuf,
}

impl DbPool {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let manager = SqliteConnectionManager::file(path);
        let pool = Pool::builder()
            .max_size(6)
            .min_idle(Some(1))
            .idle_timeout(Some(Duration::from_secs(60)))
            .connection_customizer(Box::new(SqliteInit))
            .build(manager)
            .map_err(|e| AppError::internal(format!("open sqlite pool: {e}")))?;

        let db_pool = Self {
            pool,
            path: path.to_path_buf(),
        };
        {
            let conn = db_pool.conn()?;
            crate::migrate::migrate(&conn)?;
        }
        Ok(db_pool)
    }

    pub fn conn(&self) -> AppResult<DbConn> {
        self.pool
            .get()
            .map_err(|e| AppError::internal(format!("db pool get: {e}")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn checkpoint_truncate(&self) {
        if let Ok(conn) = self.pool.get() {
            let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
        }
    }
}
