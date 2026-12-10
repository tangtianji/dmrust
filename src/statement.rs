//! Prepared statements: parameter binding, execution, result-set creation.

use std::ffi::CString;

use crate::connection::Connection;
use crate::convert::{BindBuilder, ToSql};
use crate::cursor::{ColumnMeta, Cursor};
use crate::error::{self, Error, Result};
use crate::ffi::{self, DpiLibrary};

/// Server-declared metadata for one bind parameter.
#[derive(Debug, Clone, Copy)]
pub struct ParamMeta {
    pub sql_type: ffi::SDInt2,
    pub prec: ffi::ULong,
    pub scale: ffi::SDInt2,
    pub nullable: bool,
}

/// One reusable bind slot.
#[derive(Default)]
struct ParamSlot {
    ctype: ffi::SDInt2,
    dtype: ffi::SDInt2,
    prec: ffi::ULong,
    scale: ffi::SDInt2,
    /// Direct-bind payload, or an 8-byte pointer slot for the stream path.
    buf: Vec<u8>,
    ind: ffi::SLong,
    act: ffi::SLong,
    /// Payload for `DSQL_DATA_AT_EXEC`, kept alive until after `dpi_exec`.
    stream: Option<Vec<u8>>,
}

/// One row's bind data for one parameter (array-binding path).
struct RowBind {
    ctype: ffi::SDInt2,
    data: Vec<u8>,
    ind: ffi::SLong,
    act: ffi::SLong,
}

/// One parameter's fully-built array bind.
struct ArrayParam {
    ctype: ffi::SDInt2,
    dtype: ffi::SDInt2,
    prec: ffi::ULong,
    scale: ffi::SDInt2,
    /// bytes per element
    elem: usize,
    buf: Vec<u8>,
    inds: Vec<i64>,
    acts: Vec<i64>,
}

enum ArrayPlan {
    Feasible(Vec<ArrayParam>),
    Infeasible,
}

/// Fixed byte width of a C type, or None for variable-length types.
fn fixed_elem_size(ctype: ffi::SDInt2) -> Option<usize> {
    match ctype {
        ffi::DSQL_C_SSHORT | ffi::DSQL_C_USHORT => Some(2),
        ffi::DSQL_C_SLONG
        | ffi::DSQL_C_ULONG
        | ffi::DSQL_C_SBIGINT
        | ffi::DSQL_C_UBIGINT
        | ffi::DSQL_C_STINYINT
        | ffi::DSQL_C_UTINYINT
        | ffi::DSQL_C_BIT
        | ffi::DSQL_C_FLOAT => match ctype {
            ffi::DSQL_C_SBIGINT | ffi::DSQL_C_UBIGINT => Some(8),
            _ => Some(4),
        },
        ffi::DSQL_C_DOUBLE => Some(8),
        ffi::DSQL_C_DATE => Some(std::mem::size_of::<ffi::dpi_date_t>()),
        ffi::DSQL_C_TIME => Some(std::mem::size_of::<ffi::dpi_time_t>()),
        ffi::DSQL_C_TIMESTAMP => Some(std::mem::size_of::<ffi::dpi_timestamp_t>()),
        ffi::DSQL_C_INTERVAL_DAY_TO_SECOND => Some(std::mem::size_of::<ffi::dpi_interval_t>()),
        _ => None, // NCHAR / BINARY / NUMERIC / ... are variable
    }
}

/// A prepared DM statement.
///
/// Created via [`Connection::prepare`].  Bind buffers are reused across
/// executions, so repeated `execute` calls with the same statement avoid
/// reallocation.
pub struct Statement<'a> {
    conn: &'a Connection,
    stmt: ffi::DhStmt,
    #[allow(dead_code)]
    sql: CString,
    params: Vec<ParamMeta>,
    slots: Vec<ParamSlot>,
    /// current `DSQL_ATTR_PARAMSET_SIZE` value (tracked to avoid re-setting)
    paramset_size: usize,
}

impl<'a> Statement<'a> {
    pub(crate) fn prepare(conn: &'a Connection, sql: &str) -> Result<Self> {
        // Prefix unqualified table references with the connection's schema
        // (client-side rewrite; see crate::qualify).
        let final_sql: std::borrow::Cow<'_, str> = match conn.schema() {
            Some(schema) => crate::qualify::qualify_sql(schema, sql),
            None => std::borrow::Cow::Borrowed(sql),
        };
        let csql = CString::new(final_sql.as_bytes())
            .map_err(|_| Error::client("SQL text contains a NUL byte"))?;
        let fns = conn.fns();
        // SAFETY: live connection handle; fns outlive the statement.
        unsafe {
            let mut stmt: ffi::DhStmt = std::ptr::null_mut();
            let rt = (fns.dpi_alloc_stmt)(conn.handle(), &mut stmt);
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    stmt,
                    "dpi_alloc_stmt failed",
                ));
            }
            let rt = (fns.dpi_prepare)(stmt, csql.as_ptr());
            if !ffi::succeeded(rt) {
                let e = error::fetch_error(fns, ffi::DSQL_HANDLE_STMT, stmt, "prepare failed");
                (fns.dpi_free_stmt)(stmt);
                return Err(e);
            }

            // parameter metadata
            let mut nparams: ffi::UDInt2 = 0;
            let mut params = Vec::new();
            if ffi::succeeded((fns.dpi_number_params)(stmt, &mut nparams)) {
                params.reserve(nparams as usize);
                for i in 1..=nparams {
                    let mut sql_type: ffi::SDInt2 = 0;
                    let mut prec: ffi::ULong = 0;
                    let mut scale: ffi::SDInt2 = 0;
                    let mut nullable: ffi::SDInt2 = 0;
                    let rt = (fns.dpi_desc_param)(
                        stmt,
                        i,
                        &mut sql_type,
                        &mut prec,
                        &mut scale,
                        &mut nullable,
                    );
                    if !ffi::succeeded(rt) {
                        let e = error::fetch_error(
                            fns,
                            ffi::DSQL_HANDLE_STMT,
                            stmt,
                            "dpi_desc_param failed",
                        );
                        (fns.dpi_free_stmt)(stmt);
                        return Err(e);
                    }
                    params.push(ParamMeta {
                        sql_type,
                        prec,
                        scale,
                        nullable: nullable != 0,
                    });
                }
            }

            let slots: Vec<ParamSlot> = (0..params.len()).map(|_| ParamSlot::default()).collect();
            Ok(Statement {
                conn,
                stmt,
                sql: csql,
                params,
                slots,
                paramset_size: 0,
            })
        }
    }

    pub fn handle(&self) -> ffi::DhStmt {
        self.stmt
    }

    pub(crate) fn conn(&self) -> &'a Connection {
        self.conn
    }

    pub fn connection(&self) -> &'a Connection {
        self.conn
    }

    pub fn param_count(&self) -> usize {
        self.params.len()
    }

    pub fn param_meta(&self, i: usize) -> Option<&ParamMeta> {
        self.params.get(i)
    }

    /// Bind the given parameters and execute.  Returns the affected row
    /// count (`-1` when the server does not report one).
    pub fn execute(&mut self, params: &[&dyn ToSql]) -> Result<i64> {
        self.bind(params)?;
        self.exec()
    }

    /// Execute a statement known to have no parameters.
    pub fn execute_no_params(&mut self) -> Result<i64> {
        debug_assert!(self.params.is_empty());
        if !self.params.is_empty() {
            return Err(Error::client(format!(
                "statement expects {} parameter(s), got 0",
                self.params.len()
            )));
        }
        self.exec()
    }

    /// Bind parameters, execute, and return a [`Cursor`] over the result set.
    pub fn query(&mut self, params: &[&dyn ToSql]) -> Result<Cursor<'_, 'a>> {
        self.bind(params)?;
        self.exec()?;
        let cols = self.build_column_plan()?;
        if cols.is_empty() {
            return Err(Error::client(
                "statement produced no result set (use execute for DDL/DML)",
            ));
        }
        Cursor::new(self, cols)
    }

    /// Like [`query`](Self::query), but fetches `array_size` rows per server
    /// round-trip instead of the default [`DEFAULT_ARRAY_SIZE`].
    pub fn query_with_array_size(
        &mut self,
        params: &[&dyn ToSql],
        array_size: usize,
    ) -> Result<Cursor<'_, 'a>> {
        self.bind(params)?;
        self.exec()?;
        let cols = self.build_column_plan()?;
        if cols.is_empty() {
            return Err(Error::client(
                "statement produced no result set (use execute for DDL/DML)",
            ));
        }
        Cursor::new_with_array_size(self, cols, array_size)
    }

    /// Bind-and-execute for many parameter rows (dmPython-style
    /// `executemany`).
    ///
    /// Fast path: when every value is directly bindable (no streamed LOBs)
    /// and all rows agree on a C type per parameter, DPI's array interface
    /// (`DSQL_ATTR_PARAMSET_SIZE`) inserts all rows with a **single**
    /// `dpi_exec` — the same strategy dmPython uses.  Otherwise the driver
    /// falls back to bind-per-row + execute-per-row.
    pub fn execute_many(&mut self, rows: &[&[&dyn ToSql]]) -> Result<u64> {
        if rows.is_empty() {
            return Ok(0);
        }
        match self.try_array_bind(rows) {
            ArrayPlan::Feasible(mut plan) => self.exec_array(&mut plan),
            ArrayPlan::Infeasible => self.execute_many_loop(rows),
        }
    }

    fn execute_many_loop(&mut self, rows: &[&[&dyn ToSql]]) -> Result<u64> {
        let mut done = 0u64;
        for row in rows {
            self.bind(row)?;
            self.exec()?;
            done += 1;
        }
        Ok(done)
    }

    /// Collect every row's bindings and decide whether the array path works.
    fn try_array_bind(&mut self, rows: &[&[&dyn ToSql]]) -> ArrayPlan {
        let nparams = self.params.len();
        let nrows = rows.len();
        if nparams == 0 {
            // nothing to array-bind; identical statements → loop path
            return ArrayPlan::Infeasible;
        }
        let enc = self.conn.encoding();
        let mut binds: Vec<Vec<RowBind>> =
            (0..nparams).map(|_| Vec::with_capacity(nrows)).collect();
        for row in rows {
            if row.len() != nparams {
                // leave error reporting to the loop path
                return ArrayPlan::Infeasible;
            }
            for (i, p) in row.iter().enumerate() {
                let meta = &self.params[i];
                let mut b = BindBuilder::new(meta.sql_type, meta.prec, meta.scale, enc);
                if p.to_sql(&mut b).is_err() {
                    return ArrayPlan::Infeasible;
                }
                if b.stream.is_some() {
                    return ArrayPlan::Infeasible; // streamed value: loop path
                }
                binds[i].push(RowBind {
                    ctype: b.ctype,
                    data: std::mem::take(&mut b.buf),
                    ind: b.ind,
                    act: b.act,
                });
            }
        }

        let mut plan = Vec::with_capacity(nparams);
        for i in 0..nparams {
            let meta = &self.params[i];
            // effective ctype: first non-NULL binding wins
            let ctype = binds[i]
                .iter()
                .find(|rb| rb.ind != ffi::DSQL_NULL_DATA)
                .map(|rb| rb.ctype)
                .unwrap_or(ffi::DSQL_C_NCHAR);
            // every non-NULL binding must use the same ctype
            if binds[i]
                .iter()
                .any(|rb| rb.ind != ffi::DSQL_NULL_DATA && rb.ctype != ctype)
            {
                return ArrayPlan::Infeasible;
            }
            let elem = match fixed_elem_size(ctype) {
                Some(n) => n,
                None => {
                    // variable length: widest row wins (min 1 byte)
                    binds[i]
                        .iter()
                        .filter(|rb| rb.ind != ffi::DSQL_NULL_DATA)
                        .map(|rb| rb.data.len())
                        .max()
                        .unwrap_or(1)
                        .max(1)
                }
            };
            let mut buf = vec![0u8; elem * nrows];
            let mut inds = vec![0i64; nrows];
            let mut acts = vec![0i64; nrows];
            for (r, rb) in binds[i].iter().enumerate() {
                inds[r] = rb.ind;
                acts[r] = rb.act;
                if rb.ind != ffi::DSQL_NULL_DATA && !rb.data.is_empty() {
                    let n = rb.data.len().min(elem);
                    buf[r * elem..r * elem + n].copy_from_slice(&rb.data[..n]);
                }
            }
            plan.push(ArrayParam {
                ctype,
                dtype: meta.sql_type,
                prec: meta.prec,
                scale: meta.scale,
                elem,
                buf,
                inds,
                acts,
            });
        }
        ArrayPlan::Feasible(plan)
    }

    /// Bind all parameters as arrays and execute once.
    fn exec_array(&mut self, plan: &mut [ArrayParam]) -> Result<u64> {
        let nrows = plan.first().map(|p| p.inds.len()).unwrap_or(0);
        let fns = self.conn.fns();
        // SAFETY: live statement handle.
        unsafe {
            // parameter set size (value goes in the pointer field)
            if self.paramset_size != nrows {
                let rt = (fns.dpi_set_stmt_attr)(
                    self.stmt,
                    ffi::DSQL_ATTR_PARAMSET_SIZE,
                    nrows as ffi::DHandle,
                    0,
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_STMT,
                        self.stmt,
                        "set PARAMSET_SIZE failed",
                    ));
                }
                self.paramset_size = nrows;
            }
            for (i, p) in plan.iter_mut().enumerate() {
                let rt = (fns.dpi_bind_param2)(
                    self.stmt,
                    (i + 1) as ffi::UDInt2,
                    ffi::DSQL_PARAM_INPUT,
                    p.ctype,
                    p.dtype,
                    p.prec,
                    p.scale,
                    p.buf.as_mut_ptr() as ffi::DHandle,
                    p.elem as ffi::SLong,
                    p.inds.as_mut_ptr(),
                    p.acts.as_mut_ptr(),
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_STMT,
                        self.stmt,
                        "dpi_bind_param2 (array) failed",
                    ));
                }
            }
            let rt = (fns.dpi_exec)(self.stmt);
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    self.stmt,
                    "array exec failed",
                ));
            }
            let mut rc: i64 = -99;
            if ffi::succeeded((fns.dpi_row_count)(self.stmt, &mut rc)) && rc >= 0 {
                Ok(rc as u64)
            } else {
                Ok(nrows as u64)
            }
        }
    }

    /// Bind every parameter from `params` into the reusable slots.
    fn bind(&mut self, params: &[&dyn ToSql]) -> Result<()> {
        if params.len() != self.slots.len() {
            return Err(Error::client(format!(
                "statement expects {} parameter(s), got {}",
                self.slots.len(),
                params.len()
            )));
        }
        let fns = self.conn.fns();
        // SAFETY: live statement handle.
        unsafe {
            // make sure a previous array bind doesn't leak into this one
            if self.paramset_size != 1 {
                let rt = (fns.dpi_set_stmt_attr)(
                    self.stmt,
                    ffi::DSQL_ATTR_PARAMSET_SIZE,
                    1usize as ffi::DHandle,
                    0,
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_STMT,
                        self.stmt,
                        "reset PARAMSET_SIZE failed",
                    ));
                }
                self.paramset_size = 1;
            }
            for (i, slot) in self.slots.iter_mut().enumerate() {
                let meta = &self.params[i];
                let mut b =
                    BindBuilder::new(meta.sql_type, meta.prec, meta.scale, self.conn.encoding());
                params[i].to_sql(&mut b)?;

                if let Some(data) = b.stream.take() {
                    // stream path: the bind buffer is an 8-byte slot holding
                    // the address of the payload (dmPython vt_LongString).
                    let ptr = data.as_ptr() as u64;
                    slot.act = data.len() as ffi::SLong;
                    slot.buf = ptr.to_le_bytes().to_vec();
                    slot.stream = Some(data);
                    slot.ind = ffi::DSQL_DATA_AT_EXEC;
                } else {
                    slot.buf = b.buf;
                    // slack for NUL termination / server-side conversions
                    slot.buf.reserve(16);
                    slot.stream = None;
                    slot.ind = b.ind;
                    slot.act = b.act;
                }
                slot.ctype = b.ctype;
                slot.dtype = b.dtype;
                slot.prec = b.prec;
                slot.scale = b.scale;

                let buf_len = if slot.stream.is_some() {
                    8
                } else {
                    slot.buf.len() as ffi::SLong
                };

                let rt = (fns.dpi_bind_param2)(
                    self.stmt,
                    (i + 1) as ffi::UDInt2,
                    ffi::DSQL_PARAM_INPUT,
                    slot.ctype,
                    slot.dtype,
                    slot.prec,
                    slot.scale,
                    slot.buf.as_mut_ptr() as ffi::DHandle,
                    buf_len,
                    &mut slot.ind,
                    &mut slot.act,
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_STMT,
                        self.stmt,
                        "dpi_bind_param2 failed",
                    ));
                }
            }
        }
        Ok(())
    }

    /// `dpi_exec` plus the `DSQL_NEED_DATA` streaming protocol.
    fn exec(&mut self) -> Result<i64> {
        let fns = self.conn.fns();
        // SAFETY: live statement handle.
        unsafe {
            let rt = (fns.dpi_exec)(self.stmt);
            let rt = if rt == ffi::DSQL_NEED_DATA {
                self.put_stream_data()?;
                ffi::DSQL_SUCCESS
            } else {
                rt
            };
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    self.stmt,
                    "exec failed",
                ));
            }
            let mut rc: i64 = -99;
            if ffi::succeeded((fns.dpi_row_count)(self.stmt, &mut rc)) {
                Ok(rc)
            } else {
                Ok(-1)
            }
        }
    }

    /// Feed streamed parameter data after `dpi_exec` reported
    /// `DSQL_NEED_DATA` (mirrors dmPython's `vLong_PutData`).
    unsafe fn put_stream_data(&mut self) -> Result<()> {
        let fns = self.conn.fns();
        // per-parameter: ask DPI whether this position needs data
        for slot in self.slots.iter_mut() {
            let Some(data) = slot.stream.clone() else {
                continue;
            };
            let rt = (fns.dpi_param_data)(self.stmt, std::ptr::null_mut());
            if rt == ffi::DSQL_SUCCESS || rt == ffi::DSQL_PARAM_DATA_AVAILABLE {
                continue;
            }
            if rt != ffi::DSQL_NEED_DATA {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    self.stmt,
                    "dpi_param_data failed during streaming",
                ));
            }
            let rt = (fns.dpi_put_data)(
                self.stmt,
                data.as_ptr() as ffi::DHandle,
                data.len() as ffi::SLong,
            );
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    self.stmt,
                    "dpi_put_data failed",
                ));
            }
        }
        // final confirmation
        let rt = (fns.dpi_param_data)(self.stmt, std::ptr::null_mut());
        if rt != ffi::DSQL_SUCCESS && rt != ffi::DSQL_PARAM_DATA_AVAILABLE {
            return Err(error::fetch_error(
                fns,
                ffi::DSQL_HANDLE_STMT,
                self.stmt,
                "streamed parameter data incomplete",
            ));
        }
        Ok(())
    }

    /// Inspect the result set produced by the last execution.
    fn build_column_plan(&mut self) -> Result<Vec<ColumnMeta>> {
        let fns = self.conn.fns();
        // SAFETY: live statement handle.
        unsafe {
            let mut ncols: ffi::SDInt2 = 0;
            let rt = (fns.dpi_number_columns)(self.stmt, &mut ncols);
            if !ffi::succeeded(rt) || ncols <= 0 {
                return Ok(Vec::new());
            }
            let mut cols = Vec::with_capacity(ncols as usize);
            for i in 1..=ncols {
                let mut name_buf = [0u8; 512];
                let mut name_len: ffi::SDInt2 = 0;
                let mut sqltype: ffi::SDInt2 = 0;
                let mut col_sz: ffi::ULong = 0;
                let mut dec_digits: ffi::SDInt2 = 0;
                let mut nullable: ffi::SDInt2 = 0;
                let rt = (fns.dpi_desc_column)(
                    self.stmt,
                    i,
                    name_buf.as_mut_ptr() as *mut std::os::raw::c_char,
                    name_buf.len() as ffi::SDInt2,
                    &mut name_len,
                    &mut sqltype,
                    &mut col_sz,
                    &mut dec_digits,
                    &mut nullable,
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_STMT,
                        self.stmt,
                        "dpi_desc_column failed",
                    ));
                }
                let name = {
                    let l = (name_len.max(0) as usize).min(name_buf.len());
                    let l = if name_len > 0 { l } else { 0 };
                    String::from_utf8_lossy(&name_buf[..l]).into_owned()
                };
                cols.push(ColumnMeta::plan(
                    name,
                    sqltype,
                    col_sz,
                    dec_digits,
                    nullable != 0,
                ));
            }
            Ok(cols)
        }
    }

    /// Close the result cursor of this statement, if open.
    pub fn close_cursor(&self) {
        // SAFETY: statement handle remains valid.
        unsafe {
            let _ = (self.conn.fns().dpi_close_cursor)(self.stmt);
        }
    }
}

impl Drop for Statement<'_> {
    fn drop(&mut self) {
        // SAFETY: statement handle is owned by this Statement.
        unsafe {
            let fns = self.conn.fns();
            let _ = (fns.dpi_free_stmt)(self.stmt);
        }
    }
}

/// Allow tests/other modules to see the DPI library a statement uses.
impl<'a> Statement<'a> {
    pub fn dpi(&self) -> &'static DpiLibrary {
        self.conn.dpi()
    }
}
