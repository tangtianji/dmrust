//! Batch-insert optimization probe.
//!
//! Measures `execute_many` on the bench-compare workload (id BIGINT, k INT,
//! v VARCHAR) and sweeps the number of rows per `execute_many` call (i.e. the
//! effective `DSQL_ATTR_PARAMSET_SIZE`), to find where the time goes and
//! whether chunking beats one giant array exec.
//!
//! Set DM_RUST_TIMING=1 to see the per-call client-bind vs dpi_exec split.
//!
//! Usage:
//!   DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> \
//!     cargo run --release --example batch_probe

use std::time::{Duration, Instant};

use dm_rust::prelude::*;

const N: usize = 20_000;

fn main() -> Result<()> {
    let host = std::env::var("DM_HOST").expect("DM_HOST not set (e.g. DM_HOST=<host>:5236)");
    let user = std::env::var("DM_USER").expect("DM_USER not set (login user)");
    let pass = std::env::var("DM_PASS").expect("DM_PASS not set (login password)");

    let conn = Connection::connect(&ConnectOptions::new(&host, &user, &pass))?;
    conn.execute("DROP TABLE IF EXISTS DM_BATCH_PROBE")?;
    conn.execute("CREATE TABLE DM_BATCH_PROBE (id BIGINT, k INT, v VARCHAR(64))")?;

    // Build all row data once, outside any timed region (mirrors bench.rs /
    // bench-compare: caller-side construction is not part of the measurement).
    let ids: Vec<i64> = (0..N as i64).collect();
    let ks: Vec<i32> = ids.iter().map(|i| *i as i32 % 1000).collect();
    let vs: Vec<String> = ids.iter().map(|i| format!("value-{i}")).collect();
    let rows: Vec<Vec<&dyn ToSql>> = (0..N)
        .map(|idx| {
            vec![
                &ids[idx] as &dyn ToSql,
                &ks[idx] as &dyn ToSql,
                &vs[idx] as &dyn ToSql,
            ]
        })
        .collect();
    let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();

    let single_only = std::env::var_os("DM_PROBE_SINGLE_ONLY").is_some();
    if !single_only {
        let mut ins = conn.prepare("INSERT INTO DM_BATCH_PROBE (id, k, v) VALUES (?, ?, ?)")?;
        println!("chunk sweep (N={N} rows, best of 2 reps; bind/exec split via DM_RUST_TIMING=1)");
        println!(
            "{:>8} {:>12} {:>12} {:>12}",
            "chunk", "rep1", "rep2", "best"
        );
        for chunk in [500usize, 1_000, 2_000, 5_000, 10_000, 20_000] {
            let mut rates = [0f64; 2];
            for rate in rates.iter_mut() {
                conn.execute("DELETE FROM DM_BATCH_PROBE")?;
                let t = Instant::now();
                let mut done = 0u64;
                let mut start = 0usize;
                while start < refs.len() {
                    let end = (start + chunk).min(refs.len());
                    done += ins.execute_many(&refs[start..end])?;
                    start = end;
                }
                let dt = t.elapsed();
                assert_eq!(done as usize, N);
                *rate = N as f64 / dt.as_secs_f64();
            }
            let best = rates.iter().cloned().fold(f64::MIN, f64::max);
            println!(
                "{:>8} {:>10.0}/s {:>10.0}/s {:>10.0}/s",
                chunk, rates[0], rates[1], best
            );
        }
    }

    // single whole-table exec, timed like the bench (one call per statement)
    {
        let mut runs = [0f64; 3];
        for (k, r) in runs.iter_mut().enumerate() {
            let mut ins2 =
                conn.prepare("INSERT INTO DM_BATCH_PROBE (id, k, v) VALUES (?, ?, ?)")?;
            conn.execute("DELETE FROM DM_BATCH_PROBE")?;
            let t = Instant::now();
            let done = ins2.execute_many(&refs)?;
            let dt: Duration = t.elapsed();
            assert_eq!(done as usize, N);
            *r = N as f64 / dt.as_secs_f64();
            println!("single 20k exec run{}: {:.2?} {:>8.0}/s", k + 1, dt, *r);
        }
        let best = runs.iter().cloned().fold(f64::MIN, f64::max);
        println!("single 20k exec BEST: {:>8.0}/s", best);
    }

    conn.execute("DROP TABLE DM_BATCH_PROBE")?;
    println!("probe finished OK");
    Ok(())
}
