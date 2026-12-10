//! Encoding/lob probe: batch (executemany) write of a wide row mirroring
//! complex_bench's types scenario, then per-column read-back diagnostics.

use dm_pure::{result::DmDate, result::DmDateTime, result::DmTime, DmClient, Param};

fn row_clob(i: i64) -> String {
    format!("复杂CLOB内容-{i}🚀").repeat(500)
}
fn row_blob(i: i64) -> Vec<u8> {
    (0..9000usize)
        .map(|k| ((k + i as usize) % 251) as u8)
        .collect()
}
const SRC: &str = "达梦复杂场景测试：简、繁、𠀀扩展、，。；！【】全角１２３";

fn main() {
    let host = std::env::var("DM_HOST").unwrap_or_else(|_| "127.0.0.1:5236".into());
    let (h, p) = match host.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(5236)),
        None => (host, 5236),
    };
    let user = std::env::var("DM_USER").unwrap_or_else(|_| "SYSDBA".into());
    let pass = std::env::var("DM_PASS").unwrap_or_else(|_| "x".into());

    let mut pc = DmClient::new(&h, p, &user, &pass);
    pc.connect().expect("connect");
    let _ = pc.execute("DROP TABLE test2.ENC_PROBE", &[]);
    pc.execute(
        "CREATE TABLE test2.ENC_PROBE (id BIGINT, chinese VARCHAR(200), clob CLOB, blob BLOB, \
         dec DECIMAL(30,10), d DOUBLE, dt DATE, ts TIMESTAMP)",
        &[],
    )
    .expect("create");

    let params: Vec<Vec<Param>> = (0..3i64)
        .map(|i| {
            vec![
                Param::Int(i),
                Param::Str(SRC.to_string()),
                Param::Str(row_clob(i)),
                Param::Bytes(row_blob(i)),
                Param::Str(format!("{i}.1234567890")),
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
        "INSERT INTO test2.ENC_PROBE VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &params,
    )
    .expect("executemany");

    // single-row execute with the same lob payloads (workaround candidate)
    pc.execute(
        "INSERT INTO test2.ENC_PROBE VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            Param::Int(99),
            Param::Str(SRC.to_string()),
            Param::Str(row_clob(99)),
            Param::Bytes(row_blob(99)),
            Param::Str("99.1234567890".to_string()),
            Param::Float(49.5),
            Param::Date(DmDate::new(2026, 3, 14)),
            Param::DateTime(DmDateTime::new(
                DmDate::new(2026, 3, 14),
                DmTime::new(9, 26, 53, 0),
            )),
        ],
    )
    .expect("single-row insert");

    let r = pc
        .execute(
            "SELECT id, chinese, clob, blob, dec, d, dt, ts FROM test2.ENC_PROBE",
            &[],
        )
        .expect("select");
    if let Some(rows) = r.rows() {
        for (ri, row) in rows.iter().enumerate() {
            println!("row {ri}:");
            for (ci, v) in row.iter().enumerate() {
                let desc = match v {
                    dm_pure::result::Value::Null => "Null".to_string(),
                    dm_pure::result::Value::BigInt(x) => format!("BigInt({x})"),
                    dm_pure::result::Value::Double(x) => format!("Double({x})"),
                    dm_pure::result::Value::Decimal(x) => format!("Decimal({x})"),
                    dm_pure::result::Value::Str(x) => {
                        if ci == 1 {
                            format!("Str(len={}, match={})", x.chars().count(), x == SRC)
                        } else {
                            format!("Str(len={})", x.chars().count())
                        }
                    }
                    dm_pure::result::Value::Bytes(x) => format!("Bytes(len={})", x.len()),
                    dm_pure::result::Value::Date(x) => format!("Date({:?})", x),
                    dm_pure::result::Value::Time(x) => format!("Time({:?})", x),
                    other => format!("{other:?}"),
                };
                println!("  col {ci}: {desc}");
            }
        }
    }
    let _ = pc.execute("DROP TABLE test2.ENC_PROBE", &[]);
    pc.close();
}
