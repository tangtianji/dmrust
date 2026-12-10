//! A minimal, synchronous connection pool.
//!
//! DM handles are not thread-safe, so a pool hands out whole [`Connection`]
//! objects, one per thread, and recycles them on drop.  For async runtimes,
//! wrap checkout in `spawn_blocking`.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::connection::{ConnectOptions, Connection};
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct PoolOptions {
    pub max_open: usize,
    pub min_idle: usize,
    /// how long `get()` waits for a free connection before failing
    pub acquire_timeout: Duration,
    /// idle connections older than this are closed on return
    pub max_idle: Duration,
}

impl Default for PoolOptions {
    fn default() -> Self {
        PoolOptions {
            max_open: 10,
            min_idle: 1,
            acquire_timeout: Duration::from_secs(30),
            max_idle: Duration::from_secs(600),
        }
    }
}

struct Idle {
    conn: Connection,
    since: Instant,
}

struct Inner {
    idle: Vec<Idle>,
    open: usize,
}

/// Thread-safe pool of [`Connection`]s.
pub struct Pool {
    opts: ConnectOptions,
    pool_opts: PoolOptions,
    inner: Mutex<Inner>,
    cv: Condvar,
    closed: std::sync::atomic::AtomicBool,
}

impl Pool {
    pub fn new(opts: ConnectOptions, pool_opts: PoolOptions) -> Result<Self> {
        // warm one connection eagerly so misconfiguration fails fast
        let probe = Connection::connect(&opts)?;
        let min_idle = pool_opts.min_idle.min(pool_opts.max_open);
        let mut idle = Vec::with_capacity(min_idle.max(1));
        idle.push(Idle {
            conn: probe,
            since: Instant::now(),
        });
        Ok(Pool {
            opts,
            pool_opts,
            inner: Mutex::new(Inner { idle, open: 1 }),
            cv: Condvar::new(),
            closed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Check out a connection.  Blocks up to `acquire_timeout`.
    pub fn get(&self) -> Result<PooledConn<'_>> {
        if self.is_closed() {
            return Err(Error::broken("pool is closed"));
        }
        let deadline = Instant::now() + self.pool_opts.acquire_timeout;
        let mut inner = self.lock_inner();
        loop {
            // recycle an idle connection?
            if let Some(idle) = inner.idle.pop() {
                if idle.since.elapsed() > self.pool_opts.max_idle || !idle.conn.is_valid() {
                    drop(idle.conn);
                    inner.open -= 1;
                    // fall through to create a new one below
                } else {
                    let conn = idle.conn;
                    // a returned connection may hold an open transaction
                    if !conn.autocommit() {
                        let _ = conn.rollback();
                    }
                    return Ok(PooledConn {
                        pool: self,
                        conn: Some(conn),
                    });
                }
            }
            if inner.open < self.pool_opts.max_open {
                inner.open += 1;
                drop(inner);
                match Connection::connect(&self.opts) {
                    Ok(conn) => {
                        // pool may have been closed while we connected
                        return Ok(PooledConn {
                            pool: self,
                            conn: Some(conn),
                        });
                    }
                    Err(e) => {
                        let mut inner = self.lock_inner();
                        inner.open -= 1;
                        return Err(e);
                    }
                }
            }
            // wait for a return
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::client("timed out waiting for a pooled connection"));
            }
            let (next_inner, _) = self
                .cv
                .wait_timeout(inner, deadline - now)
                .map_err(|_| Error::client("condvar error"))?;
            inner = next_inner;
        }
    }

    /// Number of currently open (checked-out + idle) connections.
    pub fn open(&self) -> usize {
        self.lock_inner().open
    }

    /// Number of idle connections ready for checkout.
    pub fn idle(&self) -> usize {
        self.lock_inner().idle.len()
    }

    /// Close the pool: wake all waiters; idle connections are dropped when
    /// the pool itself is dropped.  Checked-out connections return to a
    /// dead pool and are closed.
    pub fn close(&self) {
        let mut inner = self.lock_inner();
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        inner.idle.clear();
        self.cv.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn give_back(&self, conn: Connection) {
        let mut inner = self.lock_inner();
        if self.is_closed() {
            drop(conn);
            inner.open = inner.open.saturating_sub(1);
            self.cv.notify_all();
            return;
        }
        let c = conn;
        if !c.autocommit() {
            let _ = c.rollback();
        }
        inner.idle.push(Idle {
            conn: c,
            since: Instant::now(),
        });
        self.cv.notify_one();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.close();
    }
}

/// A checked-out pool connection.  Returns itself to the pool on drop.
pub struct PooledConn<'p> {
    pool: &'p Pool,
    conn: Option<Connection>,
}

impl<'p> PooledConn<'p> {
    /// The underlying connection.
    pub fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("connection already taken")
    }
    pub fn conn_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().expect("connection already taken")
    }
    /// Permanently discard this connection instead of recycling it.
    pub fn discard(mut self) {
        self.conn = None;
    }
}

impl std::ops::Deref for PooledConn<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn()
    }
}

impl Drop for PooledConn<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.pool.give_back(conn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_options_default() {
        let o = PoolOptions::default();
        assert_eq!(o.max_open, 10);
    }
}
