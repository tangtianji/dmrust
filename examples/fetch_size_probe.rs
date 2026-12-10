//! Measure dmrust SELECT throughput vs fetch page size (array size).
//! Confirms how many server round-trips the array-fetch page size costs.
//!
//! Usage: DM_HOST=... DM_USER=... DM_PASS=... cargo run --release --example fetch_size_probe

use dm_rust::prelude::*;
use std::time::Instant;

const N: i64 = 20_000;

fn main() -> Result<()> {
    let host = std::env::var("DM_HOST").expect("DM_HOST not set (e.g. DM_HOST=<host>:5236)");
    let user = std::env::var("DM_USER").expect("DM_USER not set (login user)");
    let pass = std::env::var("DM_PASS").expect("DM_PASS not set (login password)");
    let conn = Connection::connect(&ConnectOptions::new(&host, &user, &pass))?;

    let t = "DM_FETCH_PROBE";
    conn.execute(&format!("DROP TABLE IF EXISTS {t}"))?;
    conn.execute(&format!(
        "CREATE TABLE {t} (id BIGINT, k INT, v VARCHAR(64))"
    ))?;
    // populate via batch
    {
        let mut ins = conn.prepare(&format!("INSERT INTO {t} VALUES (?, ?, ?)"))?;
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
        ins.execute_many(&refs)?;
    }

    println!("table populated with {N} rows; SELECT throughput by fetch page size:");
    for asize in [1usize, 10, 50, 100, 250, 500, 1000, 2000, 5000, 20000] {
        let mut best = f64::MAX;
        let mut best_sum = 0i64;
        // 3 reps, take the best
        for _ in 0..3 {
            let t0 = Instant::now();
            let mut sel = conn.prepare(&format!("SELECT id, k, v FROM {t} ORDER BY id"))?;
            let mut cur = sel.query_with_array_size(&[], asize)?;
            let mut rows = 0u64;
            let mut sum = 0i64;
            while let Some(row) = cur.fetch()? {
                sum += row.get::<i64>(0)?;
                rows += 1;
            }
            let dt = t0.elapsed().as_secs_f64();
            best_sum = sum;
            if dt < best {
                best = dt;
            }
            let _ = rows;
        }
        println!(
            "  Row API      array_size={:>6}  best {:>8.2?}  {:>9.0} rows/s  (sum={best_sum})",
            asize,
            best,
            N as f64 / best
        );
    }

    // ---- borrowed fast path (fetch_page + col_i64, zero per-row alloc) ----
    println!("\nborrowed fast path (fetch_page + col_i64):");
    for asize in [100usize, 500, 1000, 5000] {
        let mut best = f64::MAX;
        let mut best_sum = 0i64;
        for _ in 0..3 {
            let t0 = Instant::now();
            let mut sel = conn.prepare(&format!("SELECT id, k, v FROM {t} ORDER BY id"))?;
            let mut cur = sel.query_with_array_size(&[], asize)?;
            let mut sum = 0i64;
            loop {
                let n = cur.fetch_page()?;
                if n == 0 {
                    break;
                }
                for r in 0..n {
                    sum += cur.col_i64(0, r)?.unwrap_or(0);
                }
            }
            let dt = t0.elapsed().as_secs_f64();
            best_sum = sum;
            if dt < best {
                best = dt;
            }
        }
        println!(
            "  borrowed     array_size={:>6}  best {:>8.2?}  {:>9.0} rows/s  (sum={best_sum})",
            asize,
            best,
            N as f64 / best
        );
    }

    conn.execute(&format!("DROP TABLE {t}"))?;
    Ok(())
}
