//! DM data types and the dynamic [`Value`] representation.

use std::fmt;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::ffi;

/// A DM SQL type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i16)]
pub enum SqlType {
    Char,
    Varchar,
    Bit,
    TinyInt,
    SmallInt,
    Int,
    BigInt,
    Dec,
    Float,
    Double,
    Blob,
    Boolean,
    Date,
    Time,
    Timestamp,
    Binary,
    VarBinary,
    Clob,
    TimeTz,
    TimestampTz,
    RowId,
    IntervalYear,
    IntervalMonth,
    IntervalDay,
    IntervalHour,
    IntervalMinute,
    IntervalSecond,
    IntervalYearToMonth,
    IntervalDayToHour,
    IntervalDayToMinute,
    IntervalDayToSecond,
    IntervalHourToMinute,
    IntervalHourToSecond,
    IntervalMinuteToSecond,
    /// Something this driver does not know how to classify.
    Unknown(i16),
}

impl SqlType {
    pub fn from_code(code: i16) -> Self {
        match code {
            ffi::DSQL_CHAR => SqlType::Char,
            ffi::DSQL_VARCHAR => SqlType::Varchar,
            ffi::DSQL_BIT => SqlType::Bit,
            ffi::DSQL_TINYINT => SqlType::TinyInt,
            ffi::DSQL_SMALLINT => SqlType::SmallInt,
            ffi::DSQL_INT => SqlType::Int,
            ffi::DSQL_BIGINT => SqlType::BigInt,
            ffi::DSQL_DEC => SqlType::Dec,
            ffi::DSQL_FLOAT => SqlType::Float,
            ffi::DSQL_DOUBLE => SqlType::Double,
            ffi::DSQL_BLOB => SqlType::Blob,
            ffi::DSQL_BOOLEAN => SqlType::Boolean,
            ffi::DSQL_DATE => SqlType::Date,
            ffi::DSQL_TIME => SqlType::Time,
            ffi::DSQL_TIMESTAMP => SqlType::Timestamp,
            ffi::DSQL_BINARY => SqlType::Binary,
            ffi::DSQL_VARBINARY => SqlType::VarBinary,
            ffi::DSQL_CLOB => SqlType::Clob,
            ffi::DSQL_TIME_TZ => SqlType::TimeTz,
            ffi::DSQL_TIMESTAMP_TZ => SqlType::TimestampTz,
            ffi::DSQL_ROWID => SqlType::RowId,
            ffi::DSQL_INTERVAL_YEAR => SqlType::IntervalYear,
            101 => SqlType::IntervalMonth,
            102 => SqlType::IntervalDay,
            103 => SqlType::IntervalHour,
            104 => SqlType::IntervalMinute,
            105 => SqlType::IntervalSecond,
            ffi::DSQL_INTERVAL_YEAR_TO_MONTH => SqlType::IntervalYearToMonth,
            107 => SqlType::IntervalDayToHour,
            108 => SqlType::IntervalDayToMinute,
            109 => SqlType::IntervalDayToSecond,
            110 => SqlType::IntervalHourToMinute,
            111 => SqlType::IntervalHourToSecond,
            112 => SqlType::IntervalMinuteToSecond,
            other => SqlType::Unknown(other),
        }
    }

    pub fn code(self) -> i16 {
        match self {
            SqlType::Char => ffi::DSQL_CHAR,
            SqlType::Varchar => ffi::DSQL_VARCHAR,
            SqlType::Bit => ffi::DSQL_BIT,
            SqlType::TinyInt => ffi::DSQL_TINYINT,
            SqlType::SmallInt => ffi::DSQL_SMALLINT,
            SqlType::Int => ffi::DSQL_INT,
            SqlType::BigInt => ffi::DSQL_BIGINT,
            SqlType::Dec => ffi::DSQL_DEC,
            SqlType::Float => ffi::DSQL_FLOAT,
            SqlType::Double => ffi::DSQL_DOUBLE,
            SqlType::Blob => ffi::DSQL_BLOB,
            SqlType::Boolean => ffi::DSQL_BOOLEAN,
            SqlType::Date => ffi::DSQL_DATE,
            SqlType::Time => ffi::DSQL_TIME,
            SqlType::Timestamp => ffi::DSQL_TIMESTAMP,
            SqlType::Binary => ffi::DSQL_BINARY,
            SqlType::VarBinary => ffi::DSQL_VARBINARY,
            SqlType::Clob => ffi::DSQL_CLOB,
            SqlType::TimeTz => ffi::DSQL_TIME_TZ,
            SqlType::TimestampTz => ffi::DSQL_TIMESTAMP_TZ,
            SqlType::RowId => ffi::DSQL_ROWID,
            SqlType::IntervalYear => ffi::DSQL_INTERVAL_YEAR,
            SqlType::IntervalMonth => 101,
            SqlType::IntervalDay => 102,
            SqlType::IntervalHour => 103,
            SqlType::IntervalMinute => 104,
            SqlType::IntervalSecond => 105,
            SqlType::IntervalYearToMonth => ffi::DSQL_INTERVAL_YEAR_TO_MONTH,
            SqlType::IntervalDayToHour => 107,
            SqlType::IntervalDayToMinute => 108,
            SqlType::IntervalDayToSecond => 109,
            SqlType::IntervalHourToMinute => 110,
            SqlType::IntervalHourToSecond => 111,
            SqlType::IntervalMinuteToSecond => 112,
            SqlType::Unknown(c) => c,
        }
    }

    /// True for character-ish types returned as text.
    pub fn is_text(self) -> bool {
        matches!(
            self,
            SqlType::Char
                | SqlType::Varchar
                | SqlType::TimeTz
                | SqlType::TimestampTz
                | SqlType::RowId
                | SqlType::IntervalYear
                | SqlType::IntervalMonth
                | SqlType::IntervalYearToMonth
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            SqlType::Char => "CHAR",
            SqlType::Varchar => "VARCHAR",
            SqlType::Bit => "BIT",
            SqlType::TinyInt => "TINYINT",
            SqlType::SmallInt => "SMALLINT",
            SqlType::Int => "INT",
            SqlType::BigInt => "BIGINT",
            SqlType::Dec => "DEC",
            SqlType::Float => "FLOAT",
            SqlType::Double => "DOUBLE",
            SqlType::Blob => "BLOB",
            SqlType::Boolean => "BOOLEAN",
            SqlType::Date => "DATE",
            SqlType::Time => "TIME",
            SqlType::Timestamp => "TIMESTAMP",
            SqlType::Binary => "BINARY",
            SqlType::VarBinary => "VARBINARY",
            SqlType::Clob => "CLOB",
            SqlType::TimeTz => "TIME WITH TIME ZONE",
            SqlType::TimestampTz => "TIMESTAMP WITH TIME ZONE",
            SqlType::RowId => "ROWID",
            SqlType::IntervalYear => "INTERVAL YEAR",
            SqlType::IntervalMonth => "INTERVAL MONTH",
            SqlType::IntervalDay => "INTERVAL DAY",
            SqlType::IntervalHour => "INTERVAL HOUR",
            SqlType::IntervalMinute => "INTERVAL MINUTE",
            SqlType::IntervalSecond => "INTERVAL SECOND",
            SqlType::IntervalYearToMonth => "INTERVAL YEAR TO MONTH",
            SqlType::IntervalDayToHour => "INTERVAL DAY TO HOUR",
            SqlType::IntervalDayToMinute => "INTERVAL DAY TO MINUTE",
            SqlType::IntervalDayToSecond => "INTERVAL DAY TO SECOND",
            SqlType::IntervalHourToMinute => "INTERVAL HOUR TO MINUTE",
            SqlType::IntervalHourToSecond => "INTERVAL HOUR TO SECOND",
            SqlType::IntervalMinuteToSecond => "INTERVAL MINUTE TO SECOND",
            SqlType::Unknown(_) => "UNKNOWN",
        }
    }
}

impl fmt::Display for SqlType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Exact-decimal number (DM `DEC`/`NUMERIC`, precision up to 38).
///
/// Stored as an unscaled 128-bit integer plus a scale, which is lossless for
/// every value DM can store in a DECIMAL column.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Decimal {
    unscaled: i128,
    scale: i32,
}

impl Decimal {
    pub fn new(unscaled: i128, scale: i32) -> Self {
        Decimal { unscaled, scale }
    }
    pub fn unscaled(&self) -> i128 {
        self.unscaled
    }
    pub fn scale(&self) -> i32 {
        self.scale
    }
    pub fn from_i64(v: i64) -> Self {
        Decimal {
            unscaled: v as i128,
            scale: 0,
        }
    }
    pub fn to_f64(&self) -> f64 {
        (self.unscaled as f64) / 10f64.powi(self.scale)
    }
    /// Truncating conversion to i64.
    pub fn to_i64(&self) -> i64 {
        let mut r = self.unscaled;
        for _ in 0..self.scale {
            r /= 10;
        }
        r as i64
    }
    /// Rescale to `scale`, rounding half away from zero.  Returns None on
    /// overflow.
    pub fn with_scale(&self, scale: i32) -> Option<Decimal> {
        if scale == self.scale {
            return Some(*self);
        }
        if scale > self.scale {
            let mut r = self.unscaled;
            for _ in 0..(scale - self.scale) {
                r = r.checked_mul(10)?;
            }
            Some(Decimal { unscaled: r, scale })
        } else {
            let mut r = self.unscaled;
            for _ in 0..(self.scale - scale) {
                let q = r / 10;
                let rem = r % 10;
                r = if rem.abs() >= 5 {
                    // round half away from zero
                    if r >= 0 {
                        q + 1
                    } else {
                        q - 1
                    }
                } else {
                    q
                };
            }
            Some(Decimal { unscaled: r, scale })
        }
    }
}

impl fmt::Debug for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Decimal({})", self)
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let neg = self.unscaled < 0;
        let digits = self.unscaled.unsigned_abs().to_string();
        if self.scale == 0 {
            write!(f, "{}{}", if neg { "-" } else { "" }, digits)?;
            return Ok(());
        }
        let scale = self.scale as usize;
        if digits.len() <= scale {
            // 0.00digits
            write!(f, "{}0.", if neg { "-" } else { "" })?;
            for _ in 0..(scale - digits.len()) {
                f.write_str("0")?;
            }
            f.write_str(&digits)?;
        } else {
            let split = digits.len() - scale;
            write!(
                f,
                "{}{}.{}",
                if neg { "-" } else { "" },
                &digits[..split],
                &digits[split..]
            )?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Decimal {
    type Err = std::num::ParseIntError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (neg, s) = match s.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, s.strip_prefix('+').unwrap_or(s)),
        };
        let (int_part, frac_part) = match s.find('.') {
            Some(i) => (&s[..i], &s[i + 1..]),
            None => (s, ""),
        };
        if int_part.is_empty() && frac_part.is_empty() {
            return Err("empty number".parse::<i128>().unwrap_err());
        }
        let digits = format!("{}{}", int_part, frac_part);
        let mut unscaled: i128 = digits.parse()?;
        if neg {
            unscaled = -unscaled;
        }
        Ok(Decimal {
            unscaled,
            scale: frac_part.len() as i32,
        })
    }
}

/// DM INTERVAL value.
#[derive(Debug, Clone, PartialEq)]
pub enum Interval {
    /// `YEAR TO MONTH` (or plain YEAR / MONTH)
    YearMonth { years: i64, months: i64 },
    /// Day/second based intervals.
    DaySecond {
        days: i64,
        hours: i64,
        minutes: i64,
        seconds: i64,
        /// nanoseconds
        nanos: i64,
    },
    /// Raw server representation for interval kinds not modelled above.
    Raw(String),
}

impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Interval::YearMonth { years, months } => write!(f, "{} years {} months", years, months),
            Interval::DaySecond {
                days,
                hours,
                minutes,
                seconds,
                nanos,
            } => write!(
                f,
                "{} days {} hours {} minutes {} seconds {} ns",
                days, hours, minutes, seconds, nanos
            ),
            Interval::Raw(s) => f.write_str(s),
        }
    }
}

/// A dynamically-typed DM value, as returned by the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// TINYINT / SMALLINT / INT / BOOLEAN / BIT
    Int(i32),
    /// BIGINT
    BigInt(i64),
    /// DEC / NUMERIC
    Decimal(Decimal),
    /// FLOAT (single precision; DM returns it as text, parsed here)
    Real(f32),
    /// DOUBLE
    Double(f64),
    /// CHAR / VARCHAR / TIME TZ / TIMESTAMP TZ / ROWID / year-month intervals
    Text(String),
    /// BINARY / VARBINARY
    Bytes(Vec<u8>),
    Date(NaiveDate),
    Time(NaiveTime),
    Timestamp(NaiveDateTime),
    /// CLOB materialized as text
    Clob(String),
    /// BLOB materialized as bytes
    Blob(Vec<u8>),
    Interval(Interval),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Best-effort conversion to i64.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v as i64),
            Value::BigInt(v) => Some(*v),
            Value::Bool(b) => Some(*b as i64),
            Value::Decimal(d) => Some(d.to_i64()),
            Value::Double(d) => Some(*d as i64),
            Value::Real(r) => Some(*r as i64),
            Value::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// Best-effort conversion to f64.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(v) => Some(*v as f64),
            Value::BigInt(v) => Some(*v as f64),
            Value::Decimal(d) => Some(d.to_f64()),
            Value::Double(d) => Some(*d),
            Value::Real(r) => Some(*r as f64),
            Value::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }

    /// Best-effort conversion to String.
    pub fn as_string(&self) -> Option<String> {
        match self {
            Value::Text(s) | Value::Clob(s) => Some(s.clone()),
            Value::Interval(i) => Some(i.to_string()),
            other => Some(format!("{}", ValueDisplay(other))),
        }
    }

    /// Best-effort conversion to bytes.
    pub fn as_bytes(&self) -> Option<Vec<u8>> {
        match self {
            Value::Bytes(b) | Value::Blob(b) => Some(b.clone()),
            Value::Text(s) => Some(s.as_bytes().to_vec()),
            _ => None,
        }
    }
}

struct ValueDisplay<'a>(&'a Value);
impl fmt::Display for ValueDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Null => f.write_str("NULL"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(v) => write!(f, "{v}"),
            Value::BigInt(v) => write!(f, "{v}"),
            Value::Decimal(d) => write!(f, "{d}"),
            Value::Real(v) => write!(f, "{v}"),
            Value::Double(v) => write!(f, "{v}"),
            Value::Text(s) => f.write_str(s),
            Value::Bytes(b) => write!(f, "<{} bytes>", b.len()),
            Value::Date(d) => write!(f, "{d}"),
            Value::Time(t) => write!(f, "{t}"),
            Value::Timestamp(t) => write!(f, "{t}"),
            Value::Clob(s) => f.write_str(s),
            Value::Blob(b) => write!(f, "<BLOB {} bytes>", b.len()),
            Value::Interval(i) => write!(f, "{i}"),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", ValueDisplay(self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn decimal_display() {
        assert_eq!(Decimal::from_str("123.45").unwrap().to_string(), "123.45");
        assert_eq!(Decimal::from_str("-0.5").unwrap().to_string(), "-0.5");
        assert_eq!(Decimal::from_str("42").unwrap().to_string(), "42");
        assert_eq!(Decimal::new(5, 2).to_string(), "0.05");
    }

    #[test]
    fn decimal_roundtrip() {
        for s in ["0", "1", "-1", "3.14159", "-12345678901234567890.12345"] {
            let d: Decimal = s.parse().unwrap();
            assert_eq!(d.to_string(), s, "roundtrip failed for {s}");
        }
    }

    #[test]
    fn decimal_rescale() {
        let d = Decimal::from_str("1.234").unwrap();
        assert_eq!(d.with_scale(2).unwrap().to_string(), "1.23");
        assert_eq!(d.with_scale(5).unwrap().to_string(), "1.23400");
        let n = Decimal::from_str("-1.236").unwrap();
        assert_eq!(n.with_scale(2).unwrap().to_string(), "-1.24");
    }

    #[test]
    fn sql_type_codes() {
        assert_eq!(SqlType::from_code(ffi::DSQL_VARCHAR), SqlType::Varchar);
        assert_eq!(SqlType::Varchar.code(), ffi::DSQL_VARCHAR);
    }
}
