//! Result-set cursors: column metadata, buffered array fetch, row decoding.

use std::sync::Arc;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::convert::FromSql;
use crate::error::{self, Error, Result};
use crate::ffi::{self, DpiLibrary};
use crate::statement::Statement;
use crate::types::{Decimal, Interval, SqlType, Value};

/// Default number of rows fetched per server round-trip.
pub const DEFAULT_ARRAY_SIZE: usize = 100;

/// How a column's raw bytes are interpreted after a fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchKind {
    /// 4-byte signed integer (SLONG)
    I32,
    /// 8-byte double
    F64,
    /// NUL-capable text buffer, interpreted per SQL type
    Str,
    /// raw binary buffer
    Bytes,
    Date,
    Time,
    Timestamp,
    /// LOB locator column (CLOB / BLOB)
    Lob,
    /// `dpi_interval_t` buffer (day-to-second intervals)
    IntervalDs,
}

/// Metadata + fetch plan for one result column.
#[derive(Debug, Clone)]
pub struct ColumnMeta {
    pub name: String,
    pub sql_type: SqlType,
    pub type_code: ffi::SDInt2,
    /// size / display size reported by the server
    pub size: ffi::ULong,
    /// decimal digits (scale) for numeric types
    pub scale: ffi::SDInt2,
    pub nullable: bool,
    /// C representation requested at bind time
    pub ctype: ffi::SDInt2,
    /// bytes per element in the bound buffer
    pub elem_size: usize,
    pub kind: FetchKind,
    pub is_lob: bool,
}

impl ColumnMeta {
    pub(crate) fn plan(
        name: String,
        type_code: ffi::SDInt2,
        size: ffi::ULong,
        scale: ffi::SDInt2,
        nullable: bool,
    ) -> ColumnMeta {
        let sql_type = SqlType::from_code(type_code);
        let sz = size as usize;
        // generous element sizes; buffers are allocated once per cursor
        let (ctype, elem_size, kind, is_lob) = match sql_type {
            SqlType::TinyInt
            | SqlType::SmallInt
            | SqlType::Int
            | SqlType::Boolean
            | SqlType::Bit => (ffi::DSQL_C_SLONG, 4, FetchKind::I32, false),
            SqlType::Double => (ffi::DSQL_C_DOUBLE, 8, FetchKind::F64, false),
            SqlType::BigInt => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_mul(4).max(32) + 16,
                FetchKind::Str,
                false,
            ),
            SqlType::Float => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_mul(4).max(64) + 16,
                FetchKind::Str,
                false,
            ),
            SqlType::Dec => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_add(64).max(256),
                FetchKind::Str,
                false,
            ),
            SqlType::Char => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_mul(4).max(2000) + 16,
                FetchKind::Str,
                false,
            ),
            SqlType::Varchar => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_mul(4).max(4096) + 16,
                FetchKind::Str,
                false,
            ),
            SqlType::RowId => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_mul(4).max(64) + 16,
                FetchKind::Str,
                false,
            ),
            SqlType::TimeTz | SqlType::TimestampTz => (
                ffi::DSQL_C_NCHAR,
                sz.saturating_mul(4).max(128) + 16,
                FetchKind::Str,
                false,
            ),
            SqlType::Binary => (
                ffi::DSQL_C_BINARY,
                sz.saturating_add(16).max(2000),
                FetchKind::Bytes,
                false,
            ),
            SqlType::VarBinary => (
                ffi::DSQL_C_BINARY,
                sz.saturating_add(16).max(8188),
                FetchKind::Bytes,
                false,
            ),
            SqlType::Date => (ffi::DSQL_C_DATE, 6, FetchKind::Date, false),
            SqlType::Time => (ffi::DSQL_C_TIME, 6, FetchKind::Time, false),
            SqlType::Timestamp => (ffi::DSQL_C_TIMESTAMP, 16, FetchKind::Timestamp, false),
            SqlType::Clob | SqlType::Blob => (
                ffi::DSQL_C_LOB_HANDLE,
                std::mem::size_of::<ffi::DhLobLctr>(),
                FetchKind::Lob,
                true,
            ),
            SqlType::IntervalYear | SqlType::IntervalMonth | SqlType::IntervalYearToMonth => {
                (ffi::DSQL_C_NCHAR, 64, FetchKind::Str, false)
            }
            SqlType::IntervalDay
            | SqlType::IntervalHour
            | SqlType::IntervalMinute
            | SqlType::IntervalSecond
            | SqlType::IntervalDayToHour
            | SqlType::IntervalDayToMinute
            | SqlType::IntervalDayToSecond
            | SqlType::IntervalHourToMinute
            | SqlType::IntervalHourToSecond
            | SqlType::IntervalMinuteToSecond => (
                ffi::DSQL_C_INTERVAL_DAY_TO_SECOND,
                std::mem::size_of::<ffi::dpi_interval_t>(),
                FetchKind::IntervalDs,
                false,
            ),
            SqlType::Unknown(_) => (ffi::DSQL_C_NCHAR, 4096, FetchKind::Str, false),
        };
        ColumnMeta {
            name,
            sql_type,
            type_code,
            size,
            scale,
            nullable,
            ctype,
            elem_size,
            kind,
            is_lob,
        }
    }
}

/// One result row.
#[derive(Clone)]
pub struct Row {
    values: Vec<Value>,
    cols: Arc<Vec<ColumnMeta>>,
}

impl Row {
    pub fn columns(&self) -> &[ColumnMeta] {
        &self.cols
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    pub fn values(&self) -> &[Value] {
        &self.values
    }
    pub fn iter(&self) -> std::slice::Iter<'_, Value> {
        self.values.iter()
    }

    /// Borrow the raw value at `i`.
    pub fn value(&self, i: usize) -> Result<&Value> {
        self.values
            .get(i)
            .ok_or_else(|| Error::client(format!("column index {i} out of range")))
    }

    /// Typed extraction by index.
    pub fn get<T: FromSql>(&self, i: usize) -> Result<T> {
        T::from_value(self.value(i)?)
    }

    /// Typed extraction by column name (first match, case-sensitive).
    pub fn get_by_name<T: FromSql>(&self, name: &str) -> Result<T> {
        let i = self
            .cols
            .iter()
            .position(|c| c.name == name)
            .ok_or_else(|| Error::client(format!("no column named '{name}'")))?;
        self.get(i)
    }

    /// Typed extraction returning None for NULL columns.
    pub fn try_get<T: FromSql>(&self, i: usize) -> Result<Option<T>> {
        let v = self.value(i)?;
        if v.is_null() {
            Ok(None)
        } else {
            T::from_value(v).map(Some)
        }
    }

    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.name == name)
    }
}

impl std::fmt::Debug for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Row([")?;
        for (i, v) in self.values.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}={}", self.cols[i].name, v)?;
        }
        write!(f, "])")
    }
}

/// A forward-only cursor over a statement's result set.
///
/// Rows are fetched in pages (default [`DEFAULT_ARRAY_SIZE`] rows per server
/// round-trip) into reused column buffers; [`Row`]s handed out are fully
/// materialized snapshots, so they stay valid after the next fetch.
pub struct Cursor<'s, 'a> {
    stmt: &'s Statement<'a>,
    cols: Arc<Vec<ColumnMeta>>,
    array_size: usize,
    bufs: Vec<Vec<u8>>,
    inds: Vec<Vec<ffi::SLong>>,
    acts: Vec<Vec<ffi::SLong>>,
    /// pre-allocated LOB locators, one per fetched row, per LOB column
    lob_locs: Vec<Vec<ffi::DhLobLctr>>,
    bound: bool,
    fetched: usize,
    pos: usize,
    exhausted: bool,
    total: i64,
    rows_returned: u64,
}

impl<'s, 'a> Cursor<'s, 'a> {
    pub(crate) fn new(stmt: &'s Statement<'a>, cols: Vec<ColumnMeta>) -> Result<Self> {
        Self::create(stmt, cols, DEFAULT_ARRAY_SIZE)
    }

    /// Create a cursor fetching `array_size` rows per round-trip.
    pub(crate) fn new_with_array_size(
        stmt: &'s Statement<'a>,
        cols: Vec<ColumnMeta>,
        array_size: usize,
    ) -> Result<Self> {
        Self::create(stmt, cols, array_size.max(1))
    }

    fn create(stmt: &'s Statement<'a>, cols: Vec<ColumnMeta>, array_size: usize) -> Result<Self> {
        let mut cur = Cursor {
            stmt,
            cols: Arc::new(cols),
            array_size,
            bufs: Vec::new(),
            inds: Vec::new(),
            acts: Vec::new(),
            lob_locs: Vec::new(),
            bound: false,
            fetched: 0,
            pos: 0,
            exhausted: false,
            total: -1,
            rows_returned: 0,
        };
        // total row count, if known
        // SAFETY: live statement handle.
        unsafe {
            let mut rc: i64 = -99;
            if ffi::succeeded((stmt.conn().fns().dpi_row_count)(stmt.handle(), &mut rc)) {
                cur.total = rc;
            }
        }
        cur.bind_columns()?;
        Ok(cur)
    }

    pub fn columns(&self) -> &[ColumnMeta] {
        &self.cols
    }

    pub fn column_names(&self) -> impl Iterator<Item = &str> {
        self.cols.iter().map(|c| c.name.as_str())
    }

    /// Total row count reported by the server (-1 when unknown).
    pub fn rowcount(&self) -> i64 {
        self.total
    }

    /// Rows returned so far by this cursor.
    pub fn rows_returned(&self) -> u64 {
        self.rows_returned
    }

    fn bind_columns(&mut self) -> Result<()> {
        let fns = self.stmt.conn().fns();
        let n = self.array_size;
        // SAFETY: live statement handle.
        unsafe {
            self.bufs.clear();
            self.inds.clear();
            self.acts.clear();
            self.lob_locs.clear();

            for (j, c) in self.cols.iter().enumerate() {
                let total = c.elem_size * n + 16;
                let mut buf = vec![0u8; total];
                let mut inds = vec![0i64; n];
                let mut acts = vec![0i64; n];
                let mut locs = vec![std::ptr::null_mut::<std::ffi::c_void>(); n];

                if c.is_lob {
                    for (r, slot) in locs.iter_mut().enumerate() {
                        let mut loc: ffi::DhLobLctr = std::ptr::null_mut();
                        let rt = (fns.dpi_alloc_lob_locator2)(self.stmt.conn().handle(), &mut loc);
                        if !ffi::succeeded(rt) {
                            return Err(error::fetch_error(
                                fns,
                                ffi::DSQL_HANDLE_LOB_LOCATOR,
                                loc,
                                "dpi_alloc_lob_locator2 failed",
                            ));
                        }
                        *slot = loc;
                        let off = r * std::mem::size_of::<ffi::DhLobLctr>();
                        buf[off..off + std::mem::size_of::<ffi::DhLobLctr>()]
                            .copy_from_slice(&((loc as usize).to_ne_bytes()));
                    }
                }

                let rt = (fns.dpi_bind_col2)(
                    self.stmt.handle(),
                    (j + 1) as ffi::UDInt2,
                    c.ctype,
                    buf.as_mut_ptr() as ffi::DHandle,
                    c.elem_size as ffi::SLong,
                    inds.as_mut_ptr(),
                    acts.as_mut_ptr(),
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_STMT,
                        self.stmt.handle(),
                        "dpi_bind_col2 failed",
                    ));
                }
                self.bufs.push(buf);
                self.inds.push(inds);
                self.acts.push(acts);
                self.lob_locs.push(locs);
            }
            self.bound = true;
        }
        Ok(())
    }

    fn free_locators(&mut self) {
        // SAFETY: locators were allocated by this cursor.
        unsafe {
            let fns = self.stmt.conn().fns();
            for locs in self.lob_locs.iter_mut() {
                for loc in locs.iter_mut() {
                    if !(*loc).is_null() {
                        let _ = (fns.dpi_free_lob_locator)(*loc);
                        *loc = std::ptr::null_mut();
                    }
                }
            }
        }
    }

    /// Fetch the next page of rows.  Returns the number of rows now
    /// available in the current page (0 when exhausted).
    /// Fetch the next page of rows into the internal column buffers and
    /// return how many rows are now available (0 = exhausted).
    ///
    /// This is the low-level counterpart of [`fetch`](Self::fetch) and powers
    /// the zero-allocation [`col_*`](Self) accessors: after a call, row `r`
    /// (0 .. n) can be read directly from the buffers without materialising a
    /// [`Row`].  Borrowed values (`col_text`, `col_bytes`) stay valid only
    /// until the **next** `fetch_page` / `fetch` call.
    pub fn fetch_page(&mut self) -> Result<usize> {
        let fns = self.stmt.conn().fns();
        // SAFETY: live statement handle.
        unsafe {
            // NOTE: numeric statement attributes take the value itself in
            // the `val` pointer field (dmPython convention:
            // `(dpointer)realToGet`).  Passing a pointer-to-value instead
            // makes DPI reject the attribute and fetch with its default page
            // size, which can overflow the bound buffers.
            let nval: ffi::ULong = self.array_size as ffi::ULong;
            let rt = (fns.dpi_set_stmt_attr)(
                self.stmt.handle(),
                ffi::DSQL_ATTR_ROW_ARRAY_SIZE,
                nval as usize as ffi::DHandle,
                std::mem::size_of::<ffi::ULong>() as ffi::SDInt4,
            );
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    self.stmt.handle(),
                    "set ROW_ARRAY_SIZE failed",
                ));
            }
            let mut rows: ffi::ULong = 0;
            let rc = (fns.dpi_fetch)(self.stmt.handle(), &mut rows);
            if rc == ffi::DSQL_NO_DATA {
                return Ok(0);
            }
            if !ffi::succeeded(rc) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_STMT,
                    self.stmt.handle(),
                    "dpi_fetch failed",
                ));
            }
            // defensive: never hand out more rows than buffers exist for
            let rows = (rows as usize).min(self.array_size);
            self.fetched = rows;
            self.pos = 0;
            self.rows_returned += rows as u64;
            Ok(rows)
        }
    }

    // -- zero-allocation borrowed column accessors -------------------------
    //
    // These read straight out of the reusable column buffers filled by
    // `fetch_page`, so a tight read loop performs no per-row `Row` /
    // `Vec<Value>` / `String` allocation.  Borrowed results are valid until
    // the next fetch.  Use `col_value` for a fully decoded `Value`, or the
    // `Row`-based `fetch` for the convenient owned API.

    /// Number of columns in the result set.
    pub fn column_count(&self) -> usize {
        self.cols.len()
    }

    /// Column name by index.
    pub fn column_name(&self, j: usize) -> Option<&str> {
        self.cols.get(j).map(|c| c.name.as_str())
    }

    fn col_ref(&self, j: usize, r: usize) -> Result<(&ColumnMeta, &[u8], usize)> {
        let c = self
            .cols
            .get(j)
            .ok_or_else(|| Error::client(format!("column index {j} out of range")))?;
        if r >= self.fetched {
            return Err(Error::client(format!(
                "row {r} out of range (page holds {} rows)",
                self.fetched
            )));
        }
        let off = r * c.elem_size;
        let buf = &self.bufs[j];
        if off + c.elem_size > buf.len() {
            return Err(Error::client("internal: column buffer too small"));
        }
        Ok((c, buf, off))
    }

    /// Whether column `j` of row `r` is NULL.
    pub fn is_null(&self, j: usize, r: usize) -> bool {
        match self.cols.get(j) {
            Some(_) => self.inds[j][r] == ffi::DSQL_NULL_DATA,
            None => false,
        }
    }

    /// Read column `j` of row `r` as a 64-bit integer (no allocation).
    ///
    /// Handles binary INT columns and text-encoded BIGINT/FLOAT/DEC columns;
    /// `None` when NULL.
    pub fn col_i64(&self, j: usize, r: usize) -> Result<Option<i64>> {
        let (c, buf, off) = self.col_ref(j, r)?;
        if self.inds[j][r] == ffi::DSQL_NULL_DATA {
            return Ok(None);
        }
        match c.kind {
            FetchKind::I32 => {
                let b: [u8; 4] = buf[off..off + 4]
                    .try_into()
                    .map_err(|_| Error::client("internal: short I32 buffer"))?;
                Ok(Some(i32::from_le_bytes(b) as i64))
            }
            FetchKind::F64 => {
                let b: [u8; 8] = buf[off..off + 8]
                    .try_into()
                    .map_err(|_| Error::client("internal: short F64 buffer"))?;
                Ok(Some(f64::from_le_bytes(b) as i64))
            }
            FetchKind::Str => {
                let len = self.eff_len(j, r, c.elem_size);
                match parse_i64_bytes(&buf[off..off + len]) {
                    Some(v) => Ok(Some(v)),
                    None => Err(Error::client(format!(
                        "column '{}' is not an integer",
                        c.name
                    ))),
                }
            }
            _ => self.col_value_as_i64(j, r),
        }
    }

    fn col_value_as_i64(&self, j: usize, r: usize) -> Result<Option<i64>> {
        let c = &self.cols[j];
        match self.decode(j, c, r)? {
            Value::BigInt(v) => Ok(Some(v)),
            Value::Int(v) => Ok(Some(v as i64)),
            Value::Double(v) => Ok(Some(v as i64)),
            Value::Real(v) => Ok(Some(v as i64)),
            Value::Decimal(d) => Ok(Some(d.to_i64())),
            Value::Bool(b) => Ok(Some(b as i64)),
            Value::Null => Ok(None),
            other => Err(Error::client(format!(
                "column '{}' cannot be read as i64 ({other})",
                c.name
            ))),
        }
    }

    /// Read column `j` of row `r` as a 64-bit float (no allocation).
    pub fn col_f64(&self, j: usize, r: usize) -> Result<Option<f64>> {
        let (c, buf, off) = self.col_ref(j, r)?;
        if self.inds[j][r] == ffi::DSQL_NULL_DATA {
            return Ok(None);
        }
        match c.kind {
            FetchKind::F64 => {
                let b: [u8; 8] = buf[off..off + 8]
                    .try_into()
                    .map_err(|_| Error::client("internal: short F64 buffer"))?;
                Ok(Some(f64::from_le_bytes(b)))
            }
            FetchKind::I32 => {
                let b: [u8; 4] = buf[off..off + 4]
                    .try_into()
                    .map_err(|_| Error::client("internal: short I32 buffer"))?;
                Ok(Some(i32::from_le_bytes(b) as f64))
            }
            FetchKind::Str => {
                let len = self.eff_len(j, r, c.elem_size);
                let bytes = &buf[off..off + len];
                if let Some(v) = parse_f32_bytes(bytes) {
                    return Ok(Some(v as f64));
                }
                if let Some(v) = parse_i64_bytes(bytes) {
                    return Ok(Some(v as f64));
                }
                Err(Error::client(format!(
                    "column '{}' is not a number",
                    c.name
                )))
            }
            _ => {
                let c2 = &self.cols[j];
                match self.decode(j, c2, r)? {
                    Value::Double(v) => Ok(Some(v)),
                    Value::Real(v) => Ok(Some(v as f64)),
                    Value::Int(v) => Ok(Some(v as f64)),
                    Value::BigInt(v) => Ok(Some(v as f64)),
                    Value::Decimal(d) => Ok(Some(d.to_f64())),
                    Value::Null => Ok(None),
                    other => Err(Error::client(format!(
                        "column '{}' cannot be read as f64 ({other})",
                        c.name
                    ))),
                }
            }
        }
    }

    /// Borrow column `j` of row `r` as text (zero allocation).
    ///
    /// Only valid for character columns on a UTF-8 connection; returns
    /// `None` when NULL.  For non-text columns or non-UTF-8 connections use
    /// [`col_value`](Self::col_value).
    pub fn col_text(&self, j: usize, r: usize) -> Result<Option<&str>> {
        let (c, buf, off) = self.col_ref(j, r)?;
        if self.inds[j][r] == ffi::DSQL_NULL_DATA {
            return Ok(None);
        }
        match c.kind {
            FetchKind::Str => {
                let len = self.eff_len(j, r, c.elem_size);
                std::str::from_utf8(&buf[off..off + len])
                    .map(Some)
                    .map_err(|_| {
                        Error::client(format!(
                            "column '{}' is not valid UTF-8; use col_value",
                            c.name
                        ))
                    })
            }
            _ => Err(Error::client(format!(
                "column '{}' is not a text column; use col_value",
                c.name
            ))),
        }
    }

    /// Borrow column `j` of row `r` as bytes (zero allocation).
    ///
    /// Only valid for binary columns; `None` when NULL.
    pub fn col_bytes(&self, j: usize, r: usize) -> Result<Option<&[u8]>> {
        let (c, buf, off) = self.col_ref(j, r)?;
        if self.inds[j][r] == ffi::DSQL_NULL_DATA {
            return Ok(None);
        }
        match c.kind {
            FetchKind::Bytes => {
                let len = self.eff_len(j, r, c.elem_size);
                Ok(Some(&buf[off..off + len]))
            }
            _ => Err(Error::client(format!(
                "column '{}' is not a binary column; use col_value",
                c.name
            ))),
        }
    }

    /// Fully decode column `j` of row `r` into a [`Value`] (allocates as the
    /// type requires).  Works for every column type.
    pub fn col_value(&self, j: usize, r: usize) -> Result<Value> {
        let (c, _, _) = self.col_ref(j, r)?;
        self.decode(j, c, r)
    }

    /// Fetch the next row, or `None` when the result set is exhausted.
    pub fn fetch(&mut self) -> Result<Option<Row>> {
        if self.pos >= self.fetched {
            if self.exhausted {
                return Ok(None);
            }
            let n = self.fetch_page()?;
            if n == 0 {
                self.exhausted = true;
                return Ok(None);
            }
        }
        let row = self.make_row(self.pos)?;
        self.pos += 1;
        Ok(Some(row))
    }

    /// Drain the remaining result set into a Vec.
    pub fn fetch_all(&mut self) -> Result<Vec<Row>> {
        let mut out = Vec::new();
        while let Some(row) = self.fetch()? {
            out.push(row);
        }
        Ok(out)
    }

    fn make_row(&self, r: usize) -> Result<Row> {
        let mut values = Vec::with_capacity(self.cols.len());
        for (j, c) in self.cols.iter().enumerate() {
            values.push(self.decode(j, c, r)?);
        }
        Ok(Row {
            values,
            cols: self.cols.clone(),
        })
    }

    fn eff_len(&self, j: usize, r: usize, elem: usize) -> usize {
        let act = self.acts[j][r];
        let ind = self.inds[j][r];
        let l = if act > 0 {
            act
        } else if ind >= 0 {
            ind
        } else {
            0
        };
        (l as usize).min(elem)
    }

    fn decode(&self, j: usize, c: &ColumnMeta, r: usize) -> Result<Value> {
        let ind = self.inds[j][r];
        if ind == ffi::DSQL_NULL_DATA {
            return Ok(Value::Null);
        }
        let buf = &self.bufs[j];
        let off = r * c.elem_size;
        match c.kind {
            FetchKind::I32 => {
                let b: [u8; 4] = buf[off..off + 4]
                    .try_into()
                    .map_err(|_| Error::client("internal: short I32 buffer"))?;
                Ok(Value::Int(i32::from_le_bytes(b)))
            }
            FetchKind::F64 => {
                let b: [u8; 8] = buf[off..off + 8]
                    .try_into()
                    .map_err(|_| Error::client("internal: short F64 buffer"))?;
                Ok(Value::Double(f64::from_le_bytes(b)))
            }
            FetchKind::Bytes => {
                let len = self.eff_len(j, r, c.elem_size);
                Ok(Value::Bytes(buf[off..off + len].to_vec()))
            }
            FetchKind::Str => {
                let len = self.eff_len(j, r, c.elem_size);
                let bytes = &buf[off..off + len];
                // Numeric columns arrive as ASCII digit text in every DM
                // charset; parse straight from the bytes so the hot path
                // performs no String allocation per row.  Only if parsing
                // fails (unexpected content) do we fall back to a decoded
                // Text value.
                match c.sql_type {
                    SqlType::BigInt => {
                        return Ok(match parse_i64_bytes(bytes) {
                            Some(v) => Value::BigInt(v),
                            None => Value::Text(self.stmt.conn().encoding().decode(bytes)),
                        })
                    }
                    SqlType::Float => {
                        return Ok(match parse_f32_bytes(bytes) {
                            Some(v) => Value::Real(v),
                            None => Value::Text(self.stmt.conn().encoding().decode(bytes)),
                        })
                    }
                    SqlType::Dec => {
                        return Ok(match parse_decimal_bytes(bytes) {
                            Some(v) => Value::Decimal(v),
                            None => Value::Text(self.stmt.conn().encoding().decode(bytes)),
                        })
                    }
                    _ => {}
                }
                let text = self.stmt.conn().encoding().decode(bytes);
                Ok(Value::Text(text))
            }
            FetchKind::Date => {
                // SAFETY: buffer is sized elem_size * array_size.
                let s: ffi::dpi_date_t = unsafe { read_struct(buf, off) };
                match date_from_dpi(s) {
                    Some(d) => Ok(Value::Date(d)),
                    None => Ok(Value::Null),
                }
            }
            FetchKind::Time => {
                // SAFETY: buffer is sized elem_size * array_size.
                let s: ffi::dpi_time_t = unsafe { read_struct(buf, off) };
                Ok(Value::Time(
                    NaiveTime::from_hms_opt(s.hour as u32, s.minute as u32, s.second as u32)
                        .unwrap_or_default(),
                ))
            }
            FetchKind::Timestamp => {
                // SAFETY: buffer is sized elem_size * array_size.
                let s: ffi::dpi_timestamp_t = unsafe { read_struct(buf, off) };
                match timestamp_from_dpi(s) {
                    Some(t) => Ok(Value::Timestamp(t)),
                    None => Ok(Value::Null),
                }
            }
            FetchKind::Lob => self.read_lob(j, c, r),
            FetchKind::IntervalDs => {
                // SAFETY: buffer is sized elem_size * array_size.
                let iv: ffi::dpi_interval_t = unsafe { read_struct(buf, off) };
                Ok(interval_from_dpi(iv))
            }
        }
    }

    fn read_lob(&self, j: usize, c: &ColumnMeta, r: usize) -> Result<Value> {
        let fns = self.stmt.conn().fns();
        let off = r * std::mem::size_of::<ffi::DhLobLctr>();
        // SAFETY: buffer holds the locator handle for this row.
        let loc: ffi::DhLobLctr = unsafe { read_struct(&self.bufs[j], off) };
        if loc.is_null() {
            return Ok(Value::Null);
        }
        // SAFETY: locator belongs to this cursor's binding for row r.
        unsafe {
            let mut len: ffi::SLong = 0;
            let rt = (fns.dpi_lob_get_length)(loc, &mut len);
            if !ffi::succeeded(rt) {
                return Err(error::fetch_error(
                    fns,
                    ffi::DSQL_HANDLE_LOB_LOCATOR,
                    loc,
                    "dpi_lob_get_length failed",
                ));
            }
            if len <= 0 {
                return if c.sql_type == SqlType::Clob {
                    Ok(Value::Clob(String::new()))
                } else {
                    Ok(Value::Blob(Vec::new()))
                };
            }
            let is_clob = c.sql_type == SqlType::Clob;
            let ctype = if is_clob {
                ffi::DSQL_C_NCHAR
            } else {
                ffi::DSQL_C_BINARY
            };
            // For CLOB, `len` is characters and dpi_lob_read3 reports both
            // the unit count (data_get) and the byte count (data_get_bytes);
            // for BLOB, `len` is bytes and both outputs agree.
            const CHUNK: ffi::SLong = 1 << 20; // 1 Mi units per call
            let mut out: Vec<u8> = Vec::with_capacity(
                (if is_clob {
                    len.saturating_mul(2)
                } else {
                    len.saturating_add(64)
                })
                .min(8 << 20) as usize,
            );
            let mut pos: ffi::ULong = 1;
            let mut total: ffi::SLong = 0;
            let mut tmp = vec![
                0u8;
                if is_clob {
                    (CHUNK as usize) * 4 + 64
                } else {
                    CHUNK as usize + 64
                }
            ];
            loop {
                if total >= len {
                    break;
                }
                let want = (len - total).min(CHUNK);
                if want <= 0 {
                    break;
                }
                let mut got: ffi::SLong = 0;
                let mut got_bytes: ffi::SLong = 0;
                let rt = (fns.dpi_lob_read3)(
                    loc,
                    pos,
                    ctype,
                    want,
                    tmp.as_mut_ptr() as ffi::DHandle,
                    tmp.len() as ffi::SLong,
                    &mut got,
                    &mut got_bytes,
                );
                if !ffi::succeeded(rt) {
                    return Err(error::fetch_error(
                        fns,
                        ffi::DSQL_HANDLE_LOB_LOCATOR,
                        loc,
                        "dpi_lob_read3 failed",
                    ));
                }
                let append = if is_clob { got_bytes } else { got };
                if append <= 0 {
                    break;
                }
                let append = (append as usize).min(tmp.len());
                out.extend_from_slice(&tmp[..append]);
                pos += got.max(0) as ffi::ULong;
                total += got.max(0);
                if (got as i64) < want as i64 {
                    // fewer units than requested: end of the LOB
                    break;
                }
            }
            if is_clob {
                // trim a trailing NUL if present
                if out.last() == Some(&0) {
                    out.pop();
                }
                Ok(Value::Clob(self.stmt.conn().encoding().decode(&out)))
            } else {
                Ok(Value::Blob(out))
            }
        }
    }
}

impl<'s, 'a> Drop for Cursor<'s, 'a> {
    fn drop(&mut self) {
        if self.bound {
            // SAFETY: statement still alive (cursor borrows it).
            unsafe {
                let _ = (self.stmt.conn().fns().dpi_unbind_columns)(self.stmt.handle());
            }
        }
        self.free_locators();
    }
}

impl<'s, 'a> Iterator for &mut Cursor<'s, 'a> {
    type Item = Result<Row>;
    fn next(&mut self) -> Option<Self::Item> {
        match self.fetch() {
            Ok(Some(row)) => Some(Ok(row)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Allocation-free signed-integer parse over raw bytes (ASCII digits,
/// optional surrounding whitespace and sign).  Digits are ASCII in every DM
/// charset, so no UTF-8 decoding is required.
fn parse_i64_bytes(bytes: &[u8]) -> Option<i64> {
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        neg = bytes[i] == b'-';
        i += 1;
    }
    let mut v: i64 = 0;
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        v = v.checked_mul(10)?.checked_add((bytes[i] - b'0') as i64)?;
        digits += 1;
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i != bytes.len() {
        return None; // trailing garbage — not a plain integer
    }
    Some(if neg { -v } else { v })
}

/// Allocation-free single-precision float parse (delegates to f32 parsing
/// over a zero-copy UTF-8 view; digits and separators are ASCII).
fn parse_f32_bytes(bytes: &[u8]) -> Option<f32> {
    let s = std::str::from_utf8(bytes).ok()?.trim();
    s.parse::<f32>().ok()
}

/// Allocation-free decimal parse (delegates to [`Decimal`]'s FromStr over a
/// zero-copy UTF-8 view).
fn parse_decimal_bytes(bytes: &[u8]) -> Option<Decimal> {
    let s = std::str::from_utf8(bytes).ok()?.trim();
    s.parse::<Decimal>().ok()
}

unsafe fn read_struct<T: Copy>(buf: &[u8], off: usize) -> T {
    debug_assert!(off + std::mem::size_of::<T>() <= buf.len());
    std::ptr::read_unaligned(buf.as_ptr().add(off) as *const T)
}

fn date_from_dpi(s: ffi::dpi_date_t) -> Option<NaiveDate> {
    if s.year <= 0 || !(1..=12).contains(&s.month) || !(1..=31).contains(&s.day) {
        return None;
    }
    NaiveDate::from_ymd_opt(s.year as i32, s.month as u32, s.day as u32)
}

fn timestamp_from_dpi(s: ffi::dpi_timestamp_t) -> Option<NaiveDateTime> {
    if s.year <= 0 || s.month == 0 || s.day == 0 {
        return None;
    }
    let d = NaiveDate::from_ymd_opt(s.year as i32, s.month as u32, s.day as u32)?;
    let t =
        NaiveTime::from_hms_nano_opt(s.hour as u32, s.minute as u32, s.second as u32, s.fraction)?;
    Some(d.and_time(t))
}

fn interval_from_dpi(iv: ffi::dpi_interval_t) -> Value {
    let sign = if iv.interval_sign == 1 { -1 } else { 1 };
    match iv.interval_type {
        1 | 2 | 7 => {
            // year / month / year-to-month
            let ym = unsafe { iv.intval.year_month };
            Value::Interval(Interval::YearMonth {
                years: (ym.year as i64) * sign,
                months: (ym.month as i64) * sign,
            })
        }
        _ => {
            let ds = unsafe { iv.intval.day_second };
            Value::Interval(Interval::DaySecond {
                days: (ds.day as i64) * sign,
                hours: (ds.hour as i64) * sign,
                minutes: (ds.minute as i64) * sign,
                seconds: (ds.second as i64) * sign,
                nanos: (ds.fraction as i64) * sign,
            })
        }
    }
}

/// Convenience: read the DPI library behind a cursor's statement.
impl<'s, 'a> Cursor<'s, 'a> {
    pub fn dpi(&self) -> &'static DpiLibrary {
        self.stmt.dpi()
    }
}
