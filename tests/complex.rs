//! Complex, realistic scenario tests: JOINs, aggregates, subqueries,
//! pagination, mixed read/write transactions, all-types + Chinese + LOB
//! round-trips, bulk load/read through the borrowed fast path, and
//! concurrent pool access.
//!
//! Skipped automatically when the DM server is unreachable.
//! Env (all required, no built-in defaults): DM_HOST (host or host:port),
//! DM_USER, DM_PASS.  Tests skip when the variables are unset or the server
//! is unreachable.

use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, Timelike};
use dm_rust::prelude::*;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn server_reachable(host: &str) -> bool {
    let (h, p) = match host.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(5236)),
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

fn tbl(prefix: &str) -> String {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    format!("DM_CX_{}_{}", prefix, std::process::id() as u64 * 1000 + n)
}

// ---------------------------------------------------------------------------
// Borrowed fast-path accessors: correctness across types and NULLs
// ---------------------------------------------------------------------------
#[test]
fn t20_borrowed_accessors() {
    let Some(conn) = connect() else { return };
    let t = tbl("ACC");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (
            i INT, b BIGINT, d DOUBLE, f FLOAT, amt DECIMAL(20,4),
            s VARCHAR(50), ch CHAR(10), vb VARBINARY(50),
            dt DATE, ts TIMESTAMP, c CLOB, bl BLOB, n INT
        )"
    ))
    .unwrap();

    let date = NaiveDate::from_ymd_opt(2026, 3, 14).unwrap();
    let ts = NaiveDateTime::parse_from_str("2026-3-14 9:26:53", "%Y-%m-%d %H:%M:%S").unwrap();
    let bin: Vec<u8> = vec![0xDE, 0xAD, 0xBE, 0xEF];
    {
        let mut ins = conn
            .prepare(&format!(
            "INSERT INTO {t} (i,b,d,f,amt,s,ch,vb,dt,ts,c,bl,n) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)"
        ))
            .unwrap();
        ins.execute(&[
            &42,
            &9_000_000_000i64,
            &std::f64::consts::E,
            &1.5f32,
            &"12345.6789".parse::<Decimal>().unwrap(),
            &"中文abc",
            &"fixed",
            &bin,
            &date,
            &ts,
            &"大段CLOB内容".repeat(500),
            &vec![7u8; 300],
            &Option::<i32>::None,
        ])
        .unwrap();
    }

    let mut sel = conn
        .prepare(&format!("SELECT i,b,d,f,amt,s,ch,vb,dt,ts,c,bl,n FROM {t}"))
        .unwrap();
    let mut cur = sel.query(&[]).unwrap();
    let n = cur.fetch_page().unwrap();
    assert_eq!(n, 1);
    assert_eq!(cur.column_count(), 13);

    // borrowed, zero-allocation reads
    assert!(!cur.is_null(0, 0));
    assert_eq!(cur.col_i64(0, 0).unwrap(), Some(42)); // INT
    assert_eq!(cur.col_i64(1, 0).unwrap(), Some(9_000_000_000)); // BIGINT
    assert!((cur.col_f64(2, 0).unwrap().unwrap() - std::f64::consts::E).abs() < 1e-9); // DOUBLE
    assert!((cur.col_f64(3, 0).unwrap().unwrap() - 1.5).abs() < 1e-6); // FLOAT
    assert_eq!(cur.col_text(5, 0).unwrap(), Some("中文abc")); // VARCHAR borrowed
    assert_eq!(
        cur.col_text(6, 0).unwrap().map(str::trim_end),
        Some("fixed")
    ); // CHAR
    assert_eq!(cur.col_bytes(7, 0).unwrap(), Some(&bin[..])); // VARBINARY borrowed
    assert!(cur.is_null(12, 0)); // NULL column
    assert_eq!(cur.col_i64(12, 0).unwrap(), None);

    // CLOB / BLOB are LOB columns: read via col_value (decodes, allocates)
    match cur.col_value(10, 0).unwrap() {
        Value::Clob(s) => assert_eq!(s, "大段CLOB内容".repeat(500)),
        other => panic!("expected Clob, got {other:?}"),
    }
    match cur.col_value(11, 0).unwrap() {
        Value::Blob(b) => assert_eq!(b, vec![7u8; 300]),
        other => panic!("expected Blob, got {other:?}"),
    }

    // col_value fallback for date/timestamp/decimal
    match cur.col_value(8, 0).unwrap() {
        Value::Date(d) => assert_eq!(d, date),
        other => panic!("expected Date, got {other:?}"),
    }
    match cur.col_value(9, 0).unwrap() {
        Value::Timestamp(x) => assert_eq!(x.date(), date),
        other => panic!("expected Timestamp, got {other:?}"),
    }
    match cur.col_value(4, 0).unwrap() {
        Value::Decimal(d) => assert_eq!(d.to_string(), "12345.6789"),
        other => panic!("expected Decimal, got {other:?}"),
    }

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

// ---------------------------------------------------------------------------
// JOINs across tables
// ---------------------------------------------------------------------------
#[test]
fn t21_join_queries() {
    let Some(conn) = connect() else { return };
    let a = tbl("JA");
    let b = tbl("JB");
    conn.execute(&format!("DROP TABLE IF EXISTS {a}")).ok();
    conn.execute(&format!("DROP TABLE IF EXISTS {b}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {a} (id INT, name VARCHAR(30), dept INT)"
    ))
    .unwrap();
    conn.execute(&format!("CREATE TABLE {b} (dept INT, dname VARCHAR(30))"))
        .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {a} VALUES (?,?,?)"))
            .unwrap();
        for (id, name, dept) in [
            (1, "张三", 10),
            (2, "李四", 10),
            (3, "王五", 20),
            (4, "赵六", 30),
        ] {
            ins.execute(&[&id, &name, &dept]).unwrap();
        }
        let mut insd = conn
            .prepare(&format!("INSERT INTO {b} VALUES (?,?)"))
            .unwrap();
        insd.execute(&[&10, &"研发部"]).unwrap();
        insd.execute(&[&20, &"市场部"]).unwrap();
        // dept 30 has no department row (tests LEFT JOIN semantics)
    }

    // INNER JOIN
    let rows = conn
        .query_all(
            &format!(
                "SELECT a.name, b.dname FROM {a} a JOIN {b} b ON a.dept = b.dept ORDER BY a.id"
            ),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 3); // 赵六 (dept 30) excluded
    assert_eq!(rows[0].get::<String>(0).unwrap(), "张三");
    assert_eq!(rows[0].get::<String>(1).unwrap(), "研发部");

    // LEFT JOIN keeps dept-30 row with NULL department
    let rows = conn
        .query_all(
            &format!(
                "SELECT a.name, b.dname FROM {a} a LEFT JOIN {b} b ON a.dept = b.dept ORDER BY a.id"
            ),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 4);
    let last = rows.last().unwrap();
    assert_eq!(last.get::<String>(0).unwrap(), "赵六");
    assert!(last.try_get::<String>(1).unwrap().is_none());

    // aggregate over a join
    let rows = conn
        .query_all(
            &format!(
                "SELECT b.dname, COUNT(*) c FROM {a} a JOIN {b} b ON a.dept = b.dept
                 GROUP BY b.dname ORDER BY b.dname"
            ),
            &[],
        )
        .unwrap();
    assert!(!rows.is_empty());

    // borrowed fast path over a join result
    {
        let mut sel = conn
            .prepare(&format!(
                "SELECT a.id, b.dname FROM {a} a JOIN {b} b ON a.dept = b.dept ORDER BY a.id"
            ))
            .unwrap();
        let mut cur = sel.query(&[]).unwrap();
        let mut total = 0;
        loop {
            let n = cur.fetch_page().unwrap();
            if n == 0 {
                break;
            }
            for r in 0..n {
                total += cur.col_i64(0, r).unwrap().unwrap();
                let _ = cur.col_text(1, r).unwrap();
            }
        }
        assert_eq!(total, 1 + 2 + 3); // depts 10,10,20 → ids 1,2,3
    }

    conn.execute(&format!("DROP TABLE {a}")).ok();
    conn.execute(&format!("DROP TABLE {b}")).ok();
}

// ---------------------------------------------------------------------------
// Aggregates: GROUP BY / HAVING / SUM / AVG / MIN / MAX
// ---------------------------------------------------------------------------
#[test]
fn t22_aggregates() {
    let Some(conn) = connect() else { return };
    let t = tbl("AGG");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (grp INT, val DOUBLE, txt VARCHAR(10))"
    ))
    .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?,?,?)"))
            .unwrap();
        let data = [
            (1, 10.0, "a"),
            (1, 20.0, "b"),
            (1, 30.0, "c"),
            (2, 5.0, "d"),
            (2, 15.0, "e"),
            (3, 100.0, "f"),
        ];
        for (g, v, x) in data {
            ins.execute(&[&g, &v, &x]).unwrap();
        }
    }

    let rows = conn
        .query_all(
            &format!(
                "SELECT grp, SUM(val) s, AVG(val) a, MIN(val) mn, MAX(val) mx, COUNT(*) c
                 FROM {t} GROUP BY grp ORDER BY grp"
            ),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!((rows[0].get::<f64>(1).unwrap() - 60.0).abs() < 1e-9); // SUM grp1
    assert!((rows[0].get::<f64>(2).unwrap() - 20.0).abs() < 1e-9); // AVG grp1
    assert_eq!(rows[0].get::<i64>(5).unwrap(), 3); // COUNT grp1
    assert!((rows[2].get::<f64>(3).unwrap() - 100.0).abs() < 1e-9); // MIN grp3

    // HAVING
    let rows = conn
        .query_all(
            &format!(
                "SELECT grp, SUM(val) s FROM {t} GROUP BY grp HAVING SUM(val) > 50 ORDER BY grp"
            ),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 2); // grp1 (60) and grp3 (100), not grp2 (20)

    // scalar aggregate
    let rows = conn
        .query_all(&format!("SELECT COUNT(*), SUM(val) FROM {t}"), &[])
        .unwrap();
    assert_eq!(rows[0].get::<i64>(0).unwrap(), 6);

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

// ---------------------------------------------------------------------------
// Subqueries: IN (SELECT ...), correlated EXISTS, scalar subquery
// ---------------------------------------------------------------------------
#[test]
fn t23_subqueries() {
    let Some(conn) = connect() else { return };
    let a = tbl("SA");
    let b = tbl("SB");
    conn.execute(&format!("DROP TABLE IF EXISTS {a}")).ok();
    conn.execute(&format!("DROP TABLE IF EXISTS {b}")).ok();
    conn.execute(&format!("CREATE TABLE {a} (id INT, v VARCHAR(10))"))
        .unwrap();
    conn.execute(&format!("CREATE TABLE {b} (aid INT, tag VARCHAR(10))"))
        .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {a} VALUES (?,?)"))
            .unwrap();
        for (i, v) in [(1, "x"), (2, "y"), (3, "z"), (4, "w")] {
            ins.execute(&[&i, &v]).unwrap();
        }
        let mut insb = conn
            .prepare(&format!("INSERT INTO {b} VALUES (?,?)"))
            .unwrap();
        insb.execute(&[&1, &"hot"]).unwrap();
        insb.execute(&[&3, &"hot"]).unwrap();
        insb.execute(&[&1, &"cold"]).unwrap();
    }

    // IN (SELECT ...)
    let rows = conn
        .query_all(
            &format!("SELECT id, v FROM {a} WHERE id IN (SELECT aid FROM {b} WHERE tag = 'hot') ORDER BY id"),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<i64>(0).unwrap(), 1);
    assert_eq!(rows[1].get::<i64>(0).unwrap(), 3);

    // correlated EXISTS
    let rows = conn
        .query_all(
            &format!(
                "SELECT id FROM {a} x WHERE EXISTS (SELECT 1 FROM {b} y WHERE y.aid = x.id AND y.tag = 'hot') ORDER BY id"
            ),
            &[],
        )
        .unwrap();
    assert_eq!(rows.len(), 2);

    // scalar subquery in SELECT list
    let rows = conn
        .query_all(
            &format!(
                "SELECT id, (SELECT COUNT(*) FROM {b} y WHERE y.aid = x.id) cnt FROM {a} x ORDER BY id"
            ),
            &[],
        )
        .unwrap();
    assert_eq!(rows[0].get::<i64>(1).unwrap(), 2); // id=1 has hot+cold
    assert_eq!(rows[1].get::<i64>(1).unwrap(), 0); // id=2 none

    conn.execute(&format!("DROP TABLE {a}")).ok();
    conn.execute(&format!("DROP TABLE {b}")).ok();
}

// ---------------------------------------------------------------------------
// Pagination via LIMIT/OFFSET
// ---------------------------------------------------------------------------
#[test]
fn t24_pagination() {
    let Some(conn) = connect() else { return };
    let t = tbl("PG");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!("CREATE TABLE {t} (id INT, v VARCHAR(20))"))
        .unwrap();
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?,?)"))
            .unwrap();
        for i in 0..137i32 {
            ins.execute(&[&i, &format!("v{i}")]).unwrap();
        }
    }
    // page through with LIMIT/OFFSET
    let mut seen = Vec::new();
    let mut offset = 0i64;
    let page = 50;
    loop {
        let sql = format!("SELECT id FROM {t} ORDER BY id LIMIT {page} OFFSET {offset}");
        let rows = conn.query_all(&sql, &[]).unwrap();
        if rows.is_empty() {
            break;
        }
        for r in &rows {
            seen.push(r.get::<i64>(0).unwrap());
        }
        if (rows.len() as i64) < page {
            break;
        }
        offset += page;
    }
    assert_eq!(seen.len(), 137);
    assert_eq!(seen.first(), Some(&0));
    assert_eq!(seen.last(), Some(&136));
    // no duplicates / gaps
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 137);

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

// ---------------------------------------------------------------------------
// Mixed read/write transaction with commit, then a rollback variant
// ---------------------------------------------------------------------------
#[test]
fn t25_transaction_mixed() {
    let Some(mut conn) = connect() else { return };
    let t = tbl("TX");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (id INT, v VARCHAR(20), bal DOUBLE)"
    ))
    .unwrap();
    conn.set_autocommit(false).unwrap();

    // seed inside the transaction
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?,?,?)"))
            .unwrap();
        ins.execute(&[&1, &"init", &100.0]).unwrap();
    }
    // read-your-writes within the transaction
    let rows = conn
        .query_all(&format!("SELECT bal FROM {t} WHERE id = 1"), &[])
        .unwrap();
    assert!((rows[0].get::<f64>(0).unwrap() - 100.0).abs() < 1e-9);
    // update based on the read
    conn.execute(&format!("UPDATE {t} SET bal = bal + 50 WHERE id = 1"))
        .unwrap();
    // delete a row that doesn't exist (no-op)
    conn.execute(&format!("DELETE FROM {t} WHERE id = 999"))
        .unwrap();
    conn.commit().unwrap();

    let rows = conn
        .query_all(&format!("SELECT bal FROM {t} WHERE id = 1"), &[])
        .unwrap();
    assert!((rows[0].get::<f64>(0).unwrap() - 150.0).abs() < 1e-9);

    // rollback variant: everything undone
    conn.execute(&format!("INSERT INTO {t} VALUES (2, 'ghost', 1.0)"))
        .unwrap();
    conn.execute(&format!("UPDATE {t} SET bal = 999 WHERE id = 1"))
        .unwrap();
    conn.rollback().unwrap();
    let rows = conn
        .query_all(&format!("SELECT COUNT(*) FROM {t}"), &[])
        .unwrap();
    assert_eq!(rows[0].get::<i64>(0).unwrap(), 1); // only id=1 survived
    let rows = conn
        .query_all(&format!("SELECT bal FROM {t} WHERE id = 1"), &[])
        .unwrap();
    assert!((rows[0].get::<f64>(0).unwrap() - 150.0).abs() < 1e-9); // update rolled back

    conn.set_autocommit(true).unwrap();
    conn.execute(&format!("DROP TABLE {t}")).ok();
}

// ---------------------------------------------------------------------------
// All types + Chinese + LOB comprehensive round-trip, read via borrowed API
// ---------------------------------------------------------------------------
#[test]
fn t26_all_types_chinese_lob() {
    let Some(conn) = connect() else { return };
    let t = tbl("ALL");
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (
            id INT, i_t TINYINT, s_t SMALLINT, b_t BIGINT,
            d_t DECIMAL(30,20), r_t DOUBLE, f_t FLOAT, bit_t BIT,
            c_t CHAR(30), v_t VARCHAR(200), vb_t VARBINARY(100),
            dt_t DATE, tm_t TIME, ts_t TIMESTAMP,
            clob_t CLOB, blob_t BLOB
        )"
    ))
    .unwrap();

    let chinese =
        "达梦数据库复杂场景测试：简体中文、繁體中文、𠀀𠀁扩展字、，。；：！、（）【】全角１２３";
    let big_clob = "CLOB内容🚀".repeat(600); // > 4 KiB → stream bind
    let blob: Vec<u8> = (0..9000u32).map(|i| (i % 251) as u8).collect(); // > 8188 → stream
    let date = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
    let ts = NaiveDateTime::parse_from_str("2026-12-10 13:14:56.123456", "%Y-%m-%d %H:%M:%S%.f")
        .unwrap();

    {
        let mut ins = conn
            .prepare(&format!(
                "INSERT INTO {t} VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)"
            ))
            .unwrap();
        ins.execute(&[
            &7,
            &1i8,
            &300i16,
            &(i64::MIN / 2),
            &"3.14159265358979323846".parse::<Decimal>().unwrap(),
            &std::f64::consts::E,
            &0.5f32,
            &true,
            &"定长CHAR列",
            &chinese,
            &vec![1u8, 2, 3],
            &date,
            &chrono::NaiveTime::from_hms_opt(13, 14, 56).unwrap(),
            &ts,
            &big_clob,
            &blob,
        ])
        .unwrap();
    }

    // read back through the borrowed fast path + col_value
    let mut sel = conn.prepare(&format!("SELECT * FROM {t}")).unwrap();
    let mut cur = sel.query(&[]).unwrap();
    let n = cur.fetch_page().unwrap();
    assert_eq!(n, 1);
    assert_eq!(cur.column_count(), 16);

    assert_eq!(cur.col_i64(0, 0).unwrap(), Some(7));
    assert_eq!(cur.col_i64(1, 0).unwrap(), Some(1)); // TINYINT
    assert_eq!(cur.col_i64(2, 0).unwrap(), Some(300)); // SMALLINT
    assert_eq!(cur.col_i64(3, 0).unwrap(), Some(i64::MIN / 2)); // BIGINT
    assert!((cur.col_f64(5, 0).unwrap().unwrap() - std::f64::consts::E).abs() < 1e-12); // DOUBLE
    assert_eq!(cur.col_text(9, 0).unwrap(), Some(chinese)); // VARCHAR Chinese
    assert_eq!(cur.col_bytes(10, 0).unwrap(), Some(&[1u8, 2, 3][..]));
    match cur.col_value(4, 0).unwrap() {
        Value::Decimal(d) => assert_eq!(d.to_string(), "3.14159265358979323846"),
        other => panic!("expected Decimal, got {other:?}"),
    }
    match cur.col_value(12, 0).unwrap() {
        Value::Time(t) => {
            assert_eq!(t.hour(), 13);
            assert_eq!(t.minute(), 14);
        }
        other => panic!("expected Time, got {other:?}"),
    }
    // CLOB / BLOB round-trip (large, streamed) — LOB via col_value
    match cur.col_value(14, 0).unwrap() {
        Value::Clob(s) => assert_eq!(s, big_clob),
        other => panic!("expected Clob, got {other:?}"),
    }
    match cur.col_value(15, 0).unwrap() {
        Value::Blob(b) => assert_eq!(b, blob),
        other => panic!("expected Blob, got {other:?}"),
    }

    // full owned Row API for the same data
    let rows = conn
        .query_all(&format!("SELECT v_t, clob_t FROM {t}"), &[])
        .unwrap();
    assert_eq!(rows[0].get::<String>(0).unwrap(), chinese);
    assert_eq!(rows[0].get::<String>(1).unwrap(), big_clob);

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

// ---------------------------------------------------------------------------
// Bulk load (execute_many) + bulk read (borrowed path) + checksum
// ---------------------------------------------------------------------------
#[test]
fn t27_bulk_load_read() {
    let Some(conn) = connect() else { return };
    let t = tbl("BL");
    let n = 10_000i64;
    conn.execute(&format!("DROP TABLE IF EXISTS {t}")).ok();
    conn.execute(&format!(
        "CREATE TABLE {t} (id BIGINT, k INT, v VARCHAR(40), d DOUBLE)"
    ))
    .unwrap();

    // bulk load via array-bound execute_many
    {
        let mut ins = conn
            .prepare(&format!("INSERT INTO {t} VALUES (?, ?, ?, ?)"))
            .unwrap();
        let ids: Vec<i64> = (0..n).collect();
        let ks: Vec<i32> = ids.iter().map(|i| (*i % 997) as i32).collect();
        let vs: Vec<String> = ids.iter().map(|i| format!("row-{i}-中文")).collect();
        let ds: Vec<f64> = ids.iter().map(|i| *i as f64 * 0.5).collect();
        let rows: Vec<Vec<&dyn ToSql>> = (0..n as usize)
            .map(|idx| {
                vec![
                    &ids[idx] as &dyn ToSql,
                    &ks[idx] as &dyn ToSql,
                    &vs[idx] as &dyn ToSql,
                    &ds[idx] as &dyn ToSql,
                ]
            })
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        let done = ins.execute_many(&refs).unwrap();
        assert_eq!(done, n as u64);
    }

    // bulk read via borrowed fast path, verify checksums
    {
        let mut sel = conn
            .prepare(&format!("SELECT id, k, v, d FROM {t} ORDER BY id"))
            .unwrap();
        let mut cur = sel.query(&[]).unwrap();
        let mut rows = 0u64;
        let mut id_sum = 0i64;
        let mut d_sum = 0f64;
        let mut chinese_ok = 0u64;
        loop {
            let got = cur.fetch_page().unwrap();
            if got == 0 {
                break;
            }
            for r in 0..got {
                id_sum += cur.col_i64(0, r).unwrap().unwrap();
                d_sum += cur.col_f64(3, r).unwrap().unwrap();
                if cur.col_text(2, r).unwrap().unwrap().contains("中文") {
                    chinese_ok += 1;
                }
                rows += 1;
            }
        }
        assert_eq!(rows, n as u64);
        let expect_id: i64 = (0..n).sum();
        assert_eq!(id_sum, expect_id);
        let expect_d: f64 = (0..n).map(|i| i as f64 * 0.5).sum();
        assert!((d_sum - expect_d).abs() < 1e-3 * expect_d.abs().max(1.0));
        assert_eq!(chinese_ok, n as u64); // every row's Chinese text intact
    }

    // aggregate over the bulk-loaded table (server-side)
    let rows = conn
        .query_all(&format!("SELECT COUNT(*), SUM(id), MAX(k) FROM {t}"), &[])
        .unwrap();
    assert_eq!(rows[0].get::<i64>(0).unwrap(), n);
    assert_eq!(rows[0].get::<i64>(1).unwrap(), (0..n).sum::<i64>());

    conn.execute(&format!("DROP TABLE {t}")).ok();
}

// ---------------------------------------------------------------------------
// Concurrent read/write through the pool (each thread its own table)
// ---------------------------------------------------------------------------
#[test]
fn t28_pool_concurrent_rw() {
    let Some(_) = connect() else { return };
    let pool_opts = PoolOptions {
        max_open: 4,
        min_idle: 2,
        ..Default::default()
    };
    let pool = std::sync::Arc::new(
        Pool::new(
            opts().expect("DM_* env configured (test connected above)"),
            pool_opts,
        )
        .unwrap(),
    );
    let threads = 4;
    let per_thread = 500i64;
    let mut handles = Vec::new();
    for th in 0..threads {
        let pool = pool.clone();
        handles.push(std::thread::spawn(move || -> i64 {
            let t = tbl(&format!("PL{th}"));
            let conn = pool.get().unwrap();
            conn.execute(&format!("CREATE TABLE {t} (id BIGINT, v VARCHAR(30))"))
                .unwrap();
            // bulk write
            {
                let mut ins = conn
                    .prepare(&format!("INSERT INTO {t} VALUES (?, ?)"))
                    .unwrap();
                let ids: Vec<i64> = (0..per_thread).collect();
                let vs: Vec<String> = ids.iter().map(|i| format!("t{th}-{i}")).collect();
                let rows: Vec<Vec<&dyn ToSql>> = (0..per_thread as usize)
                    .map(|idx| vec![&ids[idx] as &dyn ToSql, &vs[idx] as &dyn ToSql])
                    .collect();
                let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
                ins.execute_many(&refs).unwrap();
            }
            // read back and checksum
            let mut sel = conn
                .prepare(&format!("SELECT id FROM {t} ORDER BY id"))
                .unwrap();
            let mut cur = sel.query(&[]).unwrap();
            let mut sum = 0i64;
            let mut cnt = 0;
            loop {
                let got = cur.fetch_page().unwrap();
                if got == 0 {
                    break;
                }
                for r in 0..got {
                    sum += cur.col_i64(0, r).unwrap().unwrap();
                    cnt += 1;
                }
            }
            assert_eq!(cnt as i64, per_thread);
            conn.execute(&format!("DROP TABLE {t}")).ok();
            sum
        }));
    }
    let mut total = 0i64;
    for h in handles {
        total += h.join().expect("thread panicked");
    }
    let expect: i64 = (0..per_thread).sum::<i64>() * threads as i64;
    assert_eq!(total, expect);
}
