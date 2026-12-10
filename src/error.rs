//! Error types.

use std::fmt;

use crate::ffi;

/// A database or driver error.
#[derive(Debug, Clone)]
pub struct Error {
    kind: ErrorKind,
    /// DM server error code (when available)
    pub code: i32,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The DPI shared library could not be loaded.
    DpiNotFound,
    /// A DPI call returned an error; `code` carries the DM server error code.
    Database,
    /// The connection is no longer usable.
    BrokenConnection,
    /// Client-side misuse (bad parameter count, type mismatch, ...).
    Client,
    /// I/O or encoding problem.
    Io,
}

impl Error {
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }
    pub fn message(&self) -> &str {
        &self.message
    }
    pub fn client(msg: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Client,
            code: 0,
            message: msg.into(),
        }
    }
    pub fn database(code: i32, msg: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::Database,
            code,
            message: msg.into(),
        }
    }
    pub fn dpi_not_found(msg: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::DpiNotFound,
            code: 0,
            message: msg.into(),
        }
    }
    pub fn broken(msg: impl Into<String>) -> Self {
        Error {
            kind: ErrorKind::BrokenConnection,
            code: 0,
            message: msg.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ErrorKind::Database if self.code != 0 => {
                write!(f, "DM database error [{}]: {}", self.code, self.message)
            }
            _ => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Fetch the diagnostic message attached to a DPI handle.
///
/// Mirrors dmPython's `Environment_CheckForError`: record number 1 carries
/// the most recent error, with code and text.
///
/// # Safety
/// `handle` must be a valid DPI handle of type `hndl_type`.
pub unsafe fn fetch_error(
    fns: &ffi::DpiFns,
    hndl_type: ffi::SDInt2,
    handle: ffi::DHandle,
    fallback: &str,
) -> Error {
    const BUF: usize = 4096;
    let mut code: ffi::SDInt4 = 0;
    let mut len: ffi::SDInt2 = 0;
    let mut buf = [0u8; BUF];
    let rt = (fns.dpi_get_diag_rec)(
        hndl_type,
        handle,
        1,
        &mut code,
        buf.as_mut_ptr() as *mut std::os::raw::c_char,
        BUF as ffi::SDInt2,
        &mut len,
    );
    if ffi::succeeded(rt) {
        let l = (len.max(0) as usize).min(BUF);
        let msg = String::from_utf8_lossy(&buf[..l]).trim().to_string();
        if !msg.is_empty() {
            return Error::database(code, msg);
        }
        if code != 0 {
            return Error::database(code, fallback.to_string());
        }
    }
    Error::database(0, fallback.to_string())
}
