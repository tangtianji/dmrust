//! End-to-end demo of the dmrust driver against a live DM server.
//!
//! Usage:
//!   DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> cargo run --example demo

use chrono::{NaiveDate, NaiveDateTime};
use dm_rust::prelude::*;

fn main() -> Result<()> {
    let host = std::env::var("DM_HOST").expect("DM_HOST not set (e.g. DM_HOST=<host>:5236)");
    let user = std::env::var("DM_USER").expect("DM_USER not set (login user)");
    let pass = std::env::var("DM_PASS").expect("DM_PASS not set (login password)");

    println!("connecting to {host} as {user} ...");
    let opts = ConnectOptions::new(&host, &user, &pass)
        .application_name("dmrust-demo")
        .login_timeout(std::time::Duration::from_secs(10));
    let mut conn = Connection::connect(&opts)?;
    println!(
        "connected: charset={}, server={}",
        conn.charset_name(),
        conn.server_version()
    );

    // ---- DDL ----
    conn.execute("DROP TABLE IF EXISTS DM_RUST_DEMO")?;
    conn.execute(
        "CREATE TABLE DM_RUST_DEMO (
            id INT PRIMARY KEY,
            name VARCHAR(100),
            amount DECIMAL(18,2),
            ratio DOUBLE,
            big_val BIGINT,
            active BIT,
            created DATE,
            updated TIMESTAMP,
            payload CLOB,
            raw BLOB
        )",
    )?;
    println!("table created");

    // ---- parameterised insert, reusing one prepared statement ----
    let big_text = "达梦数据库 dmrust 高性能测试. ".repeat(400); // > 4 KiB → stream path
    let blob_data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    {
        let mut ins = conn.prepare(
            "INSERT INTO DM_RUST_DEMO (id, name, amount, ratio, big_val, active, created, updated, payload, raw)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        for id in 1..=5i32 {
            ins.execute(&[
                &id,
                &format!("row-{id}"),
                &format!("{}.{}", id * 100, id).parse::<Decimal>().unwrap(),
                &(id as f64 * 1.5),
                &(i64::MAX / (id as i64 + 1)),
                &(id % 2 == 0),
                &NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
                &NaiveDateTime::parse_from_str(
                    "2026-12-10 12:34:56.123456789",
                    "%Y-%m-%d %H:%M:%S%.f",
                )
                .unwrap(),
                &big_text,
                &blob_data,
            ])?;
        }
        // NULL handling
        ins.execute(&[
            &100,
            &Option::<String>::None,
            &Option::<Decimal>::None,
            &Option::<f64>::None,
            &Option::<i64>::None,
            &Option::<bool>::None,
            &Option::<NaiveDate>::None,
            &Option::<NaiveDateTime>::None,
            &Option::<String>::None,
            &Option::<Vec<u8>>::None,
        ])?;
    }
    println!("inserted 6 rows (incl. one all-NULL row)");

    // ---- query with array fetch ----
    {
        let mut sel = conn.prepare(
            "SELECT id, name, amount, ratio, big_val, active, created, updated
             FROM DM_RUST_DEMO WHERE id <= ? ORDER BY id",
        )?;
        let mut cur = sel.query(&[&50])?;
        println!(
            "{:<6} {:<10} {:<12} {:<8} {:<22} {:<6} {:<12} updated",
            "id", "name", "amount", "ratio", "big_val", "active", "created"
        );
        while let Some(row) = cur.fetch()? {
            let id: i32 = row.get(0)?;
            let name: Option<String> = row.try_get(1)?;
            let amount: Option<Decimal> = row.try_get(2)?;
            let ratio: Option<f64> = row.try_get(3)?;
            let big: Option<i64> = row.try_get(4)?;
            let active: Option<bool> = row.try_get(5)?;
            let created: Option<NaiveDate> = row.try_get(6)?;
            let updated: Option<NaiveDateTime> = row.try_get(7)?;
            println!(
                "{id:<6} {:<10} {:<12} {:<8} {:<22} {:<6} {:<12} {}",
                name.unwrap_or_else(|| "NULL".into()),
                amount
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| "NULL".into()),
                ratio
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "NULL".into()),
                big.map(|v| v.to_string()).unwrap_or_else(|| "NULL".into()),
                active
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "NULL".into()),
                created
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| "NULL".into()),
                updated
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "NULL".into()),
            );
        }
    }

    // ---- LOB round-trip ----
    {
        let rows = conn.query_all("SELECT payload, raw FROM DM_RUST_DEMO WHERE id = 1", &[])?;
        if let Some(row) = rows.first() {
            let payload: String = row.get(0)?;
            let raw: Vec<u8> = row.get(1)?;
            println!(
                "LOB round-trip: payload chars={}, payload ok={}, blob bytes={}, blob ok={}",
                payload.chars().count(),
                payload == big_text,
                raw.len(),
                raw == blob_data
            );
        }
    }

    // ---- executemany ----
    {
        let mut ins2 = conn.prepare("INSERT INTO DM_RUST_DEMO (id, name) VALUES (?, ?)")?;
        let ids: Vec<i32> = (200..220).collect();
        let names: Vec<String> = ids.iter().map(|i| format!("batch-{i}")).collect();
        let batch: Vec<Vec<&dyn dm_rust::ToSql>> = (0..ids.len())
            .map(|k| {
                vec![
                    &ids[k] as &dyn dm_rust::ToSql,
                    &names[k] as &dyn dm_rust::ToSql,
                ]
            })
            .collect();
        let refs: Vec<&[&dyn dm_rust::ToSql]> = batch.iter().map(|v| v.as_slice()).collect();
        let done = ins2.execute_many(&refs)?;
        println!("executemany: {done} rows inserted");
    }
    conn.commit()?;

    // ---- transaction: rollback ----
    conn.set_autocommit(false)?;
    conn.execute("INSERT INTO DM_RUST_DEMO (id, name) VALUES (999, 'ghost')")?;
    conn.rollback()?;
    let n = conn
        .query_all("SELECT id FROM DM_RUST_DEMO WHERE id = 999", &[])?
        .len();
    println!("rollback test: ghost rows after rollback = {n} (expect 0)");

    // ---- cleanup ----
    conn.execute("DROP TABLE DM_RUST_DEMO")?;
    println!("demo finished OK");
    Ok(())
}
