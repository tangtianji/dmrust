//! Complex-scenario throughput benchmark: dmrust vs dm-pure.
//!
//! One process runs ONE driver's scenario suite (env `CX_DRIVER=dmrust|dmpure`),
//! so the orchestrator can repeat rounds as separate processes.  Schema
//! isolation: dmrust → `test1` (client-side rewrite, unqualified DML/queries),
//! dm-pure → `test2` (explicitly qualified SQL).  DDL is always explicitly
//! qualified on both sides (the dmrust rewriter intentionally leaves DDL
//! targets untouched).
//!
//! Machine-readable output (one line per measurement):
//!   RESULT driver=<d> scenario=<s> rows=<n> ms=<t> rate=<rows/s> [err=<msg>]
//!
//! Usage:
//!   DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> \
//!     CX_DRIVER=dmrust cargo run --release --bin complex_bench

use std::time::{Duration, Instant};

use dm_pure::{result::DmDate, result::DmDateTime, result::DmTime, DmClient, Param};
use dm_rust::prelude::*;

const N: i64 = 20_000;
const NT: i64 = 2_000; // wide-row (types) scenario size
const POOL_THREADS: i64 = 4;
const POOL_PER: i64 = 5_000;
const SCH_RUST: &str = "test1";
const SCH_PURE: &str = "test2";

fn env_host() -> (String, u16) {
    let host = std::env::var("DM_HOST").expect("DM_HOST not set (e.g. DM_HOST=<host>:5236)");
    match host.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(5236)),
        None => (host, 5236),
    }
}

fn creds() -> (String, String) {
    (
        std::env::var("DM_USER").expect("DM_USER not set (login user)"),
        std::env::var("DM_PASS").expect("DM_PASS not set (login password)"),
    )
}

fn emit(driver: &str, scenario: &str, rows: i64, dt: Duration, err: Option<&str>) {
    let ms = dt.as_secs_f64() * 1000.0;
    match err {
        Some(e) => println!(
            "RESULT driver={driver} scenario={scenario} rows={rows} ms={ms:.2} rate=0 err={e}"
        ),
        None => {
            let rate = rows as f64 / dt.as_secs_f64();
            println!(
                "RESULT driver={driver} scenario={scenario} rows={rows} ms={ms:.2} rate={rate:.0}"
            );
            println!(
                "  {driver} {scenario:<14} {rows:>6} rows in {ms:>9.2} ms  ({rate:>9.0} rows/s)"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Shared workload data (identical shape for every driver)
// ---------------------------------------------------------------------------

fn row_v(i: i64) -> String {
    format!("row-{i}-中文")
}
fn row_dec(i: i64) -> String {
    format!("{i}.1234567890")
}
fn row_chinese() -> &'static str {
    "达梦复杂场景测试：简、繁、𠀀扩展、，。；！【】全角１２３"
}

/// Checksum shared by all read scenarios: id sum + decimal sum + non-null
/// counts.  Type-agnostic so every driver can compute it identically.
#[derive(Default, Debug, PartialEq)]
struct Ck {
    id: i64,
    dec: f64,
}

// ---------------------------------------------------------------------------
// dmrust driver
// ---------------------------------------------------------------------------

fn setup_dmrust(conn: &Connection) -> dm_rust::Result<()> {
    let _ = conn.execute(&format!("DROP SCHEMA {SCH_RUST} CASCADE"));
    conn.execute(&format!("CREATE SCHEMA {SCH_RUST}"))?;
    for ddl in [
        format!("CREATE TABLE {SCH_RUST}.CX_A (id BIGINT, k INT, v VARCHAR(64), d DOUBLE)"),
        format!("CREATE TABLE {SCH_RUST}.CX_B (dept INT, dname VARCHAR(32))"),
        format!("CREATE TABLE {SCH_RUST}.CX_L (id BIGINT, k INT, v VARCHAR(64), d DOUBLE)"),
        format!("CREATE TABLE {SCH_RUST}.CX_TX (id BIGINT, v VARCHAR(64))"),
        format!(
            "CREATE TABLE {SCH_RUST}.CX_T (id BIGINT, chinese VARCHAR(200), \
             dec DECIMAL(30,10), d DOUBLE, dt DATE, ts TIMESTAMP)"
        ),
    ] {
        conn.execute(&ddl)?;
    }
    // seed CX_A (untimed) through the driver's bulk path
    let mut ins = conn.prepare("INSERT INTO CX_A VALUES (?, ?, ?, ?)")?;
    let ids: Vec<i64> = (0..N).collect();
    let ks: Vec<i32> = ids.iter().map(|i| *i as i32 % 997).collect();
    let vs: Vec<String> = ids.iter().map(|i| row_v(*i)).collect();
    let ds: Vec<f64> = ids.iter().map(|i| *i as f64 * 0.5).collect();
    let rows: Vec<Vec<&dyn ToSql>> = (0..N as usize)
        .map(|k| {
            vec![
                &ids[k] as &dyn ToSql,
                &ks[k] as &dyn ToSql,
                &vs[k] as &dyn ToSql,
                &ds[k] as &dyn ToSql,
            ]
        })
        .collect();
    let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
    ins.execute_many(&refs)?;
    let mut insb = conn.prepare("INSERT INTO CX_B VALUES (?, ?)")?;
    for (d, n) in [(1, "研发"), (2, "市场"), (3, "财务")] {
        insb.execute(&[&d, &n])?;
    }
    Ok(())
}

fn run_dmrust() -> dm_rust::Result<()> {
    let (host, _) = env_host();
    let (user, pass) = creds();
    let mut conn =
        Connection::connect(&ConnectOptions::new(&host, &user, &pass).current_schema(SCH_RUST))?;
    setup_dmrust(&conn)?;

    // 1. join
    let t = Instant::now();
    let rows = conn.query_all(
        "SELECT a.id, b.dname FROM CX_A a JOIN CX_B b ON (a.k % 3) + 1 = b.dept ORDER BY a.id",
        &[],
    )?;
    emit("dmrust", "join", N, t.elapsed(), None);
    assert_eq!(rows.len() as i64, N);

    // 2. aggregate
    let t = Instant::now();
    let g = conn.query_all(
        "SELECT k % 100 g, SUM(d) s, AVG(d) a, MIN(d) mn, MAX(d) mx, COUNT(*) c
         FROM CX_A GROUP BY k % 100 HAVING COUNT(*) > 10 ORDER BY g",
        &[],
    )?;
    emit("dmrust", "aggregate", N, t.elapsed(), None);
    assert!(!g.is_empty());

    // 3. subqueries (IN / correlated EXISTS / scalar)
    let t = Instant::now();
    let s1 = conn.query_all(
        "SELECT id FROM CX_A WHERE id IN (SELECT id FROM CX_A WHERE id >= 19990) ORDER BY id",
        &[],
    )?;
    let s2 = conn.query_all(
        "SELECT COUNT(*) FROM CX_A x WHERE EXISTS (SELECT 1 FROM CX_B y WHERE y.dept = (x.k % 3) + 1)",
        &[],
    )?;
    let s3 = conn.query_all(
        "SELECT id, (SELECT COUNT(*) FROM CX_B y WHERE y.dept = (x.k % 3) + 1) c FROM CX_A x WHERE id < 100 ORDER BY id",
        &[],
    )?;
    emit("dmrust", "subquery", N, t.elapsed(), None);
    assert_eq!(s1.len(), 10);
    assert_eq!(s2[0].get::<i64>(0)?, N);
    assert_eq!(s3.len(), 100);

    // 4. pagination (LIMIT/OFFSET, 50-row pages)
    let t = Instant::now();
    let mut seen = 0i64;
    let mut off = 0i64;
    loop {
        let page = conn.query_all(
            &format!("SELECT id FROM CX_A ORDER BY id LIMIT 50 OFFSET {off}"),
            &[],
        )?;
        seen += page.len() as i64;
        if page.len() < 50 {
            break;
        }
        off += 50;
    }
    emit("dmrust", "pagination", seen, t.elapsed(), None);
    assert_eq!(seen, N);

    // 5. mixed transactions (10 commit + 1 rollback); batch write per txn,
    //    mirroring the other drivers' executemany-per-txn workload
    let t = Instant::now();
    conn.set_autocommit(false)?;
    for txn in 0..10 {
        let mut ins = conn.prepare("INSERT INTO CX_TX VALUES (?, ?)")?;
        let ids: Vec<i64> = (0..100).map(|j| txn * 100 + j).collect();
        let vs: Vec<String> = (0..100).map(row_v).collect();
        let rows: Vec<Vec<&dyn ToSql>> = (0..100usize)
            .map(|k| vec![&ids[k] as &dyn ToSql, &vs[k] as &dyn ToSql])
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        ins.execute_many(&refs)?;
        conn.execute("UPDATE CX_TX SET v = 'upd' WHERE id < 1000")?;
        let _ = conn.query_all("SELECT COUNT(*) FROM CX_TX", &[])?;
        conn.commit()?;
    }
    {
        let mut ins = conn.prepare("INSERT INTO CX_TX VALUES (?, ?)")?;
        let ids: Vec<i64> = (0..100).map(|j| 9000 + j).collect();
        let vs: Vec<String> = (0..100).map(row_v).collect();
        let rows: Vec<Vec<&dyn ToSql>> = (0..100usize)
            .map(|k| vec![&ids[k] as &dyn ToSql, &vs[k] as &dyn ToSql])
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        ins.execute_many(&refs)?;
        conn.rollback()?;
    }
    conn.set_autocommit(true)?;
    emit("dmrust", "txn_mixed", 1000, t.elapsed(), None);

    // 6/7. wide types: write (batch, like the other drivers' executemany)
    // then read+checksum
    let t = Instant::now();
    {
        let mut ins = conn.prepare("INSERT INTO CX_T VALUES (?, ?, ?, ?, ?, ?)")?;
        let ids: Vec<i64> = (0..NT).collect();
        let decs: Vec<String> = ids.iter().map(|i| row_dec(*i)).collect();
        let ds: Vec<f64> = ids.iter().map(|i| *i as f64 * 0.5).collect();
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 14).unwrap();
        let ts = chrono::NaiveDateTime::parse_from_str("2026-3-14 9:26:53", "%Y-%m-%d %H:%M:%S")
            .unwrap();
        let chinese = row_chinese();
        let rows: Vec<Vec<&dyn ToSql>> = (0..NT as usize)
            .map(|k| {
                vec![
                    &ids[k] as &dyn ToSql,
                    &chinese as &dyn ToSql,
                    &decs[k] as &dyn ToSql,
                    &ds[k] as &dyn ToSql,
                    &date as &dyn ToSql,
                    &ts as &dyn ToSql,
                ]
            })
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        ins.execute_many(&refs)?;
    }
    emit("dmrust", "types_write", NT, t.elapsed(), None);

    let t = Instant::now();
    let mut ck = Ck::default();
    {
        let mut sel = conn.prepare("SELECT id, chinese, dec FROM CX_T")?;
        let mut cur = sel.query(&[])?;
        loop {
            let n = cur.fetch_page()?;
            if n == 0 {
                break;
            }
            for r in 0..n {
                ck.id += cur.col_i64(0, r)?.unwrap_or(0);
                assert_eq!(cur.col_text(1, r)?, Some(row_chinese()));
                if let Value::Decimal(d) = cur.col_value(2, r)? {
                    ck.dec += d.to_f64();
                }
            }
        }
    }
    emit("dmrust", "types_read", NT, t.elapsed(), None);
    assert!(ck.id == (0..NT).sum::<i64>() && ck.dec > 0.0);

    // 8/9. bulk load then bulk read (self-seeded; read timed only)
    let t = Instant::now();
    conn.execute("DELETE FROM CX_L")?;
    {
        let mut ins = conn.prepare("INSERT INTO CX_L VALUES (?, ?, ?, ?)")?;
        let ids: Vec<i64> = (0..N).collect();
        let ks: Vec<i32> = ids.iter().map(|i| *i as i32 % 997).collect();
        let vs: Vec<String> = ids.iter().map(|i| row_v(*i)).collect();
        let ds: Vec<f64> = ids.iter().map(|i| *i as f64 * 0.5).collect();
        let rows: Vec<Vec<&dyn ToSql>> = (0..N as usize)
            .map(|k| {
                vec![
                    &ids[k] as &dyn ToSql,
                    &ks[k] as &dyn ToSql,
                    &vs[k] as &dyn ToSql,
                    &ds[k] as &dyn ToSql,
                ]
            })
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        ins.execute_many(&refs)?;
    }
    emit("dmrust", "bulk_load", N, t.elapsed(), None);

    let t = Instant::now();
    {
        let mut sel = conn.prepare("SELECT id, k, v, d FROM CX_L ORDER BY id")?;
        let mut cur = sel.query(&[])?;
        let mut rows = 0i64;
        let mut id_sum = 0i64;
        loop {
            let n = cur.fetch_page()?;
            if n == 0 {
                break;
            }
            for r in 0..n {
                id_sum += cur.col_i64(0, r)?.unwrap_or(0);
                rows += 1;
            }
        }
        assert_eq!(rows, N);
        assert_eq!(id_sum, (0..N).sum::<i64>());
    }
    emit("dmrust", "bulk_read", N, t.elapsed(), None);

    // 10. concurrent pool write+read
    let pool = std::sync::Arc::new(Pool::new(
        ConnectOptions::new(&host, &user, &pass).current_schema(SCH_RUST),
        PoolOptions {
            max_open: 4,
            min_idle: 2,
            ..Default::default()
        },
    )?);
    let t = Instant::now();
    let mut handles = Vec::new();
    for th in 0..POOL_THREADS {
        let pool = pool.clone();
        handles.push(std::thread::spawn(move || -> i64 {
            let conn = pool.get().unwrap();
            let tbl = format!("{SCH_RUST}.CX_P{th}");
            let _ = conn.execute(&format!("DROP TABLE {tbl}"));
            conn.execute(&format!("CREATE TABLE {tbl} (id BIGINT, v VARCHAR(64))"))
                .unwrap();
            let mut ins = conn
                .prepare(&format!("INSERT INTO {tbl} VALUES (?, ?)"))
                .unwrap();
            let ids: Vec<i64> = (0..POOL_PER).collect();
            let vs: Vec<String> = ids.iter().map(|i| format!("t{th}-{i}")).collect();
            let rows: Vec<Vec<&dyn ToSql>> = (0..POOL_PER as usize)
                .map(|k| vec![&ids[k] as &dyn ToSql, &vs[k] as &dyn ToSql])
                .collect();
            let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
            ins.execute_many(&refs).unwrap();
            let mut sel = conn
                .prepare(&format!("SELECT id FROM {tbl} ORDER BY id"))
                .unwrap();
            let mut cur = sel.query(&[]).unwrap();
            let mut sum = 0i64;
            loop {
                let n = cur.fetch_page().unwrap();
                if n == 0 {
                    break;
                }
                for r in 0..n {
                    sum += cur.col_i64(0, r).unwrap().unwrap_or(0);
                }
            }
            let _ = conn.execute(&format!("DROP TABLE {tbl}"));
            sum
        }));
    }
    let mut total = 0i64;
    for h in handles {
        total += h.join().expect("pool thread panicked");
    }
    emit(
        "dmrust",
        "pool_concurrent",
        POOL_THREADS * POOL_PER,
        t.elapsed(),
        None,
    );
    assert_eq!(total, (0..POOL_PER).sum::<i64>() * POOL_THREADS);

    let _ = conn.execute(&format!("DROP SCHEMA {SCH_RUST} CASCADE"));
    Ok(())
}

// ---------------------------------------------------------------------------
// dm-pure driver
// ---------------------------------------------------------------------------

fn pure_setup(pc: &mut DmClient) -> std::result::Result<(), String> {
    let _ = pc.execute(&format!("DROP SCHEMA {SCH_PURE} CASCADE"), &[]);
    pc.execute(&format!("CREATE SCHEMA {SCH_PURE}"), &[])
        .map_err(|e| e.to_string())?;
    for ddl in [
        format!("CREATE TABLE {SCH_PURE}.CX_A (id BIGINT, k INT, v VARCHAR(64), d DOUBLE)"),
        format!("CREATE TABLE {SCH_PURE}.CX_B (dept INT, dname VARCHAR(32))"),
        format!("CREATE TABLE {SCH_PURE}.CX_L (id BIGINT, k INT, v VARCHAR(64), d DOUBLE)"),
        format!("CREATE TABLE {SCH_PURE}.CX_TX (id BIGINT, v VARCHAR(64))"),
        format!(
            "CREATE TABLE {SCH_PURE}.CX_T (id BIGINT, chinese VARCHAR(200), \
             dec DECIMAL(30,10), d DOUBLE, dt DATE, ts TIMESTAMP)"
        ),
    ] {
        pc.execute(&ddl, &[]).map_err(|e| e.to_string())?;
    }
    let params: Vec<Vec<Param>> = (0..N)
        .map(|i| {
            vec![
                Param::Int(i),
                Param::Int(i % 997),
                Param::Str(row_v(i)),
                Param::Float(i as f64 * 0.5),
            ]
        })
        .collect();
    pc.executemany(
        &format!("INSERT INTO {SCH_PURE}.CX_A VALUES (?, ?, ?, ?)"),
        &params,
    )
    .map_err(|e| e.to_string())?;
    for (d, n) in [(1, "研发"), (2, "市场"), (3, "财务")] {
        pc.execute(
            &format!("INSERT INTO {SCH_PURE}.CX_B VALUES (?, ?)"),
            &[Param::Int(d), Param::Str(n.to_string())],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn run_dmpure() -> std::result::Result<(), String> {
    let (host, port) = env_host();
    let (user, pass) = creds();
    let mut pc = DmClient::new(&host, port, &user, &pass);
    pc.connect().map_err(|e| e.to_string())?;
    pure_setup(&mut pc)?;
    let t0 = format!("{SCH_PURE}.");

    // 1. join
    let t = Instant::now();
    let r = pc
        .execute(
            &format!("SELECT a.id, b.dname FROM {t0}CX_A a JOIN {t0}CX_B b ON (a.k % 3) + 1 = b.dept ORDER BY a.id"),
            &[],
        )
        .map_err(|e| e.to_string())?;
    emit("dmpure", "join", N, t.elapsed(), None);
    assert_eq!(r.rows().map(|x| x.len()).unwrap_or(0), N as usize);

    // 2. aggregate
    let t = Instant::now();
    let g = pc
        .execute(
            &format!("SELECT k % 100 g, SUM(d) s, AVG(d) a, MIN(d) mn, MAX(d) mx, COUNT(*) c FROM {t0}CX_A GROUP BY k % 100 HAVING COUNT(*) > 10 ORDER BY g"),
            &[],
        )
        .map_err(|e| e.to_string())?;
    emit("dmpure", "aggregate", N, t.elapsed(), None);
    assert!(g.rows().map(|x| !x.is_empty()).unwrap_or(false));

    // 3. subqueries
    let t = Instant::now();
    let s1 = pc
        .execute(&format!("SELECT id FROM {t0}CX_A WHERE id IN (SELECT id FROM {t0}CX_A WHERE id >= 19990) ORDER BY id"), &[])
        .map_err(|e| e.to_string())?;
    let s2 = pc
        .execute(&format!("SELECT COUNT(*) FROM {t0}CX_A x WHERE EXISTS (SELECT 1 FROM {t0}CX_B y WHERE y.dept = (x.k % 3) + 1)"), &[])
        .map_err(|e| e.to_string())?;
    let s3 = pc
        .execute(&format!("SELECT id, (SELECT COUNT(*) FROM {t0}CX_B y WHERE y.dept = (x.k % 3) + 1) c FROM {t0}CX_A x WHERE id < 100 ORDER BY id"), &[])
        .map_err(|e| e.to_string())?;
    emit("dmpure", "subquery", N, t.elapsed(), None);
    assert_eq!(s1.rows().map(|x| x.len()).unwrap_or(0), 10);
    assert_eq!(s3.rows().map(|x| x.len()).unwrap_or(0), 100);
    let _ = s2;

    // 4. pagination
    let t = Instant::now();
    let mut seen = 0i64;
    let mut off = 0i64;
    loop {
        let page = pc
            .execute(
                &format!("SELECT id FROM {t0}CX_A ORDER BY id LIMIT 50 OFFSET {off}"),
                &[],
            )
            .map_err(|e| e.to_string())?;
        let n = page.rows().map(|x| x.len()).unwrap_or(0);
        seen += n as i64;
        if n < 50 {
            break;
        }
        off += 50;
    }
    emit("dmpure", "pagination", seen, t.elapsed(), None);
    assert_eq!(seen, N);

    // 5. mixed transactions
    let t = Instant::now();
    for txn in 0..10 {
        pc.begin().map_err(|e| e.to_string())?;
        let params: Vec<Vec<Param>> = (0..100)
            .map(|j| vec![Param::Int(txn * 100 + j), Param::Str(row_v(j))])
            .collect();
        pc.executemany(&format!("INSERT INTO {t0}CX_TX VALUES (?, ?)"), &params)
            .map_err(|e| e.to_string())?;
        pc.execute(
            &format!("UPDATE {t0}CX_TX SET v = 'upd' WHERE id < 1000"),
            &[],
        )
        .map_err(|e| e.to_string())?;
        let _ = pc.execute(&format!("SELECT COUNT(*) FROM {t0}CX_TX"), &[]);
        pc.commit().map_err(|e| e.to_string())?;
    }
    pc.begin().map_err(|e| e.to_string())?;
    {
        let params: Vec<Vec<Param>> = (0..100)
            .map(|j| vec![Param::Int(9000 + j), Param::Str(row_v(j))])
            .collect();
        pc.executemany(&format!("INSERT INTO {t0}CX_TX VALUES (?, ?)"), &params)
            .map_err(|e| e.to_string())?;
    }
    pc.rollback().map_err(|e| e.to_string())?;
    emit("dmpure", "txn_mixed", 1000, t.elapsed(), None);

    // 6/7. wide types
    let t = Instant::now();
    {
        let params: Vec<Vec<Param>> = (0..NT)
            .map(|i| {
                vec![
                    Param::Int(i),
                    Param::Str(row_chinese().to_string()),
                    Param::Str(row_dec(i)),
                    Param::Float(i as f64 * 0.5),
                    Param::Date(DmDate::new(2026, 3, 14)),
                    Param::DateTime(DmDateTime::new(
                        DmDate::new(2026, 3, 14),
                        DmTime::new(9, 26, 53, 0),
                    )),
                ]
            })
            .collect();
        pc.executemany(
            &format!("INSERT INTO {t0}CX_T VALUES (?, ?, ?, ?, ?, ?)"),
            &params,
        )
        .map_err(|e| e.to_string())?;
    }
    emit("dmpure", "types_write", NT, t.elapsed(), None);

    let t = Instant::now();
    let mut ck = Ck::default();
    {
        let r = pc
            .execute(&format!("SELECT id, chinese, dec FROM {t0}CX_T"), &[])
            .map_err(|e| e.to_string())?;
        if let Some(rows) = r.rows() {
            for row in rows {
                if let Some(dm_pure::result::Value::BigInt(v)) = row.first() {
                    ck.id += v;
                }
                if let Some(dm_pure::result::Value::Str(s)) = row.get(1) {
                    assert_eq!(s, row_chinese());
                }
                if let Some(dm_pure::result::Value::Decimal(s)) = row.get(2) {
                    ck.dec += s.parse::<f64>().unwrap_or(0.0);
                }
            }
        }
    }
    emit("dmpure", "types_read", NT, t.elapsed(), None);
    if ck.id != (0..NT).sum::<i64>() || ck.dec <= 0.0 {
        return Err(format!("types checksum mismatch: {ck:?}"));
    }

    // 8/9. bulk load + bulk read
    let t = Instant::now();
    pc.execute(&format!("DELETE FROM {t0}CX_L"), &[])
        .map_err(|e| e.to_string())?;
    let params: Vec<Vec<Param>> = (0..N)
        .map(|i| {
            vec![
                Param::Int(i),
                Param::Int(i % 997),
                Param::Str(row_v(i)),
                Param::Float(i as f64 * 0.5),
            ]
        })
        .collect();
    pc.executemany(
        &format!("INSERT INTO {t0}CX_L VALUES (?, ?, ?, ?)"),
        &params,
    )
    .map_err(|e| e.to_string())?;
    emit("dmpure", "bulk_load", N, t.elapsed(), None);

    let t = Instant::now();
    {
        let r = pc
            .execute(
                &format!("SELECT id, k, v, d FROM {t0}CX_L ORDER BY id"),
                &[],
            )
            .map_err(|e| e.to_string())?;
        let mut rows = 0i64;
        let mut id_sum = 0i64;
        if let Some(rs) = r.rows() {
            for row in rs {
                if let Some(dm_pure::result::Value::BigInt(v)) = row.first() {
                    id_sum += v;
                }
                rows += 1;
            }
        }
        if rows != N || id_sum != (0..N).sum::<i64>() {
            return Err(format!("bulk_read mismatch rows={rows} id_sum={id_sum}"));
        }
    }
    emit("dmpure", "bulk_read", N, t.elapsed(), None);

    // 10. concurrent write+read (one client per thread)
    let t = Instant::now();
    let mut handles = Vec::new();
    for th in 0..POOL_THREADS {
        let (h, p, u, pw) = (host.clone(), port, user.clone(), pass.clone());
        handles.push(std::thread::spawn(
            move || -> std::result::Result<i64, String> {
                let mut pc = DmClient::new(&h, p, &u, &pw);
                pc.connect().map_err(|e| e.to_string())?;
                let tbl = format!("{SCH_PURE}.CX_P{th}");
                let _ = pc.execute(&format!("DROP TABLE {tbl}"), &[]);
                pc.execute(
                    &format!("CREATE TABLE {tbl} (id BIGINT, v VARCHAR(64))"),
                    &[],
                )
                .map_err(|e| e.to_string())?;
                let params: Vec<Vec<Param>> = (0..POOL_PER)
                    .map(|i| vec![Param::Int(i), Param::Str(format!("t{th}-{i}"))])
                    .collect();
                pc.executemany(&format!("INSERT INTO {tbl} VALUES (?, ?)"), &params)
                    .map_err(|e| e.to_string())?;
                let r = pc
                    .execute(&format!("SELECT id FROM {tbl} ORDER BY id"), &[])
                    .map_err(|e| e.to_string())?;
                let mut sum = 0i64;
                if let Some(rows) = r.rows() {
                    for row in rows {
                        if let Some(dm_pure::result::Value::BigInt(v)) = row.first() {
                            sum += v;
                        }
                    }
                }
                let _ = pc.execute(&format!("DROP TABLE {tbl}"), &[]);
                pc.close();
                Ok(sum)
            },
        ));
    }
    let mut total = 0i64;
    for h in handles {
        total += h.join().expect("thread panicked")?;
    }
    emit(
        "dmpure",
        "pool_concurrent",
        POOL_THREADS * POOL_PER,
        t.elapsed(),
        None,
    );
    if total != (0..POOL_PER).sum::<i64>() * POOL_THREADS {
        return Err(format!("pool checksum mismatch: {total}"));
    }

    let _ = pc.execute(&format!("DROP SCHEMA {SCH_PURE} CASCADE"), &[]);
    pc.close();
    Ok(())
}

fn main() {
    let driver = std::env::var("CX_DRIVER").unwrap_or_else(|_| "dmrust".into());
    let round = std::env::var("CX_ROUND").unwrap_or_else(|_| "1".into());
    println!("# complex_bench driver={driver} round={round}");
    let res = match driver.as_str() {
        "dmrust" => run_dmrust().map_err(|e| e.to_string()),
        "dmpure" => run_dmpure(),
        other => Err(format!("unknown CX_DRIVER={other}")),
    };
    if let Err(e) = res {
        eprintln!("FAILED: {e}");
        std::process::exit(2);
    }
    println!("# complex_bench {driver} round {round} done");
}
