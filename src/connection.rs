//! Connection management: options, login, transactions.

use std::ffi::CString;
use std::fmt;
use std::time::Duration;

use crate::charset::{self, ConnEncoding};
use crate::convert::ToSql;
use crate::cursor::Row;
use crate::error::{self, Error, Result};
use crate::ffi::{self, DpiLibrary};
use crate::statement::Statement;

/// How to reach a DM server.
///
/// ```no_run
/// use dm_rust::ConnectOptions;
/// # fn main() -> dm_rust::Result<()> {
/// let opts = ConnectOptions::new("127.0.0.1:5236", "SYSDBA", "secret");
/// let conn = dm_rust::Connection::connect(&opts)?;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct ConnectOptions {
    /// `host`, `host:port`, or `host:port/dbname`.
    server: String,
    user: String,
    password: String,
    /// Ask the server to convert to UTF-8 (recommended; the default).
    request_utf8: bool,
    autocommit: Option<bool>,
    login_timeout: Option<Duration>,
    connection_timeout: Option<Duration>,
    /// Schema used to qualify unqualified table names in every statement.
    ///
    /// The driver rewrites SQL on the client side (see [`crate::qualify`]):
    /// `SELECT * FROM t1` becomes `SELECT * FROM <schema>.t1` before the
    /// statement is prepared.  This does **not** change the server-side
    /// session schema — objects referenced without qualification in DDL
    /// (`CREATE TABLE`, ...) and exotic constructs are passed through
    /// unchanged.
    current_schema: Option<String>,
    application_name: Option<String>,
    /// Enable DPI message compression (server support required).
    compress: bool,
    /// Explicit path to libdmdpi.so (overrides the global search).
    dpi_path: Option<String>,
}

impl ConnectOptions {
    pub fn new(
        server: impl Into<String>,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        ConnectOptions {
            server: server.into(),
            user: user.into(),
            password: password.into(),
            request_utf8: true,
            autocommit: None,
            login_timeout: None,
            connection_timeout: None,
            current_schema: None,
            application_name: None,
            compress: false,
            dpi_path: None,
        }
    }

    pub fn request_utf8(mut self, yes: bool) -> Self {
        self.request_utf8 = yes;
        self
    }
    pub fn autocommit(mut self, yes: bool) -> Self {
        self.autocommit = Some(yes);
        self
    }
    pub fn login_timeout(mut self, d: Duration) -> Self {
        self.login_timeout = Some(d);
        self
    }
    pub fn connection_timeout(mut self, d: Duration) -> Self {
        self.connection_timeout = Some(d);
        self
    }
    pub fn current_schema(mut self, s: impl Into<String>) -> Self {
        self.current_schema = Some(s.into());
        self
    }
    pub fn application_name(mut self, s: impl Into<String>) -> Self {
        self.application_name = Some(s.into());
        self
    }
    pub fn compress(mut self, yes: bool) -> Self {
        self.compress = yes;
        self
    }
    pub fn dpi_path(mut self, p: impl Into<String>) -> Self {
        self.dpi_path = Some(p.into());
        self
    }
    pub fn server(&self) -> &str {
        &self.server
    }
    pub fn user(&self) -> &str {
        &self.user
    }
    /// Default qualification schema, if one was set (see
    /// [`current_schema`](Self::current_schema)).
    pub fn schema(&self) -> Option<&str> {
        self.current_schema.as_deref()
    }

    /// Build connection options from environment variables.
    ///
    /// | Variable    | Meaning                                          | Required |
    /// |-------------|--------------------------------------------------|:--------:|
    /// | `DM_HOST`   | `host`, `host:port`, or `host:port/dbname`       | yes      |
    /// | `DM_USER`   | login user                                       | yes      |
    /// | `DM_PASS`   | login password (may be empty)                    | yes      |
    /// | `DM_SCHEMA` | default schema for qualifying unqualified names  | no       |
    ///
    /// There are **no built-in defaults**: every connection parameter comes
    /// from the caller or the environment.  `DM_DPI_PATH` (explicit
    /// libdmdpi.so location) is honoured by the DPI loader independently.
    /// Remaining knobs (timeouts, autocommit, compression, application
    /// name, …) keep their builder defaults and can be chained after this
    /// call.
    ///
    /// ```no_run
    /// use dm_rust::ConnectOptions;
    /// # fn main() -> dm_rust::Result<()> {
    /// let opts = ConnectOptions::from_env()?
    ///     .login_timeout(std::time::Duration::from_secs(10));
    /// let conn = dm_rust::Connection::connect(&opts)?;
    /// # Ok(()) }
    /// ```
    pub fn from_env() -> Result<Self> {
        Self::from_env_values(
            std::env::var("DM_HOST").ok(),
            std::env::var("DM_USER").ok(),
            std::env::var("DM_PASS").ok(),
            std::env::var("DM_SCHEMA").ok(),
        )
    }

    fn from_env_values(
        host: Option<String>,
        user: Option<String>,
        password: Option<String>,
        schema: Option<String>,
    ) -> Result<Self> {
        let host = host
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::client("DM_HOST is not set (e.g. DM_HOST=<host>:5236)"))?;
        let user = user
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::client("DM_USER is not set (login user)"))?;
        // password must be present, but may legitimately be empty
        let password =
            password.ok_or_else(|| Error::client("DM_PASS is not set (login password)"))?;
        let mut opts = ConnectOptions::new(host, user, password);
        if let Some(s) = schema.filter(|s| !s.trim().is_empty()) {
            opts = opts.current_schema(s);
        }
        Ok(opts)
    }
}

impl fmt::Debug for ConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectOptions")
            .field("server", &self.server)
            .field("user", &self.user)
            .field("password", &"[redacted]")
            .finish()
    }
}

/// A connection to a DM database.
///
/// A `Connection` is **not** `Sync`: DPI handles must not be used concurrently
/// from several threads.  It is `Send`, so it can be moved between threads
/// (e.g. owned by a task).  Use [`crate::Pool`] for concurrent workloads.
pub struct Connection {
    dpi: &'static DpiLibrary,
    env: ffi::DhEnv,
    con: ffi::DhCon,
    encoding: ConnEncoding,
    local_code: ffi::SDInt4,
    autocommit: bool,
    closed: bool,
    server_version: String,
    /// schema prefixed onto unqualified table references (see qualify)
    qualify_schema: Option<String>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("closed", &self.closed)
            .field("autocommit", &self.autocommit)
            .field("charset", &charset::charset_name(self.local_code))
            .field("qualify_schema", &self.qualify_schema)
            .finish()
    }
}

// Connection owns raw DPI handles that are only touched through &self methods
// on the owning thread.  Moving it to another thread is safe as long as no
// other thread references it; Rust's ownership rules already guarantee that.
unsafe impl Send for Connection {}

impl Connection {
    /// Connect using the process-wide (lazily loaded) DPI library.
    pub fn connect(opts: &ConnectOptions) -> Result<Self> {
        if let Some(p) = &opts.dpi_path {
            ffi::set_dpi_path(p.clone());
        }
        let dpi: &'static DpiLibrary = match ffi::global() {
            Ok(d) => d,
            Err(e) => return Err(Error::dpi_not_found(e.clone())),
        };
        Self::connect_with(dpi, opts)
    }

    /// Connect with a specific already-loaded DPI library.
    pub fn connect_with(dpi: &'static DpiLibrary, opts: &ConnectOptions) -> Result<Self> {
        let fns = &dpi.fns;
        // SAFETY: dpi.fns points into a loaded library that outlives this call.
        unsafe {
            let mut env: ffi::DhEnv = std::ptr::null_mut();
            let rt = (fns.dpi_alloc_env)(&mut env);
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_ENV,
                    env,
                    "dpi_alloc_env failed",
                ));
            }

            let mut con: ffi::DhCon = std::ptr::null_mut();
            let rt = (fns.dpi_alloc_con)(env, &mut con);
            if !ffi::succeeded(rt) {
                (fns.dpi_free_env)(env);
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_DBC,
                    con,
                    "dpi_alloc_con failed",
                ));
            }

            // ---- pre-login attributes ----
            // NOTE: for numeric connection attributes DPI expects the value
            // itself cast into the `val` pointer field (dmPython does the
            // same: `(dpointer)autocommit`); for string attributes `val` is
            // a real pointer.
            if opts.request_utf8 {
                let v: ffi::SDInt4 = ffi::PG_UTF8;
                let _ = (fns.dpi_set_con_attr)(
                    con,
                    ffi::DSQL_ATTR_LOCAL_CODE,
                    v as usize as ffi::DHandle,
                    0,
                );
            }
            if let Some(ac) = opts.autocommit {
                let v: u64 = if ac {
                    ffi::DSQL_AUTOCOMMIT_ON
                } else {
                    ffi::DSQL_AUTOCOMMIT_OFF
                };
                let _ = (fns.dpi_set_con_attr)(
                    con,
                    ffi::DSQL_ATTR_AUTOCOMMIT,
                    v as usize as ffi::DHandle,
                    0,
                );
            }
            if let Some(d) = opts.login_timeout {
                let v: ffi::SDInt4 = d.as_secs() as ffi::SDInt4;
                let _ = (fns.dpi_set_con_attr)(
                    con,
                    ffi::DSQL_ATTR_LOGIN_TIMEOUT,
                    v as usize as ffi::DHandle,
                    0,
                );
            }
            if let Some(d) = opts.connection_timeout {
                let v: ffi::SDInt4 = d.as_secs() as ffi::SDInt4;
                let _ = (fns.dpi_set_con_attr)(
                    con,
                    ffi::DSQL_ATTR_CONNECTION_TIMEOUT,
                    v as usize as ffi::DHandle,
                    0,
                );
            }
            if let Some(app) = &opts.application_name {
                let cs = CString::new(app.as_bytes())
                    .map_err(|_| Error::client("application_name contains NUL"))?;
                let _ = (fns.dpi_set_con_attr)(
                    con,
                    ffi::DSQL_ATTR_APP_NAME,
                    cs.as_ptr() as ffi::DHandle,
                    cs.as_bytes().len() as ffi::SDInt4,
                );
            }
            if opts.compress {
                let v: ffi::SDInt4 = 1;
                let _ = (fns.dpi_set_con_attr)(
                    con,
                    ffi::DSQL_ATTR_COMPRESS_MSG,
                    v as usize as ffi::DHandle,
                    0,
                );
            }

            // ---- login ----
            let server = CString::new(opts.server.as_bytes())
                .map_err(|_| Error::client("server string contains NUL"))?;
            let user = CString::new(opts.user.as_bytes())
                .map_err(|_| Error::client("user contains NUL"))?;
            let pwd = CString::new(opts.password.as_bytes())
                .map_err(|_| Error::client("password contains NUL"))?;
            let rt = (fns.dpi_login)(con, server.as_ptr(), user.as_ptr(), pwd.as_ptr());
            if !ffi::succeeded(rt) {
                let e = error::fetch_error(fns, ffi::DSQL_HANDLE_DBC, con, "login failed");
                (fns.dpi_free_con)(con);
                (fns.dpi_free_env)(env);
                return Err(e);
            }

            // ---- effective charset ----
            let mut local_code: ffi::SDInt4 = 0;
            let mut len: ffi::SDInt4 = 0;
            let rt = (fns.dpi_get_con_attr)(
                con,
                ffi::DSQL_ATTR_LOCAL_CODE,
                &mut local_code as *mut ffi::SDInt4 as ffi::DHandle,
                0,
                &mut len,
            );
            if !ffi::succeeded(rt) || local_code <= 0 {
                local_code = ffi::PG_UTF8;
            }
            let encoding = ConnEncoding::from_local_code(local_code);

            // ---- effective autocommit ----
            let mut ac: u64 = ffi::DSQL_AUTOCOMMIT_ON;
            let mut len2: ffi::SDInt4 = 0;
            let mut autocommit = true;
            if ffi::succeeded((fns.dpi_get_con_attr)(
                con,
                ffi::DSQL_ATTR_AUTOCOMMIT,
                &mut ac as *mut u64 as ffi::DHandle,
                0,
                &mut len2,
            )) {
                autocommit = ac != 0;
            }

            // ---- server version (informational) ----
            let mut server_version = String::new();
            let mut vbuf = [0u8; 256];
            let mut vlen: ffi::SDInt4 = 0;
            if ffi::succeeded((fns.dpi_get_con_attr)(
                con,
                ffi::DSQL_ATTR_SERVER_VERSION,
                vbuf.as_mut_ptr() as ffi::DHandle,
                vbuf.len() as ffi::SDInt4,
                &mut vlen,
            )) && vlen > 0
            {
                let l = (vlen as usize).min(vbuf.len());
                server_version = String::from_utf8_lossy(&vbuf[..l]).into_owned();
            }

            Ok(Connection {
                dpi,
                env,
                con,
                encoding,
                local_code,
                autocommit,
                closed: false,
                server_version,
                qualify_schema: opts.current_schema.clone(),
            })
        }
    }

    // -- accessors ---------------------------------------------------------

    pub fn fns(&self) -> &'static ffi::DpiFns {
        &self.dpi.fns
    }

    pub fn dpi(&self) -> &'static DpiLibrary {
        self.dpi
    }

    pub fn handle(&self) -> ffi::DhCon {
        self.con
    }

    pub fn encoding(&self) -> &ConnEncoding {
        &self.encoding
    }

    pub fn local_code(&self) -> ffi::SDInt4 {
        self.local_code
    }

    pub fn charset_name(&self) -> &'static str {
        charset::charset_name(self.local_code)
    }

    pub fn server_version(&self) -> &str {
        &self.server_version
    }

    pub fn autocommit(&self) -> bool {
        self.autocommit
    }

    pub fn set_autocommit(&mut self, yes: bool) -> Result<()> {
        let v: u64 = if yes {
            ffi::DSQL_AUTOCOMMIT_ON
        } else {
            ffi::DSQL_AUTOCOMMIT_OFF
        };
        // SAFETY: self.con is a live connection handle.  Numeric attributes
        // take the value itself in the pointer field (dmPython convention).
        unsafe {
            let rt = (self.fns().dpi_set_con_attr)(
                self.con,
                ffi::DSQL_ATTR_AUTOCOMMIT,
                v as usize as ffi::DHandle,
                0,
            );
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    self.fns(),
                    ffi::DSQL_HANDLE_DBC,
                    self.con,
                    "set autocommit failed",
                ));
            }
        }
        self.autocommit = yes;
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Cheap liveness probe (checks the `CONNECTION_DEAD` attribute).
    pub fn is_valid(&self) -> bool {
        if self.closed {
            return false;
        }
        let mut dead: u64 = 0;
        let mut len: ffi::SDInt4 = 0;
        // SAFETY: live connection handle.
        unsafe {
            let rt = (self.fns().dpi_get_con_attr)(
                self.con,
                ffi::DSQL_ATTR_CONNECTION_DEAD,
                &mut dead as *mut u64 as ffi::DHandle,
                0,
                &mut len,
            );
            ffi::succeeded(rt) && dead == 0
        }
    }

    // -- transactions ------------------------------------------------------

    pub fn commit(&self) -> Result<()> {
        self.check_open()?;
        if !self.transaction_active() {
            // nothing to commit (e.g. autocommit mode): treat as success
            return Ok(());
        }
        // SAFETY: live connection handle.
        unsafe {
            let rt = (self.fns().dpi_commit)(self.con);
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    self.fns(),
                    ffi::DSQL_HANDLE_DBC,
                    self.con,
                    "commit failed",
                ));
            }
        }
        Ok(())
    }

    pub fn rollback(&self) -> Result<()> {
        self.check_open()?;
        if !self.transaction_active() {
            return Ok(());
        }
        // SAFETY: live connection handle.
        unsafe {
            let rt = (self.fns().dpi_rollback)(self.con);
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    self.fns(),
                    ffi::DSQL_HANDLE_DBC,
                    self.con,
                    "rollback failed",
                ));
            }
        }
        Ok(())
    }

    /// Whether the server reports an active transaction (DSQL_ATTR_TRX_STATE).
    fn transaction_active(&self) -> bool {
        let mut state: u64 = 0;
        let mut len: ffi::SDInt4 = 0;
        // SAFETY: live connection handle.
        unsafe {
            ffi::succeeded((self.fns().dpi_get_con_attr)(
                self.con,
                12404, // DSQL_ATTR_TRX_STATE
                &mut state as *mut u64 as ffi::DHandle,
                0,
                &mut len,
            )) && state == 1 // DSQL_TRX_ACTIVE
        }
    }

    /// Run `f` inside a transaction: commit on success, rollback on error or
    /// panic.  Temporarily disables autocommit if necessary.
    pub fn transaction<T, F>(&mut self, f: F) -> Result<T>
    where
        F: FnOnce(&Self) -> Result<T>,
    {
        let prev = self.autocommit;
        if prev {
            self.set_autocommit(false)?;
        }
        let result = f(self);
        match &result {
            Ok(_) => {
                if let Err(e) = self.commit() {
                    if prev {
                        let _ = self.set_autocommit(true);
                    }
                    return Err(e);
                }
            }
            Err(_) => {
                let _ = self.rollback();
            }
        }
        if prev {
            let _ = self.set_autocommit(true);
        }
        result
    }

    // -- statements --------------------------------------------------------

    /// Prepare a statement for later execution.
    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        self.check_open()?;
        Statement::prepare(self, sql)
    }

    /// Execute a statement that takes no parameters (DDL, DML, ...).
    /// Returns the affected row count.
    pub fn execute(&self, sql: &str) -> Result<i64> {
        self.check_open()?;
        let mut stmt = Statement::prepare(self, sql)?;
        stmt.execute_no_params()
    }

    /// Execute and return every row of the result set (convenience for
    /// small-to-medium queries).
    pub fn query_all(&self, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Row>> {
        self.check_open()?;
        let mut stmt = Statement::prepare(self, sql)?;
        let mut cur = stmt.query(params)?;
        cur.fetch_all()
    }

    pub fn check_open(&self) -> Result<()> {
        if self.closed {
            Err(Error::broken("connection is closed"))
        } else {
            Ok(())
        }
    }

    /// Explicitly close the connection (idempotent).
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        // SAFETY: handles are valid until freed here.
        unsafe {
            let fns = &self.dpi.fns;
            let _ = (fns.dpi_logout)(self.con);
            let _ = (fns.dpi_free_con)(self.con);
            let _ = (fns.dpi_free_env)(self.env);
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.close();
    }
}

impl Connection {
    /// The schema this connection prefixes onto unqualified table
    /// references (see [`crate::qualify`]), if any.
    pub fn schema(&self) -> Option<&str> {
        self.qualify_schema.as_deref()
    }

    /// Change the qualification schema for subsequent statements.
    ///
    /// Purely client-side: no SQL is sent to the server.  Pass `None` to
    /// disable qualification.
    pub fn set_schema(&mut self, schema: Option<impl AsRef<str>>) {
        self.qualify_schema = schema
            .map(|s| s.as_ref().to_string())
            .filter(|s| !s.is_empty());
    }

    /// The server-side session schema (`DSQL_ATTR_CURRENT_SCHEMA`), for
    /// diagnostics only — the driver's qualification is independent of it.
    pub fn session_schema(&self) -> Option<String> {
        let mut buf = [0u8; 256];
        let mut len: ffi::SDInt4 = 0;
        // SAFETY: live connection handle.
        unsafe {
            if ffi::succeeded((self.fns().dpi_get_con_attr)(
                self.con,
                ffi::DSQL_ATTR_CURRENT_SCHEMA,
                buf.as_mut_ptr() as ffi::DHandle,
                buf.len() as ffi::SDInt4,
                &mut len,
            )) && len > 0
            {
                let l = (len as usize).min(buf.len());
                let s = String::from_utf8_lossy(&buf[..l]).trim().to_string();
                if !s.is_empty() && s != "\0" {
                    return Some(s);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn options_debug_redacts_password() {
        let o = super::ConnectOptions::new("h:1", "u", "secret");
        let s = format!("{:?}", o);
        assert!(s.contains("[redacted]"));
        assert!(!s.contains("secret"));
    }

    #[test]
    fn from_env_values_validation() {
        use super::ConnectOptions as O;
        // missing / blank required values are rejected
        assert!(O::from_env_values(None, Some("u".into()), Some("p".into()), None).is_err());
        assert!(
            O::from_env_values(Some("  ".into()), Some("u".into()), Some("p".into()), None)
                .is_err()
        );
        assert!(O::from_env_values(Some("h".into()), None, Some("p".into()), None).is_err());
        assert!(O::from_env_values(Some("h".into()), Some("u".into()), None, None).is_err());
        // empty password is allowed (DM installations may have none)
        let o = O::from_env_values(
            Some("h:5236".into()),
            Some("u".into()),
            Some(String::new()),
            None,
        )
        .unwrap();
        assert_eq!(o.server(), "h:5236");
        assert_eq!(o.user(), "u");
        assert_eq!(o.schema(), None);
        // schema applied when present; blank schema ignored
        let o2 = O::from_env_values(
            Some("h".into()),
            Some("u".into()),
            Some("p".into()),
            Some("S1".into()),
        )
        .unwrap();
        assert_eq!(o2.schema(), Some("S1"));
        let o3 = O::from_env_values(
            Some("h".into()),
            Some("u".into()),
            Some("p".into()),
            Some(" ".into()),
        )
        .unwrap();
        assert_eq!(o3.schema(), None);
    }
}
