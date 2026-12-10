//! Raw FFI bindings to the DM DPI C API (`libdmdpi.so`).
//!
//! The library is loaded *at runtime* with `libloading`, so this crate has no
//! build-time dependency on a DM installation.  The candidate search order is:
//!
//! 1. an explicit path given to [`set_dpi_path`] / `ConnectOptions::dpi_path`,
//! 2. the `DM_DPI_PATH` environment variable,
//! 3. plain `dlopen("libdmdpi.so")` (honours `LD_LIBRARY_PATH`),
//! 4. `$DM_HOME/bin`, `/usr/local/dmdbms/bin`, `/opt/dmdbms/bin`, `/dm/dmdbms/bin`,
//! 5. dmPython wheels bundled under `/usr/local/lib*/python*/site-packages`.
//!
//! Type widths follow a 64-bit (`DM64`) build of DM, the only configuration
//! supported by this driver.

#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use libloading::Library;

pub type DpiReturn = i16;
/// `slength` on a 64-bit build (i64).
pub type SLong = i64;
/// `ulength` on a 64-bit build (u64).
pub type ULong = u64;
pub type DHandle = *mut std::ffi::c_void;
pub type DhEnv = DHandle;
pub type DhCon = DHandle;
pub type DhStmt = DHandle;
pub type DhDesc = DHandle;
pub type DhLobLctr = DHandle;
pub type SDInt2 = i16;
pub type UDInt2 = u16;
pub type SDInt4 = i32;
pub type UDInt4 = u32;

// ---------------------------------------------------------------------------
// DPI return codes / constants (see vendor/dpi/DPI.h, DPIext.h)
// ---------------------------------------------------------------------------
pub const DSQL_SUCCESS: DpiReturn = 0;
pub const DSQL_SUCCESS_WITH_INFO: DpiReturn = 1;
pub const DSQL_NO_DATA: DpiReturn = 100;
pub const DSQL_ERROR: DpiReturn = -1;
pub const DSQL_INVALID_HANDLE: DpiReturn = -2;
pub const DSQL_STILL_EXECUTING: DpiReturn = 2;
pub const DSQL_NEED_DATA: DpiReturn = 99;
pub const DSQL_PARAM_DATA_AVAILABLE: DpiReturn = 101;

pub const DSQL_NULL_DATA: SLong = -1;
pub const DSQL_DATA_AT_EXEC: SLong = -2;

pub const DSQL_HANDLE_ENV: SDInt2 = 1;
pub const DSQL_HANDLE_DBC: SDInt2 = 2;
pub const DSQL_HANDLE_STMT: SDInt2 = 3;
pub const DSQL_HANDLE_DESC: SDInt2 = 4;
pub const DSQL_HANDLE_LOB_LOCATOR: SDInt2 = 5;

// C types used with dpi_bind_param / dpi_bind_col / dpi_get_data
pub const DSQL_C_NCHAR: SDInt2 = 0;
pub const DSQL_C_SSHORT: SDInt2 = 1;
pub const DSQL_C_USHORT: SDInt2 = 2;
pub const DSQL_C_SLONG: SDInt2 = 3;
pub const DSQL_C_ULONG: SDInt2 = 4;
pub const DSQL_C_FLOAT: SDInt2 = 5;
pub const DSQL_C_DOUBLE: SDInt2 = 6;
pub const DSQL_C_BIT: SDInt2 = 7;
pub const DSQL_C_STINYINT: SDInt2 = 8;
pub const DSQL_C_UTINYINT: SDInt2 = 9;
pub const DSQL_C_SBIGINT: SDInt2 = 10;
pub const DSQL_C_UBIGINT: SDInt2 = 11;
pub const DSQL_C_BINARY: SDInt2 = 12;
pub const DSQL_C_DATE: SDInt2 = 13;
pub const DSQL_C_TIME: SDInt2 = 14;
pub const DSQL_C_TIMESTAMP: SDInt2 = 15;
pub const DSQL_C_NUMERIC: SDInt2 = 16;
pub const DSQL_C_INTERVAL_DAY_TO_SECOND: SDInt2 = 26;
pub const DSQL_C_LOB_HANDLE: SDInt2 = 999;
pub const DSQL_C_CHAR: SDInt2 = 1003;

// server (SQL) types
pub const DSQL_CHAR: SDInt2 = 1;
pub const DSQL_VARCHAR: SDInt2 = 2;
pub const DSQL_BIT: SDInt2 = 3;
pub const DSQL_TINYINT: SDInt2 = 5;
pub const DSQL_SMALLINT: SDInt2 = 6;
pub const DSQL_INT: SDInt2 = 7;
pub const DSQL_BIGINT: SDInt2 = 8;
pub const DSQL_DEC: SDInt2 = 9;
pub const DSQL_FLOAT: SDInt2 = 10;
pub const DSQL_DOUBLE: SDInt2 = 11;
pub const DSQL_BLOB: SDInt2 = 12;
pub const DSQL_BOOLEAN: SDInt2 = 13;
pub const DSQL_DATE: SDInt2 = 14;
pub const DSQL_TIME: SDInt2 = 15;
pub const DSQL_TIMESTAMP: SDInt2 = 16;
pub const DSQL_BINARY: SDInt2 = 17;
pub const DSQL_VARBINARY: SDInt2 = 18;
pub const DSQL_CLOB: SDInt2 = 19;
pub const DSQL_TIME_TZ: SDInt2 = 22;
pub const DSQL_TIMESTAMP_TZ: SDInt2 = 23;
pub const DSQL_ROWID: SDInt2 = 28;
pub const DSQL_INTERVAL_YEAR: SDInt2 = 100;
pub const DSQL_INTERVAL_YEAR_TO_MONTH: SDInt2 = 106;

// statement attributes
pub const DSQL_ATTR_ROW_ARRAY_SIZE: SDInt4 = 27;
pub const DSQL_ATTR_PARAMSET_SIZE: SDInt4 = 22;
pub const DSQL_ATTR_IMP_ROW_DESC: SDInt4 = 10012;
pub const DSQL_ATTR_IMP_PARAM_DESC: SDInt4 = 10013;

// connection attributes
pub const DSQL_ATTR_ACCESS_MODE: SDInt4 = 101;
pub const DSQL_ATTR_AUTOCOMMIT: SDInt4 = 102;
pub const DSQL_ATTR_LOGIN_TIMEOUT: SDInt4 = 103;
pub const DSQL_ATTR_CONNECTION_TIMEOUT: SDInt4 = 113;
pub const DSQL_ATTR_TXN_ISOLATION: SDInt4 = 108;
pub const DSQL_ATTR_CONNECTION_DEAD: SDInt4 = 1209;
pub const DSQL_ATTR_LOCAL_CODE: SDInt4 = 12345;
pub const DSQL_ATTR_LANG_ID: SDInt4 = 12346;
pub const DSQL_ATTR_APP_NAME: SDInt4 = 12357;
pub const DSQL_ATTR_CURRENT_SCHEMA: SDInt4 = 12354;
pub const DSQL_ATTR_SERVER_VERSION: SDInt4 = 12400;
pub const DSQL_ATTR_COMPRESS_MSG: SDInt4 = 12358;
pub const DSQL_ATTR_USE_STMT_POOL: SDInt4 = 12359;

pub const DSQL_AUTOCOMMIT_OFF: u64 = 0;
pub const DSQL_AUTOCOMMIT_ON: u64 = 1;

// parameter direction (DPIext.h)
pub const DSQL_PARAM_INPUT: SDInt2 = 1;
pub const DSQL_PARAM_INPUT_OUTPUT: SDInt2 = 2;
pub const DSQL_PARAM_OUTPUT: SDInt2 = 4;

// diag record fields
pub const DSQL_DIAG_NUMBER: SDInt2 = 1;
pub const DSQL_DIAG_MESSAGE_TEXT: SDInt2 = 102;
pub const DSQL_DIAG_ERROR_CODE: SDInt2 = 103;

// charset (local code) ids
pub const PG_UTF8: SDInt4 = 1;
pub const PG_GBK: SDInt4 = 2;
pub const PG_BIG5: SDInt4 = 3;
pub const PG_GB18030: SDInt4 = 10;

// ---------------------------------------------------------------------------
// C structures
// ---------------------------------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct dpi_date_t {
    pub year: SDInt2,
    pub month: UDInt2,
    pub day: UDInt2,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct dpi_time_t {
    pub hour: UDInt2,
    pub minute: UDInt2,
    pub second: UDInt2,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct dpi_timestamp_t {
    pub year: SDInt2,
    pub month: UDInt2,
    pub day: UDInt2,
    pub hour: UDInt2,
    pub minute: UDInt2,
    pub second: UDInt2,
    /// fractional part in nanoseconds
    pub fraction: UDInt4,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct dpi_year_month_t {
    pub year: UDInt4,
    pub month: UDInt4,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct dpi_day_second_t {
    pub day: UDInt4,
    pub hour: UDInt4,
    pub minute: UDInt4,
    pub second: UDInt4,
    pub fraction: UDInt4,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct dpi_interval_t {
    pub interval_type: i32,
    pub interval_sign: SDInt2,
    pub intval: dpi_interval_union,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union dpi_interval_union {
    pub year_month: dpi_year_month_t,
    pub day_second: dpi_day_second_t,
}

impl Default for dpi_interval_t {
    fn default() -> Self {
        Self {
            interval_type: 0,
            interval_sign: 0,
            intval: dpi_interval_union {
                day_second: dpi_day_second_t {
                    day: 0,
                    hour: 0,
                    minute: 0,
                    second: 0,
                    fraction: 0,
                },
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Function table, generated from one authoritative list
// ---------------------------------------------------------------------------
// Each entry:  name : args... => required(bool)
macro_rules! define_fns {
    ($($field:ident : $($arg:ty),* $(,)? => $req:expr),* $(,)?) => {
        /// Every DPI entry point used by this driver.  Symbols marked
        /// non-required fall back to a stub returning `DSQL_ERROR` when the
        /// loaded library does not export them.
        pub struct DpiFns {
            $(pub $field: unsafe extern "C" fn($($arg),*) -> DpiReturn),*
        }

        // signature-exact stubs for optional symbols that are absent
        $(
            #[allow(dead_code)]
            unsafe extern "C" fn $field($(_: $arg),*) -> DpiReturn {
                DSQL_ERROR
            }
        )*

        impl DpiFns {
            /// # Safety
            /// `lib` must be a fully loaded libdmdpi shared object.
            pub unsafe fn resolve(lib: &Library) -> Result<Self, String> {
                $(
                    let $field = match lib
                        .get::<unsafe extern "C" fn($($arg),*) -> DpiReturn>(
                            concat!(stringify!($field), "\0").as_bytes(),
                        ) {
                        Ok(sym) => *sym,
                        Err(_) if $req => {
                            return Err(format!(
                                "missing required DPI symbol: {}",
                                stringify!($field)
                            ))
                        }
                        Err(_) => $field,
                    };
                )*
                Ok(DpiFns { $($field),* })
            }
        }
    };
}

define_fns! {
    dpi_alloc_env: *mut DhEnv => true,
    dpi_free_env: DhEnv => true,
    dpi_alloc_con: DhEnv, *mut DhCon => true,
    dpi_free_con: DhCon => true,
    dpi_alloc_stmt: DhCon, *mut DhStmt => true,
    dpi_free_stmt: DhStmt => true,
    dpi_set_con_attr: DhCon, SDInt4, DHandle, SDInt4 => true,
    dpi_set_stmt_attr: DhStmt, SDInt4, DHandle, SDInt4 => true,
    dpi_get_con_attr: DhCon, SDInt4, DHandle, SDInt4, *mut SDInt4 => true,
    dpi_get_stmt_attr: DhStmt, SDInt4, DHandle, SDInt4, *mut SDInt4 => false,
    dpi_login: DhCon, *const std::os::raw::c_char, *const std::os::raw::c_char, *const std::os::raw::c_char => true,
    dpi_logout: DhCon => true,
    dpi_commit: DhCon => true,
    dpi_rollback: DhCon => true,
    dpi_get_diag_rec: SDInt2, DHandle, SDInt2, *mut SDInt4, *mut std::os::raw::c_char, SDInt2, *mut SDInt2 => true,
    dpi_prepare: DhStmt, *const std::os::raw::c_char => true,
    dpi_exec_direct: DhStmt, *const std::os::raw::c_char => true,
    dpi_exec: DhStmt => true,
    dpi_bind_param2: DhStmt, UDInt2, SDInt2, SDInt2, SDInt2, ULong, SDInt2, DHandle, SLong, *mut SLong, *mut SLong => true,
    dpi_unbind_params: DhStmt => true,
    dpi_desc_param: DhStmt, UDInt2, *mut SDInt2, *mut ULong, *mut SDInt2, *mut SDInt2 => true,
    dpi_number_params: DhStmt, *mut UDInt2 => true,
    dpi_bind_col2: DhStmt, UDInt2, SDInt2, DHandle, SLong, *mut SLong, *mut SLong => true,
    dpi_unbind_columns: DhStmt => true,
    dpi_number_columns: DhStmt, *mut SDInt2 => true,
    dpi_desc_column: DhStmt, SDInt2, *mut std::os::raw::c_char, SDInt2, *mut SDInt2, *mut SDInt2, *mut ULong, *mut SDInt2, *mut SDInt2 => true,
    dpi_fetch: DhStmt, *mut ULong => true,
    dpi_close_cursor: DhStmt => true,
    dpi_row_count: DhStmt, *mut i64 => true,
    dpi_put_data: DhStmt, DHandle, SLong => true,
    dpi_param_data: DhStmt, *mut DHandle => true,
    dpi_lob_get_length: DhLobLctr, *mut SLong => true,
    dpi_lob_read: DhLobLctr, ULong, SDInt2, SLong, DHandle, SLong, *mut SLong => true,
    dpi_lob_read3: DhLobLctr, ULong, SDInt2, SLong, DHandle, SLong, *mut SLong, *mut SLong => true,
    dpi_lob_write: DhLobLctr, ULong, SDInt2, DHandle, ULong, *mut ULong => false,
    dpi_lob_truncate: DhLobLctr, ULong, *mut ULong => false,
    dpi_alloc_lob_locator: DhStmt, *mut DhLobLctr => false,
    dpi_alloc_lob_locator2: DhCon, *mut DhLobLctr => false,
    dpi_free_lob_locator: DhLobLctr => false,
    dpi_more_results: DhStmt => true,
    dpi_cancel: DhStmt => true,
}

pub struct DpiLibrary {
    /// keeps the shared object alive for the lifetime of the function table
    #[allow(dead_code)]
    lib: Library,
    pub path: PathBuf,
    pub fns: DpiFns,
}

// Safety: libloading::Library is Send + Sync; DpiFns is a bag of immutable
// function pointers.  Individual DPI handles are *not* thread-safe; the safe
// wrappers in this crate never share one handle across threads.
unsafe impl Send for DpiLibrary {}
unsafe impl Sync for DpiLibrary {}

static OVERRIDE_PATH: RwLock<Option<String>> = RwLock::new(None);
static GLOBAL: OnceLock<Result<DpiLibrary, String>> = OnceLock::new();

/// Register an explicit path to `libdmdpi.so` before the first connection.
pub fn set_dpi_path(path: impl Into<String>) {
    *OVERRIDE_PATH.write().unwrap() = Some(path.into());
}

/// The process-wide DPI library, loaded lazily on first use.
pub fn global() -> &'static Result<DpiLibrary, String> {
    GLOBAL.get_or_init(|| {
        let explicit = OVERRIDE_PATH.read().unwrap().clone();
        let env = std::env::var("DM_DPI_PATH").ok();
        DpiLibrary::load(explicit.as_deref().or(env.as_deref()))
    })
}

fn candidate_paths(explicit: Option<&str>) -> Vec<PathBuf> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out: Vec<PathBuf> = Vec::new();
    fn push(p: PathBuf, out: &mut Vec<PathBuf>, seen: &mut std::collections::BTreeSet<String>) {
        let key = p.to_string_lossy().into_owned();
        if seen.insert(key) {
            out.push(p);
        }
    }
    if let Some(p) = explicit {
        push(PathBuf::from(p), &mut out, &mut seen);
    }
    // plain soname first: honours LD_LIBRARY_PATH
    push(PathBuf::from("libdmdpi.so"), &mut out, &mut seen);
    if let Ok(home) = std::env::var("DM_HOME") {
        push(
            Path::new(&home).join("bin/libdmdpi.so"),
            &mut out,
            &mut seen,
        );
    }
    for base in ["/usr/local/dmdbms", "/opt/dmdbms", "/dm/dmdbms"] {
        push(Path::new(base).join("bin/libdmdpi.so"), &mut out, &mut seen);
    }
    // dmPython wheels bundle an auditwheel-renamed copy
    for dir in [
        "/usr/local/lib64",
        "/usr/local/lib",
        "/usr/lib64",
        "/usr/lib",
    ] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !(name.starts_with("python") || name.starts_with("pypy")) {
                continue;
            }
            let sp = e.path().join("site-packages");
            let Ok(sub) = std::fs::read_dir(&sp) else {
                continue;
            };
            for s in sub.flatten() {
                let sn = s.file_name().to_string_lossy().to_string();
                if !(sn.starts_with("dmPython") || sn.starts_with("dmpython")) {
                    continue;
                }
                let Ok(libs) = std::fs::read_dir(s.path()) else {
                    continue;
                };
                for l in libs.flatten() {
                    let ln = l.file_name().to_string_lossy().to_string();
                    if ln.starts_with("libdmdpi") && ln.ends_with(".so") {
                        push(l.path(), &mut out, &mut seen);
                    }
                }
            }
        }
    }
    out
}

impl DpiLibrary {
    pub fn load(explicit: Option<&str>) -> Result<Self, String> {
        let candidates = candidate_paths(explicit);
        if candidates.is_empty() {
            return Err("no libdmdpi.so found: set DM_DPI_PATH or pass dpi_path() \
                 (see README for installation hints)"
                .to_string());
        }
        let mut errors = Vec::new();
        for cand in candidates {
            match unsafe { Library::new(&cand) } {
                Ok(lib) => match unsafe { DpiFns::resolve(&lib) } {
                    Ok(fns) => {
                        return Ok(DpiLibrary {
                            lib,
                            path: cand.clone(),
                            fns,
                        })
                    }
                    Err(e) => errors.push(format!("{}: {}", cand.display(), e)),
                },
                Err(e) => errors.push(format!("{}: {}", cand.display(), e)),
            }
        }
        Err(format!(
            "failed to load DM DPI library:\n  {}",
            errors.join("\n  ")
        ))
    }
}

#[inline]
pub fn succeeded(rc: DpiReturn) -> bool {
    (rc & !1) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_dm64() {
        assert_eq!(std::mem::size_of::<dpi_date_t>(), 6);
        assert_eq!(std::mem::size_of::<dpi_time_t>(), 6);
        assert_eq!(std::mem::size_of::<dpi_timestamp_t>(), 16);
    }

    #[test]
    fn candidate_paths_has_soname() {
        let c = candidate_paths(None);
        assert!(c.iter().any(|p| p == Path::new("libdmdpi.so")));
    }
}
