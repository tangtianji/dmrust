//! # dmrust — a high-performance Rust driver for the Dameng (达梦) database
//!
//! `dmrust` is a ground-up Rust rewrite of the ideas behind `dmPython`:
//! it talks to DM servers through the official DPI C API (`libdmdpi.so`),
//! which it **loads dynamically at runtime** (no build-time DM dependency),
//! and wraps it in an idiomatic, allocation-frugal Rust interface.
//!
//! ## Design highlights
//!
//! * **Runtime FFI** — [`libloading`] resolves `libdmdpi.so` on first use
//!   (search order: explicit path → `DM_DPI_PATH` → `LD_LIBRARY_PATH` →
//!   standard DM install dirs → dmPython wheels).  See [`ffi`].
//! * **Prepared-statement reuse** — bind buffers are allocated once per
//!   statement and reused across executions; `execute_many` prepares once.
//! * **Array fetch** — rows arrive in pages (default 100) into reused
//!   column-major buffers, like dmPython's `arraysize` but without the
//!   Python object overhead.
//! * **Typed values** — [`Value`] plus zero-cost-ish `FromSql` extraction;
//!   `ToSql` binding covers integers, floats, text, binary, dates/times,
//!   decimals (i128-exact), intervals.
//! * **Charset transparency** — asks the server for UTF-8 up front; falls
//!   back to GBK / GB18030 / BIG5 transcoding via `encoding_rs`.
//! * **LOB support** — CLOB/BLOB fetched through DPI locators, streamed in
//!   1 MiB chunks.
//! * **Streaming binds** — parameters larger than 4 KiB use DPI's
//!   `DATA_AT_EXEC` protocol, exactly like dmPython's long variables.
//! * **Pool** — a small synchronous [`Pool`] for concurrent workloads.
//!
//! ## Quick start
//!
//! ```no_run
//! use dm_rust::{ConnectOptions, FromSql};
//!
//! # fn main() -> dm_rust::Result<()> {
//! let opts = ConnectOptions::new("127.0.0.1:5236", "SYSDBA", "pwd");
//! let conn = dm_rust::Connection::connect(&opts)?;
//!
//! conn.execute("CREATE TABLE t(id INT, name VARCHAR(64))")?;
//!
//! let mut stmt = conn.prepare("INSERT INTO t VALUES (?, ?)")?;
//! stmt.execute(&[&1, &"hello"])?;
//! stmt.execute(&[&2, &"世界"])?;
//!
//! let mut sel = conn.prepare("SELECT id, name FROM t WHERE id > ?")?;
//! let mut cur = sel.query(&[&0])?;
//! while let Some(row) = cur.fetch()? {
//!     let id: i32 = row.get(0)?;
//!     let name: String = row.get(1)?;
//!     println!("{id} => {name}");
//! }
//! # Ok(()) }
//! ```
//!
//! ## Threading model
//!
//! DPI handles are single-threaded.  A [`Connection`] is `Send` but not
//! `Sync`; move it to whichever thread runs the work, or use [`Pool`].

pub mod charset;
pub mod connection;
pub mod convert;
pub mod cursor;
pub mod error;
pub mod ffi;
pub mod pool;
pub mod qualify;
pub mod statement;
pub mod types;

pub use connection::{ConnectOptions, Connection};
pub use convert::{FromSql, ToSql};
pub use cursor::{ColumnMeta, Cursor, Row, DEFAULT_ARRAY_SIZE};
pub use error::{Error, ErrorKind, Result};
pub use pool::{Pool, PoolOptions, PooledConn};
pub use statement::{ParamMeta, Statement};
pub use types::{Decimal, Interval, SqlType, Value};

/// Prelude: the items you almost always need.
pub mod prelude {
    pub use crate::charset::ConnEncoding;
    pub use crate::connection::{ConnectOptions, Connection};
    pub use crate::convert::{FromSql, ToSql};
    pub use crate::cursor::{Cursor, Row};
    pub use crate::error::{Error, ErrorKind, Result};
    pub use crate::pool::{Pool, PoolOptions};
    pub use crate::statement::Statement;
    pub use crate::types::{Decimal, Interval, SqlType, Value};
}

/// Version of this driver crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
