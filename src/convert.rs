//! Parameter binding (`ToSql`) and result extraction (`FromSql`).

use std::io::Write as _;

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::charset::ConnEncoding;
use crate::error::{Error, Result};
use crate::ffi;
use crate::types::{Decimal, Interval, Value};

/// Strings longer than this many bytes are bound with the DPI stream
/// interface (`DSQL_DATA_AT_EXEC` + `dpi_put_data`), exactly like dmPython's
/// `vt_LongString`.
pub const MAX_DIRECT_STRING_BYTES: usize = 4094;
/// Binary values longer than this many bytes use the stream interface.
pub const MAX_DIRECT_BINARY_BYTES: usize = 8188;

/// Accumulates one bound parameter.
///
/// The statement initialises a builder with the server-declared parameter
/// type (`dtype`, `prec`, `scale`); the [`ToSql`] implementation then fills
/// in the C representation (`ctype`) and the buffer.
pub struct BindBuilder<'e> {
    pub ctype: ffi::SDInt2,
    pub dtype: ffi::SDInt2,
    pub prec: ffi::ULong,
    pub scale: ffi::SDInt2,
    /// Bytes for a direct bind.
    pub buf: Vec<u8>,
    /// Indicator value passed to dpi_bind_param2.
    pub ind: ffi::SLong,
    /// Actual length passed to dpi_bind_param2.
    pub act: ffi::SLong,
    /// Payload for the stream (DATA_AT_EXEC) path, kept alive until after
    /// `dpi_exec` returns.
    pub stream: Option<Vec<u8>>,
    enc: &'e ConnEncoding,
}

impl<'e> BindBuilder<'e> {
    pub fn new(
        dtype: ffi::SDInt2,
        prec: ffi::ULong,
        scale: ffi::SDInt2,
        enc: &'e ConnEncoding,
    ) -> Self {
        BindBuilder {
            ctype: ffi::DSQL_C_NCHAR,
            dtype,
            prec,
            scale,
            buf: Vec::new(),
            ind: 0,
            act: 0,
            stream: None,
            enc,
        }
    }

    pub fn null(&mut self) {
        self.ctype = ffi::DSQL_C_NCHAR;
        self.buf.clear();
        self.ind = ffi::DSQL_NULL_DATA;
        self.act = 0;
        self.stream = None;
    }

    fn set_fixed(&mut self, ctype: ffi::SDInt2, bytes: &[u8]) {
        self.ctype = ctype;
        self.buf.clear();
        self.buf.extend_from_slice(bytes);
        self.ind = self.buf.len() as ffi::SLong;
        self.act = self.ind;
        self.stream = None;
    }

    pub fn set_bool(&mut self, v: bool) {
        self.set_fixed(ffi::DSQL_C_SLONG, &(v as i32).to_le_bytes());
    }

    pub fn set_i32(&mut self, v: i32) {
        self.set_fixed(ffi::DSQL_C_SLONG, &v.to_le_bytes());
    }

    /// 64-bit integers.
    ///
    /// When the server-declared placeholder type is `BIGINT`, bind as binary
    /// `DSQL_C_SBIGINT` (8-byte little-endian) — the wire-compact form used by
    /// the official Go-driver lineage (dm-pure), and measurably faster for
    /// array batches: the server skips per-row text→integer parsing.  For any
    /// other placeholder type (INT / DECIMAL / VARCHAR / …) keep dmPython's
    /// text binding (`vt_Bigint`), the universally safe representation.
    pub fn set_i64(&mut self, v: i64) {
        if self.dtype == ffi::DSQL_BIGINT {
            self.set_fixed(ffi::DSQL_C_SBIGINT, &v.to_le_bytes());
        } else {
            self.buf.clear();
            let _ = write!(self.buf, "{v}");
            self.finish_direct_text();
        }
    }

    pub fn set_f64(&mut self, v: f64) {
        self.set_fixed(ffi::DSQL_C_DOUBLE, &v.to_le_bytes());
    }

    /// Single-precision floats are bound as text (`vt_Float` behaviour),
    /// rendered straight into the reusable buffer (no allocation).
    pub fn set_f32(&mut self, v: f32) {
        self.buf.clear();
        let _ = write!(self.buf, "{v}");
        self.finish_direct_text();
    }

    pub fn set_date(&mut self, d: NaiveDate) {
        let s = ffi::dpi_date_t {
            year: d.year() as ffi::SDInt2,
            month: d.month() as ffi::UDInt2,
            day: d.day() as ffi::UDInt2,
        };
        self.set_fixed(
            ffi::DSQL_C_DATE,
            // SAFETY-free: transmute via bytes
            unsafe {
                std::slice::from_raw_parts(
                    (&s as *const ffi::dpi_date_t) as *const u8,
                    std::mem::size_of::<ffi::dpi_date_t>(),
                )
            },
        );
    }

    pub fn set_time(&mut self, t: NaiveTime) {
        let s = ffi::dpi_time_t {
            hour: t.hour() as ffi::UDInt2,
            minute: t.minute() as ffi::UDInt2,
            second: t.second() as ffi::UDInt2,
        };
        self.set_fixed(ffi::DSQL_C_TIME, unsafe {
            std::slice::from_raw_parts(
                (&s as *const ffi::dpi_time_t) as *const u8,
                std::mem::size_of::<ffi::dpi_time_t>(),
            )
        });
    }

    pub fn set_timestamp(&mut self, t: NaiveDateTime) {
        let s = ffi::dpi_timestamp_t {
            year: t.date().year() as ffi::SDInt2,
            month: t.date().month() as ffi::UDInt2,
            day: t.date().day() as ffi::UDInt2,
            hour: t.hour() as ffi::UDInt2,
            minute: t.minute() as ffi::UDInt2,
            second: t.second() as ffi::UDInt2,
            fraction: t.nanosecond() as ffi::UDInt4,
        };
        self.set_fixed(ffi::DSQL_C_TIMESTAMP, unsafe {
            std::slice::from_raw_parts(
                (&s as *const ffi::dpi_timestamp_t) as *const u8,
                std::mem::size_of::<ffi::dpi_timestamp_t>(),
            )
        });
    }

    /// Bind already-rendered numeric text (decimal, bigint, float, ...).
    pub fn set_numeric_text(&mut self, s: &str) {
        self.buf.clear();
        self.buf.extend_from_slice(s.as_bytes());
        self.finish_direct_text();
    }

    pub fn set_str(&mut self, s: &str) {
        // Zero-allocation on UTF-8 connections (Cow::Borrowed fast path).
        let encoded = self.enc.encode_cow(s);
        if encoded.len() <= MAX_DIRECT_STRING_BYTES {
            self.buf.clear();
            self.buf.extend_from_slice(&encoded);
            self.finish_direct_text();
        } else {
            // stream path (DATA_AT_EXEC), like dmPython's vt_LongString
            if (self.dtype == ffi::DSQL_VARCHAR || self.dtype == ffi::DSQL_CHAR)
                && encoded.len() > MAX_DIRECT_BINARY_BYTES
            {
                self.dtype = ffi::DSQL_CLOB;
            }
            self.ctype = ffi::DSQL_C_NCHAR;
            self.buf.clear();
            self.ind = ffi::DSQL_DATA_AT_EXEC;
            self.act = encoded.len() as ffi::SLong;
            self.stream = Some(encoded.into_owned());
        }
    }

    /// Finalise a direct (non-streamed) NCHAR bind: `self.buf` already holds
    /// the exact bytes; set the C type and indicator/length.
    fn finish_direct_text(&mut self) {
        self.ctype = ffi::DSQL_C_NCHAR;
        let n = self.buf.len() as ffi::SLong;
        self.ind = n;
        self.act = n;
        self.stream = None;
    }

    pub fn set_bytes(&mut self, b: &[u8]) {
        let n = b.len();
        if n <= MAX_DIRECT_BINARY_BYTES {
            self.ctype = ffi::DSQL_C_BINARY;
            self.buf.clear();
            self.buf.extend_from_slice(b);
            self.ind = n as ffi::SLong;
            self.act = self.ind;
            self.stream = None;
        } else {
            if (self.dtype == ffi::DSQL_VARBINARY || self.dtype == ffi::DSQL_BINARY)
                && n > MAX_DIRECT_BINARY_BYTES
            {
                self.dtype = ffi::DSQL_BLOB;
            }
            self.ctype = ffi::DSQL_C_BINARY;
            self.buf.clear();
            self.ind = ffi::DSQL_DATA_AT_EXEC;
            self.act = n as ffi::SLong;
            self.stream = Some(b.to_vec());
        }
    }
}

/// A Rust value that can be sent to DM as a bound parameter.
pub trait ToSql {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()>;
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        (**self).to_sql(b)
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        match self {
            Some(v) => v.to_sql(b),
            None => {
                b.null();
                Ok(())
            }
        }
    }
}

impl ToSql for Value {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        match self {
            Value::Null => b.null(),
            Value::Bool(v) => b.set_bool(*v),
            Value::Int(v) => b.set_i32(*v),
            Value::BigInt(v) => b.set_i64(*v),
            Value::Decimal(d) => b.set_numeric_text(&d.to_string()),
            Value::Real(v) => b.set_f32(*v),
            Value::Double(v) => b.set_f64(*v),
            Value::Text(s) => b.set_str(s),
            Value::Bytes(v) => b.set_bytes(v),
            Value::Date(v) => b.set_date(*v),
            Value::Time(v) => b.set_time(*v),
            Value::Timestamp(v) => b.set_timestamp(*v),
            Value::Clob(s) => b.set_str(s),
            Value::Blob(v) => b.set_bytes(v),
            Value::Interval(i) => match i {
                Interval::YearMonth { years, months } => {
                    b.set_numeric_text(&format!("{years}-{months:02}"));
                }
                Interval::DaySecond {
                    days,
                    hours,
                    minutes,
                    seconds,
                    nanos,
                } => {
                    b.set_numeric_text(&format!(
                        "{days} {:02}:{:02}:{:02}.{nanos:09}",
                        hours, minutes, seconds
                    ));
                }
                Interval::Raw(s) => b.set_str(s),
            },
        };
        Ok(())
    }
}

impl ToSql for bool {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_bool(*self);
        Ok(())
    }
}
impl ToSql for i8 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_i32(*self as i32);
        Ok(())
    }
}
impl ToSql for i16 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_i32(*self as i32);
        Ok(())
    }
}
impl ToSql for i32 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_i32(*self);
        Ok(())
    }
}
impl ToSql for u32 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        if *self <= i32::MAX as u32 {
            b.set_i32(*self as i32);
        } else {
            b.set_i64(*self as i64);
        }
        Ok(())
    }
}
impl ToSql for i64 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_i64(*self);
        Ok(())
    }
}
impl ToSql for u64 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        if *self <= i64::MAX as u64 {
            b.set_i64(*self as i64);
        } else {
            b.set_numeric_text(&self.to_string());
        }
        Ok(())
    }
}
impl ToSql for f32 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_f32(*self);
        Ok(())
    }
}
impl ToSql for f64 {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_f64(*self);
        Ok(())
    }
}
impl ToSql for str {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_str(self);
        Ok(())
    }
}
impl ToSql for String {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_str(self);
        Ok(())
    }
}
impl ToSql for [u8] {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_bytes(self);
        Ok(())
    }
}
impl ToSql for Vec<u8> {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_bytes(self);
        Ok(())
    }
}
impl ToSql for NaiveDate {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_date(*self);
        Ok(())
    }
}
impl ToSql for NaiveTime {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_time(*self);
        Ok(())
    }
}
impl ToSql for NaiveDateTime {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_timestamp(*self);
        Ok(())
    }
}
impl ToSql for Decimal {
    fn to_sql(&self, b: &mut BindBuilder<'_>) -> Result<()> {
        b.set_numeric_text(&self.to_string());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// FromSql: typed extraction from Value
// ---------------------------------------------------------------------------

/// Extract a typed Rust value from a [`Value`].
pub trait FromSql: Sized {
    fn from_value(v: &Value) -> Result<Self>;
}

macro_rules! numeric_from {
    ($t:ty, $what:literal) => {
        impl FromSql for $t {
            fn from_value(v: &Value) -> Result<Self> {
                match v {
                    Value::Int(i) => Ok(*i as $t),
                    Value::BigInt(i) => Ok(*i as $t),
                    Value::Bool(b) => Ok((if *b { 1 } else { 0 }) as $t),
                    Value::Double(d) => Ok(*d as $t),
                    Value::Real(r) => Ok(*r as $t),
                    Value::Decimal(d) => Ok(d.to_f64() as $t),
                    Value::Text(s) => s
                        .trim()
                        .parse::<$t>()
                        .map_err(|_| Error::client(format!("'{}' is not a number", s))),
                    Value::Null => Err(Error::client("column is NULL")),
                    other => Err(Error::client(format!(
                        "column value {} is not a {}",
                        other, $what
                    ))),
                }
            }
        }
    };
}

numeric_from!(i32, "i32");
numeric_from!(i64, "i64");
numeric_from!(f32, "f32");
numeric_from!(f64, "f64");
numeric_from!(u32, "u32");
numeric_from!(usize, "usize");

impl FromSql for bool {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Int(i) => Ok(*i != 0),
            Value::BigInt(i) => Ok(*i != 0),
            Value::Text(s) => match s.trim() {
                "1" | "true" | "TRUE" | "Y" | "yes" => Ok(true),
                "0" | "false" | "FALSE" | "N" | "no" => Ok(false),
                _ => Err(Error::client(format!("'{}' is not a boolean", s))),
            },
            Value::Null => Err(Error::client("column is NULL")),
            other => Err(Error::client(format!("column value {other} is not a bool"))),
        }
    }
}

impl FromSql for String {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Text(s) | Value::Clob(s) => Ok(s.clone()),
            Value::Null => Err(Error::client("column is NULL")),
            other => Ok(other.to_string()),
        }
    }
}

impl FromSql for Vec<u8> {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Bytes(b) | Value::Blob(b) => Ok(b.clone()),
            Value::Text(s) => Ok(s.as_bytes().to_vec()),
            Value::Null => Err(Error::client("column is NULL")),
            other => Err(Error::client(format!("column value {other} is not binary"))),
        }
    }
}

impl FromSql for Decimal {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Decimal(d) => Ok(*d),
            Value::Int(i) => Ok(Decimal::from_i64(*i as i64)),
            Value::BigInt(i) => Ok(Decimal::from_i64(*i)),
            Value::Double(d) => Ok(Decimal::from_str_loose(*d)),
            Value::Text(s) => s
                .trim()
                .parse::<Decimal>()
                .map_err(|_| Error::client(format!("'{}' is not a decimal", s))),
            Value::Null => Err(Error::client("column is NULL")),
            other => Err(Error::client(format!(
                "column value {other} is not a decimal"
            ))),
        }
    }
}

impl Decimal {
    pub(crate) fn from_str_loose(d: f64) -> Decimal {
        // fixed scale 9 is a good general compromise for f64 -> decimal
        let scale = 9i32;
        let unscaled = (d * 10f64.powi(scale)).round() as i128;
        Decimal::new(unscaled, scale)
    }
}

impl FromSql for NaiveDate {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Date(d) => Ok(*d),
            Value::Timestamp(t) => Ok(t.date()),
            Value::Text(s) => NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
                .or_else(|_| NaiveDate::parse_from_str(s.trim(), "%Y/%m/%d"))
                .map_err(|_| Error::client(format!("'{}' is not a date", s))),
            Value::Null => Err(Error::client("column is NULL")),
            other => Err(Error::client(format!("column value {other} is not a date"))),
        }
    }
}

impl FromSql for NaiveTime {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Time(t) => Ok(*t),
            Value::Timestamp(t) => Ok(t.time()),
            Value::Text(s) => NaiveTime::parse_from_str(s.trim(), "%H:%M:%S%.f")
                .or_else(|_| NaiveTime::parse_from_str(s.trim(), "%H:%M:%S"))
                .map_err(|_| Error::client(format!("'{}' is not a time", s))),
            Value::Null => Err(Error::client("column is NULL")),
            other => Err(Error::client(format!("column value {other} is not a time"))),
        }
    }
}

impl FromSql for NaiveDateTime {
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Timestamp(t) => Ok(*t),
            Value::Date(d) => Ok(d.and_hms_opt(0, 0, 0).unwrap()),
            Value::Text(s) => NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%d %H:%M:%S%.f")
                .or_else(|_| NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%d %H:%M:%S"))
                .map_err(|_| Error::client(format!("'{}' is not a timestamp", s))),
            Value::Null => Err(Error::client("column is NULL")),
            other => Err(Error::client(format!(
                "column value {other} is not a timestamp"
            ))),
        }
    }
}

impl FromSql for Value {
    fn from_value(v: &Value) -> Result<Self> {
        Ok(v.clone())
    }
}

impl<T: FromSql> FromSql for Option<T> {
    fn from_value(v: &Value) -> Result<Self> {
        if v.is_null() {
            Ok(None)
        } else {
            T::from_value(v).map(Some)
        }
    }
}

/// Convenience used by cursor code: read a column as `T`.
pub fn get<T: FromSql>(v: &Value) -> Result<T> {
    T::from_value(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_text() {
        let d: Decimal = "123.45".parse().unwrap();
        assert_eq!(d.to_string(), "123.45");
    }

    #[test]
    fn from_sql_numeric() {
        assert_eq!(i64::from_value(&Value::Int(7)).unwrap(), 7);
        assert_eq!(f64::from_value(&Value::Text("1.5".into())).unwrap(), 1.5);
        assert!(Option::<i32>::from_value(&Value::Null).unwrap().is_none());
    }

    #[test]
    fn builder_str_direct() {
        let enc = ConnEncoding::from_local_code(ffi::PG_UTF8);
        let mut b = BindBuilder::new(ffi::DSQL_VARCHAR, 100, 0, &enc);
        b.set_str("hello");
        assert_eq!(b.ctype, ffi::DSQL_C_NCHAR);
        assert_eq!(b.ind, 5);
        assert!(b.stream.is_none());
    }

    #[test]
    fn builder_str_stream() {
        let enc = ConnEncoding::from_local_code(ffi::PG_UTF8);
        let mut b = BindBuilder::new(ffi::DSQL_VARCHAR, 100, 0, &enc);
        let big = "x".repeat(5000);
        b.set_str(&big);
        assert_eq!(b.ind, ffi::DSQL_DATA_AT_EXEC);
        assert!(b.stream.is_some());
        assert_eq!(b.dtype, ffi::DSQL_VARCHAR); // 5000 <= 8188 keeps VARCHAR
        let huge = "x".repeat(9000);
        let mut b2 = BindBuilder::new(ffi::DSQL_VARCHAR, 100, 0, &enc);
        b2.set_str(&huge);
        assert_eq!(b2.dtype, ffi::DSQL_CLOB);
    }
}
