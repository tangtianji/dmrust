//! Throughput benchmark for dmrust against a live DM server.
//!
//! Usage:
//!   DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> cargo run --release --example bench
//!
//! Measures:
//!   1. single-row INSERT via a reused prepared statement (autocommit on)
//!   2. single-row INSERT with autocommit off + periodic commit
//!   3. multi-row VALUES INSERT (500 rows per statement)
//!   4. executemany via execute_many
//!   5. sequential SELECT of N rows (array fetch)
//!   6. SELECT with full typed extraction per row

use dm_rust::prelude::*;
use std::time::Instant;

const N: i64 = 20_000;

fn main() -> Result<()> {
    let host = std::env::var("DM_HOST").expect("DM_HOST not set (e.g. DM_HOST=<host>:5236)");
    let user = std::env::var("DM_USER").expect("DM_USER not set (login user)");
    let pass = std::env::var("DM_PASS").expect("DM_PASS not set (login password)");

    let mut conn = Connection::connect(&ConnectOptions::new(&host, &user, &pass))?;
    conn.execute("DROP TABLE IF EXISTS DM_RUST_BENCH")?;
    conn.execute(
        "CREATE TABLE DM_RUST_BENCH (
            id BIGINT, k INT, v VARCHAR(64), f DOUBLE, d DECIMAL(20,4), ts TIMESTAMP
        )",
    )?;

    let bench_ts = chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();

    // 1. single-row inserts, statement reused, autocommit ON (server default)
    let t = Instant::now();
    {
        let mut ins = conn.prepare("INSERT INTO DM_RUST_BENCH VALUES (?, ?, ?, ?, ?, ?)")?;
        for i in 0..N {
            ins.execute(&[
                &i,
                &(i as i32 % 1000),
                &format!("value-{i}"),
                &(i as f64 * 0.5),
                &format!("{}.1234", i).parse::<Decimal>().unwrap(),
                &bench_ts,
            ])?;
        }
    }
    let dt = t.elapsed();
    println!(
        "1. single-row prepared INSERT (autocommit on)  : {N} rows in {:>8.2?} ({:>8.0} rows/s)",
        dt,
        N as f64 / dt.as_secs_f64()
    );

    // 2. single-row inserts, autocommit OFF + commit every 1000 rows
    conn.execute("DELETE FROM DM_RUST_BENCH")?;
    conn.set_autocommit(false)?;
    let t = Instant::now();
    {
        let mut ins = conn.prepare("INSERT INTO DM_RUST_BENCH VALUES (?, ?, ?, ?, ?, ?)")?;
        for i in 0..N {
            ins.execute(&[
                &i,
                &(i as i32 % 1000),
                &format!("value-{i}"),
                &(i as f64 * 0.5),
                &format!("{}.1234", i).parse::<Decimal>().unwrap(),
                &bench_ts,
            ])?;
            if i % 1000 == 999 {
                conn.commit()?;
            }
        }
        conn.commit()?;
    }
    conn.set_autocommit(true)?;
    let dt = t.elapsed();
    println!(
        "2. single-row INSERT (autocommit off, batched) : {N} rows in {:>8.2?} ({:>8.0} rows/s)",
        dt,
        N as f64 / dt.as_secs_f64()
    );

    // 3. multi-row VALUES (500 rows per statement)
    conn.execute("DELETE FROM DM_RUST_BENCH")?;
    const CHUNK: i64 = 500;
    let t = Instant::now();
    {
        let mut start = 0i64;
        while start < N {
            let end = (start + CHUNK).min(N);
            let mut sql = String::with_capacity(96 * (end - start) as usize + 128);
            sql.push_str("INSERT INTO DM_RUST_BENCH VALUES ");
            for i in start..end {
                if i > start {
                    sql.push_str(", ");
                }
                sql.push_str(&format!(
                    "({i}, {}, 'value-{i}', {}, '{}.1234', '2026-01-01 00:00:00')",
                    i % 1000,
                    (i as f64 * 0.5),
                    i
                ));
            }
            conn.execute(&sql)?;
            start = end;
        }
    }
    let dt = t.elapsed();
    println!(
        "3. multi-row VALUES INSERT (500/stmt)          : {N} rows in {:>8.2?} ({:>8.0} rows/s)",
        dt,
        N as f64 / dt.as_secs_f64()
    );

    // 4. execute_many
    conn.execute("DELETE FROM DM_RUST_BENCH")?;
    {
        let mut ins = conn.prepare("INSERT INTO DM_RUST_BENCH (id, k, v) VALUES (?, ?, ?)")?;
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
        let t = Instant::now();
        ins.execute_many(&refs)?;
        let dt = t.elapsed();
        println!(
            "4. execute_many INSERT                        : {N} rows in {:>8.2?} ({:>8.0} rows/s)",
            dt,
            N as f64 / dt.as_secs_f64()
        );
    }

    // repopulate the full table for the read sections
    conn.execute("DELETE FROM DM_RUST_BENCH")?;
    {
        let mut start = 0i64;
        while start < N {
            let end = (start + CHUNK).min(N);
            let mut sql = String::with_capacity(96 * (end - start) as usize + 128);
            sql.push_str("INSERT INTO DM_RUST_BENCH VALUES ");
            for i in start..end {
                if i > start {
                    sql.push_str(", ");
                }
                sql.push_str(&format!(
                    "({i}, {}, 'value-{i}', {}, '{}.1234', '2026-01-01 00:00:00')",
                    i % 1000,
                    (i as f64 * 0.5),
                    i
                ));
            }
            conn.execute(&sql)?;
            start = end;
        }
    }

    // 5. sequential SELECT (fetch throughput)
    {
        let t = Instant::now();
        let mut stmt = conn.prepare("SELECT id, k, v, f, d, ts FROM DM_RUST_BENCH ORDER BY id")?;
        let mut cur = stmt.query(&[])?;
        let mut rows = 0u64;
        let mut sum = 0i64;
        while let Some(row) = cur.fetch()? {
            sum += row.get::<i64>(0)?;
            rows += 1;
        }
        let dt = t.elapsed();
        println!(
            "5. SELECT fetch (typed id extraction)       : {rows} rows in {:>8.2?} ({:>8.0} rows/s), checksum={sum}",
            dt,
            rows as f64 / dt.as_secs_f64()
        );
    }

    // 6. SELECT with full typed extraction
    {
        let t = Instant::now();
        let rows = conn.query_all(
            "SELECT id, k, v, f, d, ts FROM DM_RUST_BENCH ORDER BY id",
            &[],
        )?;
        let mut sum = 0f64;
        for r in &rows {
            sum += r.get::<f64>(3)?;
            let _s: String = r.get(2)?;
            let _d: Decimal = r.get(4)?;
            let _t: chrono::NaiveDateTime = r.get(5)?;
        }
        let dt = t.elapsed();
        println!(
            "6. SELECT full decode (6 columns)           : {} rows in {:>8.2?} ({:>8.0} rows/s), fsum={sum:.0}",
            rows.len(),
            dt,
            rows.len() as f64 / dt.as_secs_f64()
        );
    }

    conn.execute("DROP TABLE DM_RUST_BENCH")?;
    println!("bench finished OK");
    Ok(())
}
