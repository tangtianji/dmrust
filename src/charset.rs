//! Character-set handling.
//!
//! DM servers run in one of several charsets (UTF-8, GBK, GB18030, BIG5, ...).
//! The DPI layer reports the effective client charset through the
//! `DSQL_ATTR_LOCAL_CODE` connection attribute.  This driver prefers to ask
//! the server for UTF-8 up front (so no transcoding ever happens); when the
//! server charset is something else, strings are transcoded with
//! [`encoding_rs`] on the way in and out.

use encoding_rs::Encoding;

use crate::ffi;

/// Map a DM local-code id to an `encoding_rs` encoding.
pub fn encoding_for_local_code(code: ffi::SDInt4) -> Option<&'static Encoding> {
    match code {
        ffi::PG_UTF8 => Some(encoding_rs::UTF_8),
        ffi::PG_GBK => Some(encoding_rs::GBK),
        ffi::PG_BIG5 => Some(encoding_rs::BIG5),
        ffi::PG_GB18030 => Some(encoding_rs::GB18030),
        _ => None,
    }
}

/// Human-readable charset name (for diagnostics).
pub fn charset_name(code: ffi::SDInt4) -> &'static str {
    match code {
        ffi::PG_UTF8 => "UTF-8",
        ffi::PG_GBK => "GBK",
        ffi::PG_BIG5 => "BIG5",
        4 => "ISO-8859-9",
        5 => "EUC-JP",
        6 => "EUC-KR",
        7 => "KOI8-R",
        8 => "ISO-8859-1",
        9 => "SQL_ASCII",
        ffi::PG_GB18030 => "GB18030",
        11 => "ISO-8859-11",
        other => {
            // best effort
            match encoding_for_local_code(other) {
                Some(e) => e.name(),
                None => "unknown",
            }
        }
    }
}

/// The effective text encoding of a connection.
#[derive(Debug, Clone)]
pub enum ConnEncoding {
    /// Server speaks UTF-8: zero-copy fast path.
    Utf8,
    /// Server speaks another charset; transcode with the given encoding.
    Transcode(&'static Encoding),
}

impl ConnEncoding {
    pub fn from_local_code(code: ffi::SDInt4) -> Self {
        match encoding_for_local_code(code) {
            Some(e) if e == encoding_rs::UTF_8 => ConnEncoding::Utf8,
            Some(e) => ConnEncoding::Transcode(e),
            // Unknown charset: assume UTF-8-compatible (ASCII passthrough).
            None => ConnEncoding::Utf8,
        }
    }

    pub fn is_utf8(&self) -> bool {
        matches!(self, ConnEncoding::Utf8)
    }

    /// Decode server bytes into a `String`.
    pub fn decode(&self, bytes: &[u8]) -> String {
        match self {
            ConnEncoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            ConnEncoding::Transcode(enc) => {
                let (cow, _, _) = enc.decode(bytes);
                cow.into_owned()
            }
        }
    }

    /// Encode a `String` into server bytes.
    pub fn encode(&self, s: &str) -> Vec<u8> {
        match self {
            ConnEncoding::Utf8 => s.as_bytes().to_vec(),
            ConnEncoding::Transcode(enc) => {
                let (cow, _, _) = enc.encode(s);
                cow.into_owned()
            }
        }
    }

    /// Encode without allocating when the fast path applies.  Returns
    /// `Cow::Borrowed` for UTF-8 connections.
    pub fn encode_cow<'a>(&self, s: &'a str) -> std::borrow::Cow<'a, [u8]> {
        match self {
            ConnEncoding::Utf8 => std::borrow::Cow::Borrowed(s.as_bytes()),
            ConnEncoding::Transcode(enc) => {
                let (cow, _, _) = enc.encode(s);
                std::borrow::Cow::Owned(cow.into_owned())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_roundtrip() {
        let enc = ConnEncoding::from_local_code(ffi::PG_UTF8);
        assert!(enc.is_utf8());
        let s = "达梦 database test 🚀";
        let b = enc.encode(s);
        assert_eq!(enc.decode(&b), s);
    }

    #[test]
    fn gbk_roundtrip() {
        let enc = ConnEncoding::from_local_code(ffi::PG_GBK);
        assert!(!enc.is_utf8());
        let s = "达梦数据库";
        let b = enc.encode(s);
        assert_eq!(enc.decode(&b), s);
    }

    #[test]
    fn gb18030_roundtrip() {
        let enc = ConnEncoding::from_local_code(ffi::PG_GB18030);
        let s = "中文测试";
        let b = enc.encode(s);
        assert_eq!(enc.decode(&b), s);
    }
}
