//! Head-to-head throughput comparison: dmrust (DPI-based) vs dm-pure
//! (pure-Rust wire protocol).
//!
//! Both drivers use the SAME account.  Isolation comes from schemas:
//!   - dmrust  connects with `current_schema("test1")` and writes plain,
//!     unqualified SQL — the driver prefixes `test1.` client-side;
//!   - dm-pure connects normally and writes explicitly qualified
//!     `test2.<table>` SQL.
//!
//! Each scenario is timed independently and errors are captured per driver,
//! so one driver's failure never hides the other driver's numbers.
//!
//! Usage:
//!   DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> cargo run --release

use dm_pure::{DmClient, Param};
use dm_rust::prelude::*;
use std::time::{Duration, Instant};

const N: i64 = 20_000;
const CHUNK: i64 = 500;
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

fn rate(n: i64, dt: Duration) -> f64 {
    n as f64 / dt.as_secs_f64()
}

/// Outcome of one timed scenario for one driver.
enum Outcome {
    Ok(Duration, i64),
    Err(String),
}

impl Outcome {
    fn cell(&self) -> String {
        match self {
            Outcome::Ok(dt, n) => format!("{:>9.2?} {:>8.0}/s", dt, rate(*n, *dt)),
            Outcome::Err(e) => format!("ERR: {}", e.chars().take(60).collect::<String>()),
        }
    }
}

fn main() {
    let (host, port) = env_host();
    let (user, pass) = creds();
    let mut code = 0;

    // ---------- setup schemas (same account for everything) ----------
    let admin = match Connection::connect(&ConnectOptions::new(&host, &user, &pass)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot connect: {e}");
            std::process::exit(1);
        }
    };
    for sch in [SCH_RUST, SCH_PURE] {
        let _ = admin.execute(&format!("DROP TABLE {sch}.BENCH"));
        let _ = admin.execute(&format!("DROP SCHEMA {sch} CASCADE"));
        if let Err(e) = admin.execute(&format!("CREATE SCHEMA {sch}")) {
            eprintln!("CREATE SCHEMA {sch}: {e}");
            code = 1;
        }
        if let Err(e) = admin.execute(&format!(
            "CREATE TABLE {sch}.BENCH (id BIGINT, k INT, v VARCHAR(64))"
        )) {
            eprintln!("CREATE TABLE {sch}.BENCH: {e}");
            code = 1;
        }
    }
    println!("schemas ready: {SCH_RUST} (dmrust), {SCH_PURE} (dm-pure)");

    // ---------- connect both drivers ----------
    let t = Instant::now();
    let rc = match Connection::connect(
        &ConnectOptions::new(&host, &user, &pass).current_schema(SCH_RUST),
    ) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("dmrust connect: {e}");
            std::process::exit(1);
        }
    };
    let dtr_conn = t.elapsed();

    let t = Instant::now();
    let mut pc = DmClient::new(&host, port, &user, &pass);
    let dp_conn_res = pc.connect();
    let dp_conn = t.elapsed();
    if let Err(e) = dp_conn_res {
        eprintln!("dm-pure connect: {e}");
        code = 1;
    }
    println!(
        "connect: dmrust {dtr_conn:.1?} (schema={:?})   dm-pure {dp_conn:.1?}",
        rc.schema()
    );

    // ---------- 1. single-row parameterised INSERT ----------
    let d1 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let mut ins = rc
            .prepare("INSERT INTO BENCH VALUES (?, ?, ?)")
            .map_err(|e| e.to_string())?;
        for i in 0..N {
            ins.execute(&[&i, &(i as i32 % 1000), &format!("value-{i}")])
                .map_err(|e| e.to_string())?;
        }
        Ok(Outcome::Ok(t.elapsed(), N))
    })()
    .unwrap_or_else(Outcome::Err);
    let p1 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let sql = format!("INSERT INTO {SCH_PURE}.BENCH VALUES (?, ?, ?)");
        for i in 0..N {
            pc.execute(
                &sql,
                &[
                    Param::Int(i),
                    Param::Int(i % 1000),
                    Param::Str(format!("value-{i}")),
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Outcome::Ok(t.elapsed(), N))
    })()
    .unwrap_or_else(Outcome::Err);
    println!(
        "1. single-row INSERT    dmrust {} | dm-pure {}",
        d1.cell(),
        p1.cell()
    );

    // ---------- 2. batch insert ----------
    let _ = rc.execute("DELETE FROM BENCH");
    let _ = pc.execute(&format!("DELETE FROM {SCH_PURE}.BENCH"), &[]);
    let d2 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let mut ins = rc
            .prepare("INSERT INTO BENCH (id, k, v) VALUES (?, ?, ?)")
            .map_err(|e| e.to_string())?;
        let ids: Vec<i64> = (0..N).collect();
        let ks: Vec<i32> = ids.iter().map(|i| *i as i32 % 1000).collect();
        let vs: Vec<String> = ids.iter().map(|i| format!("value-{i}")).collect();
        let rows: Vec<Vec<&dyn ToSql>> = (0..N as usize)
            .map(|idx| {
                vec![
                    &ids[idx] as &dyn ToSql,
                    &ks[idx] as &dyn ToSql,
                    &vs[idx] as &dyn ToSql,
                ]
            })
            .collect();
        let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
        ins.execute_many(&refs).map_err(|e| e.to_string())?;
        Ok(Outcome::Ok(t.elapsed(), N))
    })()
    .unwrap_or_else(Outcome::Err);
    let p2 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let params: Vec<Vec<Param>> = (0..N)
            .map(|i| {
                vec![
                    Param::Int(i),
                    Param::Int(i % 1000),
                    Param::Str(format!("value-{i}")),
                ]
            })
            .collect();
        pc.executemany(
            &format!("INSERT INTO {SCH_PURE}.BENCH (id, k, v) VALUES (?, ?, ?)"),
            &params,
        )
        .map_err(|e| e.to_string())?;
        Ok(Outcome::Ok(t.elapsed(), N))
    })()
    .unwrap_or_else(Outcome::Err);
    println!(
        "2. batch insert         dmrust {} | dm-pure {}",
        d2.cell(),
        p2.cell()
    );

    // ---------- 3. multi-row VALUES (client-built SQL) ----------
    let _ = rc.execute("DELETE FROM BENCH");
    let _ = pc.execute(&format!("DELETE FROM {SCH_PURE}.BENCH"), &[]);
    let d3 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let mut start = 0i64;
        while start < N {
            let end = (start + CHUNK).min(N);
            let mut sql = String::with_capacity(64 * (end - start) as usize + 64);
            sql.push_str("INSERT INTO BENCH VALUES ");
            for i in start..end {
                if i > start {
                    sql.push_str(", ");
                }
                sql.push_str(&format!("({i}, {}, 'value-{i}')", i % 1000));
            }
            rc.execute(&sql).map_err(|e| e.to_string())?;
            start = end;
        }
        Ok(Outcome::Ok(t.elapsed(), N))
    })()
    .unwrap_or_else(Outcome::Err);
    let p3 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let mut start = 0i64;
        while start < N {
            let end = (start + CHUNK).min(N);
            let mut sql = String::with_capacity(64 * (end - start) as usize + 64);
            sql.push_str(&format!("INSERT INTO {SCH_PURE}.BENCH VALUES "));
            for i in start..end {
                if i > start {
                    sql.push_str(", ");
                }
                sql.push_str(&format!("({i}, {}, 'value-{i}')", i % 1000));
            }
            pc.execute(&sql, &[]).map_err(|e| e.to_string())?;
            start = end;
        }
        Ok(Outcome::Ok(t.elapsed(), N))
    })()
    .unwrap_or_else(Outcome::Err);
    println!(
        "3. multi-row VALUES     dmrust {} | dm-pure {}",
        d3.cell(),
        p3.cell()
    );

    // ---------- repopulate both tables to N rows (fair SELECT test) ----------
    // Scenario 3 may have left the dm-pure table short (its multi-row bug),
    // so refill both tables with a reliable batch insert before timing SELECT.
    {
        let _ = rc.execute("DELETE FROM BENCH");
        if let Ok(mut ins) = rc.prepare("INSERT INTO BENCH (id, k, v) VALUES (?, ?, ?)") {
            let ids: Vec<i64> = (0..N).collect();
            let ks: Vec<i32> = ids.iter().map(|i| *i as i32 % 1000).collect();
            let vs: Vec<String> = ids.iter().map(|i| format!("value-{i}")).collect();
            let rows: Vec<Vec<&dyn ToSql>> = (0..N as usize)
                .map(|idx| {
                    vec![
                        &ids[idx] as &dyn ToSql,
                        &ks[idx] as &dyn ToSql,
                        &vs[idx] as &dyn ToSql,
                    ]
                })
                .collect();
            let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
            let _ = ins.execute_many(&refs);
        }
        let _ = pc.execute(&format!("DELETE FROM {SCH_PURE}.BENCH"), &[]);
        let params: Vec<Vec<Param>> = (0..N)
            .map(|i| {
                vec![
                    Param::Int(i),
                    Param::Int(i % 1000),
                    Param::Str(format!("value-{i}")),
                ]
            })
            .collect();
        let _ = pc.executemany(
            &format!("INSERT INTO {SCH_PURE}.BENCH (id, k, v) VALUES (?, ?, ?)"),
            &params,
        );
    }

    // ---------- 4. SELECT 20k rows ----------
    let d4 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let mut sel = rc
            .prepare("SELECT id, k, v FROM BENCH ORDER BY id")
            .map_err(|e| e.to_string())?;
        let mut cur = sel.query(&[]).map_err(|e| e.to_string())?;
        let mut rows = 0u64;
        let mut sum = 0i64;
        while let Some(row) = cur.fetch().map_err(|e| e.to_string())? {
            sum += row.get::<i64>(0).map_err(|e| e.to_string())?;
            rows += 1;
        }
        println!("   (dmrust SELECT checksum={sum}, rows={rows})");
        Ok(Outcome::Ok(t.elapsed(), rows as i64))
    })()
    .unwrap_or_else(Outcome::Err);
    let p4 = (|| -> std::result::Result<Outcome, String> {
        let t = Instant::now();
        let r = pc
            .execute(
                &format!("SELECT id, k, v FROM {SCH_PURE}.BENCH ORDER BY id"),
                &[],
            )
            .map_err(|e| e.to_string())?;
        let rows = r.rows().map(|r| r.len()).unwrap_or(0);
        let mut sum = 0i64;
        if let Some(rs) = r.rows() {
            for row in rs {
                if let Some(dm_pure::result::Value::BigInt(v)) = row.first() {
                    sum += v;
                }
            }
        }
        println!("   (dm-pure SELECT checksum={sum}, rows={rows})");
        Ok(Outcome::Ok(t.elapsed(), rows as i64))
    })()
    .unwrap_or_else(Outcome::Err);
    println!(
        "4. SELECT 20k rows      dmrust {} | dm-pure {}",
        d4.cell(),
        p4.cell()
    );

    // ---------- cross-schema isolation check ----------
    let n1 = rc
        .query_all("SELECT COUNT(*) FROM BENCH", &[])
        .ok()
        .and_then(|r| r.first().and_then(|row| row.get::<i64>(0).ok()))
        .unwrap_or(-1);
    let n2 = pc
        .execute(&format!("SELECT COUNT(*) FROM {SCH_RUST}.BENCH"), &[])
        .ok()
        .and_then(|r| r.rows().map(|rows| rows[0][0].as_i64().unwrap_or(-1)));
    println!("isolation: test1.BENCH rows via dmrust = {n1}; test1 seen from dm-pure = {n2:?}");

    // ---------- cleanup ----------
    for sch in [SCH_RUST, SCH_PURE] {
        let _ = admin.execute(&format!("DROP TABLE {sch}.BENCH"));
        let _ = admin.execute(&format!("DROP SCHEMA {sch} CASCADE"));
    }
    pc.close();
    if code == 0 {
        println!("comparison finished OK");
    }
    std::process::exit(code);
}
