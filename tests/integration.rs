//! Integration tests against a live DM server.
//!
//! Environment (all required, no built-in defaults):
//!   DM_HOST (host or host:port), DM_USER, DM_PASS.
//! Tests skip automatically when the variables are unset or the server is
//! unreachable.  DM_SCHEMA is deliberately not applied here: fixture tables
//! live in the session schema and the suite manages its own schemas.

use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use dm_rust::prelude::*;
use dm_rust::ErrorKind;

static TABLE_SEQ: AtomicU64 = AtomicU64::new(0);

fn server_reachable(host: &str) -> bool {
    let host_port = host
        .rsplit_once(':')
        .map(|(h, p)| (h.to_string(), p.to_string()));
    let (h, p) = match host_port {
        Some((h, p)) => (h, p.parse::<u16>().unwrap_or(5236)),
        None => (host.to_string(), 5236),
    };
    TcpStream::connect((h.as_str(), p)).is_ok()
}

fn opts() -> Option<ConnectOptions> {
    let host = std::env::var("DM_HOST").ok()?;
    let user = std::env::var("DM_USER").ok()?;
    let pass = std::env::var("DM_PASS").ok()?;
    Some(ConnectOptions::new(host, user, pass).login_timeout(Duration::from_secs(10)))
}

fn connect() -> Option<Connection> {
    let Some(o) = opts() else {
        eprintln!("SKIP: DM_HOST/DM_USER/DM_PASS not configured");
        return None;
    };
    if !server_reachable(o.server()) {
        eprintln!("SKIP: DM server {} unreachable", o.server());
        return None;
    }
    match Connection::connect(&o) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("SKIP: connect failed: {e}");
            None
        }
    }
}

fn table_name(prefix: &str) -> String {
    let n = TABLE_SEQ.fetch_add(1, Ordering::SeqCst);
    format!(
        "DM_RUST_IT_{}_{}",
        prefix,
        std::process::id() as u64 * 1000 + n
    )
}

#[test]
fn t01_connect_metadata() {
    let Some(conn) = connect() else { return };
    assert!(!conn.server_version().is_empty());
    assert!(!conn.charset_name().is_empty());
    assert!(conn.is_valid());
}

#[test]
fn t02_ddl_and_dml_roundtrip() {
    let Some(conn) = connect() else { return };
    let t = table_name("A");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (id INT PRIMARY KEY, name VARCHAR(100), amount DECIMAL(18,2), ratio DOUBLE, big_val BIGINT, flag BIT, d DATE, ts TIMESTAMP)"
    ))
    .unwrap();

    let mut ins = conn
        .prepare(&format!("INSERT INTO {t} VALUES (?, ?, ?, ?, ?, ?, ?, ?)"))
        .unwrap();
    ins.execute(&[
        &1,
        &"张三",
        &"123.45".parse::<Decimal>().unwrap(),
        &2.75,
        &9_000_000_000i64,
        &true,
        &NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
        &NaiveDateTime::parse_from_str("2026-12-10 08:30:00.123456789", "%Y-%m-%d %H:%M:%S%.f")
            .unwrap(),
    ])
    .unwrap();
    ins.execute(&[
        &2,
        &Option::<&str>::None,
        &Option::<Decimal>::None,
        &Option::<f64>::None,
        &Option::<i64>::None,
        &Option::<bool>::None,
        &Option::<NaiveDate>::None,
        &Option::<NaiveDateTime>::None,
    ])
    .unwrap();

    let rows = conn
        .query_all(
            &format!("SELECT id, name, amount, ratio, big_val, flag, d, ts FROM {t} ORDER BY id"),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 2);

    let r0 = &rows[0];
    assert_eq!(r0.get::<i32>(0).unwrap(), 1);
    assert_eq!(r0.get::<String>(1).unwrap(), "张三");
    assert_eq!(r0.get::<Decimal>(2).unwrap().to_string(), "123.45");
    assert!((r0.get::<f64>(3).unwrap() - 2.75).abs() < 1e-9);
    assert_eq!(r0.get::<i64>(4).unwrap(), 9_000_000_000);
    assert!(r0.get::<bool>(5).unwrap());
    assert_eq!(
        r0.get::<NaiveDate>(6).unwrap(),
        NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()
    );
    // DM's default TIMESTAMP precision is 6 digits (microseconds); the
    // nanosecond fraction sent by the driver is truncated server-side.
    assert_eq!(
        r0.get::<NaiveDateTime>(7).unwrap(),
        NaiveDateTime::parse_from_str("2026-12-10 08:30:00.123456", "%Y-%m-%d %H:%M:%S%.f")
            .unwrap()
    );

    let r1 = &rows[1];
    assert!(r1.try_get::<String>(1).unwrap().is_none());
    assert!(r1.try_get::<Decimal>(2).unwrap().is_none());

    // UPDATE / DELETE rowcounts
    let n = conn
        .execute(&format!("UPDATE {t} SET name = 'x' WHERE id = 2"))
        .unwrap();
    assert_eq!(n, 1);
    let n = conn
        .execute(&format!("DELETE FROM {t} WHERE id = 2"))
        .unwrap();
    assert_eq!(n, 1);

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t03_types_binary_time() {
    let Some(conn) = connect() else { return };
    let t = table_name("B");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (id INT, b BINARY(8), vb VARBINARY(100), tm TIME, f FLOAT)"
    ))
    .unwrap();

    let payload: Vec<u8> = vec![1, 2, 3, 4, 5, 6, 7, 8];
    let varbin: Vec<u8> = (0..50u32).map(|i| (i % 256) as u8).collect();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?, ?, ?, ?)"))
            .unwrap();
        ins.execute(&[
            &1,
            &payload,
            &varbin,
            &NaiveTime::from_hms_opt(13, 45, 59).unwrap(),
            &1.5f32,
        ])
        .unwrap();
    }
    let rows = conn
        .query_all(&format!("SELECT b, vb, tm, f FROM {t}"), &[])
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<Vec<u8>>(0).unwrap(), payload);
    assert_eq!(rows[0].get::<Vec<u8>>(1).unwrap(), varbin);
    assert_eq!(
        rows[0].get::<NaiveTime>(2).unwrap(),
        NaiveTime::from_hms_opt(13, 45, 59).unwrap()
    );
    let f: f32 = rows[0].get(3).unwrap();
    assert!((f - 1.5).abs() < 1e-6);
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t04_lob_clob_blob() {
    let Some(conn) = connect() else { return };
    let t = table_name("C");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!("CREATE TABLE {t} (id INT, c CLOB, b BLOB)"))
        .unwrap();

    let text = "达梦数据库驱动测试 🚀 mixed ASCII 123. ".repeat(300); // > 4 KiB bytes → stream path
    let blob: Vec<u8> = (0..12_000u32).map(|i| (i % 253) as u8).collect();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?, ?)"))
            .unwrap();
        ins.execute(&[&1, &text, &blob]).unwrap();
        // small values too
        ins.execute(&[&2, &"small", &vec![9u8; 10]]).unwrap();
        // NULL lob
        ins.execute(&[&3, &Option::<String>::None, &Option::<Vec<u8>>::None])
            .unwrap();
    }
    let rows = conn
        .query_all(&format!("SELECT id, c, b FROM {t} ORDER BY id"), &[])
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].get::<String>(1).unwrap(), text);
    assert_eq!(rows[0].get::<Vec<u8>>(2).unwrap(), blob);
    assert_eq!(rows[1].get::<String>(1).unwrap(), "small");
    assert_eq!(rows[1].get::<Vec<u8>>(2).unwrap(), vec![9u8; 10]);
    assert!(rows[2].try_get::<String>(1).unwrap().is_none());
    assert!(rows[2].try_get::<Vec<u8>>(2).unwrap().is_none());
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t05_large_string_stream() {
    let Some(conn) = connect() else { return };
    let t = table_name("D");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    // VARCHAR(10000) accepts up to 10000 chars; send >8188 bytes to force the
    // CLOB dtype switch in the binder, server converts back.
    conn.execute(&format!("CREATE TABLE {t} (id INT, v VARCHAR(10000))"))
        .unwrap();
    let s = "汉".repeat(3000); // 9000 bytes UTF-8
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?)"))
            .unwrap();
        ins.execute(&[&1, &s]).unwrap();
    }
    let rows = conn
        .query_all(&format!("SELECT v FROM {t} WHERE id = 1"), &[])
        .unwrap();
    assert_eq!(rows[0].get::<String>(0).unwrap(), s);
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t06_array_fetch_across_pages() {
    let Some(conn) = connect() else { return };
    let t = table_name("E");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!("CREATE TABLE {t} (id INT, v VARCHAR(50))"))
        .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?)"))
            .unwrap();
        for i in 0..350i32 {
            ins.execute(&[&i, &format!("v{i}")]).unwrap();
        }
    }
    // default page size is 100 → exercises 4 pages
    let mut stmt = conn
        .prepare(&format!("SELECT id, v FROM {t} ORDER BY id"))
        .unwrap();
    let mut cur = stmt.query(&[]).unwrap();
    let mut count = 0;
    let mut last = -1;
    while let Some(row) = cur.fetch().unwrap() {
        count += 1;
        last = row.get::<i32>(0).unwrap();
    }
    assert_eq!(count, 350);
    assert_eq!(last, 349);
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t07_execute_many() {
    let Some(conn) = connect() else { return };
    let t = table_name("F");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!("CREATE TABLE {t} (id INT, v VARCHAR(50))"))
        .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?)"))
            .unwrap();
        let ids: Vec<i32> = (0..500).collect();
        let vals: Vec<String> = ids.iter().map(|i| format!("v{i}")).collect();
        let rows: Vec<Vec<&dyn ToSql>> = (0..500)
            .map(|k| vec![&ids[k] as &dyn ToSql, &vals[k] as &dyn ToSql])
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        let done = ins.execute_many(&refs).unwrap();
        assert_eq!(done, 500);
    }
    let n: i64 = conn
        .query_all(&format!("SELECT COUNT(*) FROM {t}"), &[])
        .unwrap()[0]
        .get(0)
        .unwrap();
    assert_eq!(n, 500);
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t08_transactions() {
    let Some(mut conn) = connect() else { return };
    let t = table_name("G");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!("CREATE TABLE {t} (id INT)")).unwrap();
    conn.set_autocommit(false).unwrap();

    conn.execute(&format!("INSERT INTO {t} VALUES (1)"))
        .unwrap();
    conn.rollback().unwrap();
    let n = conn
        .query_all(&format!("SELECT COUNT(*) FROM {t}"), &[])
        .unwrap()[0]
        .get::<i64>(0)
        .unwrap();
    assert_eq!(n, 0, "rollback must discard the insert");

    conn.execute(&format!("INSERT INTO {t} VALUES (2)"))
        .unwrap();
    conn.commit().unwrap();
    let n = conn
        .query_all(&format!("SELECT COUNT(*) FROM {t}"), &[])
        .unwrap()[0]
        .get::<i64>(0)
        .unwrap();
    assert_eq!(n, 1, "commit must persist the insert");

    // transaction() helper with auto-rollback on error
    let t2 = t.clone();
    let res: dm_rust::Result<()> = conn.transaction(|c| {
        c.execute(&format!("INSERT INTO {t2} VALUES (3)"))?;
        Err(Error::client("forced failure"))
    });
    assert!(res.is_err());
    let n = conn
        .query_all(&format!("SELECT COUNT(*) FROM {t2}"), &[])
        .unwrap()[0]
        .get::<i64>(0)
        .unwrap();
    assert_eq!(n, 1, "transaction() must roll back on error");

    conn.set_autocommit(true).unwrap();
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t09_error_reporting() {
    let Some(conn) = connect() else { return };
    let err = conn.execute("SELECT * FROM NO_SUCH_TABLE_XYZ").unwrap_err();
    assert_ne!(err.code, 0, "server error code must be reported");
    assert!(!err.message().is_empty());

    // parameter count mismatch is a client error
    let t = table_name("H");
    conn.execute(&format!("CREATE TABLE {t} (id INT, v INT)"))
        .unwrap();
    let mut stmt = conn
        .prepare(&format!("INSERT INTO {t} VALUES (?, ?)"))
        .unwrap();
    let e = stmt.execute(&[&1]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Client);
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t10_pool_concurrent() {
    let Some(_) = connect() else { return };
    let pool_opts = PoolOptions {
        max_open: 4,
        min_idle: 1,
        ..Default::default()
    };
    let pool = std::sync::Arc::new(
        Pool::new(
            opts().expect("DM_* env configured (test connected above)"),
            pool_opts,
        )
        .unwrap(),
    );
    let mut handles = Vec::new();
    for th in 0..4 {
        let pool = pool.clone();
        handles.push(std::thread::spawn(move || {
            let t = table_name(&format!("P{th}"));
            let conn = pool.get().unwrap();
            conn.execute(&format!("CREATE TABLE {t} (id INT)")).unwrap();
            for i in 0..20 {
                conn.execute(&format!("INSERT INTO {t} VALUES ({i})"))
                    .unwrap();
            }
            let n = conn
                .query_all(&format!("SELECT COUNT(*) FROM {t}"), &[])
                .unwrap()[0]
                .get::<i64>(0)
                .unwrap();
            conn.execute(&format!("DROP TABLE {t}")).ok();
            n
        }));
    }
    for h in handles {
        assert_eq!(h.join().unwrap(), 20);
    }
}

#[test]
fn t11_cursor_iterator_and_description() {
    let Some(conn) = connect() else { return };
    let t = table_name("I");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!("CREATE TABLE {t} (id INT, v VARCHAR(20))"))
        .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?)"))
            .unwrap();
        for i in 0..5i32 {
            ins.execute(&[&i, &format!("v{i}")]).unwrap();
        }
    }
    let mut stmt = conn
        .prepare(&format!("SELECT id, v FROM {t} ORDER BY id"))
        .unwrap();
    let mut cur = stmt.query(&[]).unwrap();
    let names: Vec<&str> = cur.column_names().collect();
    assert_eq!(names.len(), 2);
    let mut sum = 0;
    for row in &mut cur {
        let row = row.unwrap();
        sum += row.get::<i32>(0).unwrap();
    }
    assert_eq!(sum, 1 + 2 + 3 + 4);
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t12_chinese_compatibility() {
    let Some(conn) = connect() else { return };
    let t = table_name("J");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (id INT, vc VARCHAR(200), ch CHAR(200), c CLOB)"
    ))
    .unwrap();

    // 1) common simplified + traditional
    let simp = "达梦数据库是一款高性能国产数据库管理系统，支持事务、存储过程与高可用集群。";
    let trad = "達夢數據庫是國產數據庫管理系统，支持事務、存儲過程與高可用集群。";
    // 2) CJK extension B (4-byte UTF-8, rare characters)
    let ext_b = "𠀀𠀁𠀂𠁽𡏼𡑍𣀊𣣡𤾚𥳁";
    // 3) Chinese punctuation + full-width forms
    let punct = "【测试】「引号」『单引号』，。；：？！——……、（）《》〈〉【】";
    let fullwidth = "_full-width_数字１２３４５６７８９０_";
    // 4) mixed CJK / ASCII / digits / symbols
    let mixed = "dmrust驱动v2.0：中文、English、123、#@$%^&*()混合字符串";
    // 5) emoji (non-CJK 4-byte)
    let emoji = "性能🚀测试💪达梦🎉";

    let cases: Vec<(&str, &str)> = vec![
        ("simp", simp),
        ("trad", trad),
        ("ext_b", ext_b),
        ("punct", punct),
        ("fullwidth", fullwidth),
        ("mixed", mixed),
        ("emoji", emoji),
    ];

    {
        let mut ins = conn
            .prepare(&format!(
                "INSERT INTO {t} (id, vc, ch, c) VALUES (?, ?, ?, ?)"
            ))
            .unwrap();
        for (i, (_, text)) in cases.iter().enumerate() {
            let id = i as i32 + 1;
            ins.execute(&[&id, &text, &text, &text]).unwrap();
        }
    }

    // fetch back and compare byte-for-byte
    let rows = conn
        .query_all(&format!("SELECT id, vc, ch, c FROM {t} ORDER BY id"), &[])
        .unwrap();
    assert_eq!(rows.len(), cases.len());
    for (i, (label, text)) in cases.iter().enumerate() {
        let row = &rows[i];
        let vc: String = row.get(1).unwrap();
        let ch: String = row.get(2).unwrap();
        let clob: String = row.get(3).unwrap();
        assert_eq!(vc, *text, "VARCHAR roundtrip failed for {label}");
        // CHAR pads with trailing spaces — compare trimmed
        assert_eq!(ch.trim_end(), *text, "CHAR roundtrip failed for {label}");
        assert_eq!(clob, *text, "CLOB roundtrip failed for {label}");
    }

    // Chinese as WHERE-clause parameter (equality + LIKE)
    let n = conn
        .query_all(&format!("SELECT COUNT(*) FROM {t} WHERE vc = ?"), &[&simp])
        .unwrap();
    assert_eq!(n[0].get::<i64>(0).unwrap(), 1, "WHERE vc = ? failed");

    let n = conn
        .query_all(
            &format!("SELECT COUNT(*) FROM {t} WHERE vc LIKE ?"),
            &[&"%达梦%"],
        )
        .unwrap();
    assert!(
        n[0].get::<i64>(0).unwrap() >= 1,
        "WHERE vc LIKE '%达梦%' failed"
    );

    // Chinese ordering sanity: ORDER BY on a Chinese column must not error
    let ordered = conn
        .query_all(&format!("SELECT vc FROM {t} ORDER BY vc"), &[])
        .unwrap();
    assert_eq!(ordered.len(), cases.len());

    // long Chinese CLOB (> 4 KiB bytes, stream bind path) with rare chars
    let big = format!("{}{}", ext_b.repeat(50), simp.repeat(200));
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} (id, c) VALUES (?, ?)"))
            .unwrap();
        ins.execute(&[&99, &big]).unwrap();
    }
    let rows = conn
        .query_all(&format!("SELECT c FROM {t} WHERE id = 99"), &[])
        .unwrap();
    assert_eq!(rows[0].get::<String>(0).unwrap(), big);

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

#[test]
fn t13_schema_selection() {
    let Some(conn) = connect() else { return };
    let sch = format!("DM_RUST_SCH_{}", std::process::id());
    // needs CREATE SCHEMA privilege; skip when unavailable
    if conn
        .execute(&format!("CREATE SCHEMA {sch}"))
        .and_then(|_| conn.execute(&format!("CREATE TABLE {sch}.T1 (id INT, v VARCHAR(20))")))
        .is_err()
    {
        eprintln!("SKIP: cannot create schema {sch} (privilege?)");
        let _ = conn.execute(&format!("DROP SCHEMA {sch} CASCADE"));
        return;
    }
    conn.execute(&format!("INSERT INTO {sch}.T1 VALUES (1, 'in-schema')"))
        .unwrap();

    // connect with current_schema → unqualified references get the schema
    // prefix on the client side (no SET SCHEMA session magic)
    let opts = opts()
        .expect("DM_* env configured (test connected above)")
        .current_schema(&sch);
    let conn2 = Connection::connect(&opts).unwrap();
    assert_eq!(conn2.schema(), Some(sch.as_str()));
    // unqualified SELECT
    let rows = conn2.query_all("SELECT id, v FROM T1", &[]).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<String>(1).unwrap(), "in-schema");
    // unqualified INSERT / UPDATE / DELETE all go through the rewrite
    conn2
        .execute("INSERT INTO T1 VALUES (2, 'inserted')")
        .unwrap();
    let n = conn2.query_all("SELECT COUNT(*) FROM T1", &[]).unwrap()[0]
        .get::<i64>(0)
        .unwrap();
    assert_eq!(n, 2);
    // already-qualified references pass through unchanged
    let rows = conn2
        .query_all(&format!("SELECT id FROM {sch}.T1 WHERE id = 2"), &[])
        .unwrap();
    assert_eq!(rows.len(), 1);
    // the server session schema is NOT modified by the driver
    assert_ne!(conn2.session_schema().as_deref(), Some(sch.as_str()));

    // set_schema() switches the qualification schema at runtime
    let mut conn3 = connect().unwrap();
    conn3.set_schema(Some(sch.as_str()));
    let rows = conn3.query_all("SELECT id FROM T1", &[]).unwrap();
    assert_eq!(rows.len(), 2);
    conn3.set_schema(Option::<&str>::None);
    // without qualification the unqualified name must fail
    assert!(conn3.query_all("SELECT id FROM T1", &[]).is_err());

    // an invalid schema surfaces on first use (no fail-fast at connect)
    let bad = ConnectOptions::new(
        opts.server(),
        opts.user(),
        std::env::var("DM_PASS").expect("DM_PASS env configured (test connected above)"),
    )
    .current_schema("NO_SUCH_SCHEMA_XYZ_42");
    if let Ok(c4) = Connection::connect(&bad) {
        // connect succeeds; qualification is client-side
        assert!(c4.query_all("SELECT id FROM T1", &[]).is_err());
    }

    drop(conn2);
    drop(conn3);
    conn.execute(&format!("DROP TABLE {sch}.T1")).ok();
    conn.execute(&format!("DROP SCHEMA {sch} CASCADE")).ok();
}
