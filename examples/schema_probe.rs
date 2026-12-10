//! Schema qualification demo: the driver prefixes unqualified table
//! references with the configured schema (client-side SQL rewrite).
use dm_rust::prelude::*;
use dm_rust::qualify::qualify_sql;

fn main() -> Result<()> {
    let host = std::env::var("DM_HOST").expect("DM_HOST not set (e.g. DM_HOST=<host>:5236)");
    let user = std::env::var("DM_USER").expect("DM_USER not set (login user)");
    let pass = std::env::var("DM_PASS").expect("DM_PASS not set (login password)");
    let sch = "DM_RUST_SCH_TEST";

    // ---- pure rewriter preview (no server needed) ----
    println!("== SQL rewrite preview ==");
    for sql in [
        "SELECT * FROM T1 WHERE id = 1",
        "INSERT INTO T1 VALUES (2, 'x')",
        "UPDATE T1 SET v = 'y' WHERE id = 2",
        "DELETE FROM T1",
        "SELECT * FROM T1 a JOIN T2 b ON a.id = b.id",
        "SELECT * FROM OTHER_SCH.T1",
        "WITH c AS (SELECT 1) SELECT * FROM c",
    ] {
        println!("  {:<55} -> {}", sql, qualify_sql(sch, sql));
    }

    // ---- setup: create schema + table as SYSDBA ----
    {
        let conn = Connection::connect(&ConnectOptions::new(&host, &user, &pass))?;
        let _ = conn.execute(&format!("DROP TABLE {sch}.T1"));
        let _ = conn.execute(&format!("DROP SCHEMA {sch} CASCADE"));
        conn.execute(&format!("CREATE SCHEMA {sch}"))?;
        conn.execute(&format!("CREATE TABLE {sch}.T1 (id INT, v VARCHAR(20))"))?;
        conn.execute(&format!("INSERT INTO {sch}.T1 VALUES (1, 'in-schema')"))?;
        println!("\nsetup ok: schema {sch} with table T1");
    }

    // ---- connect with current_schema: unqualified SQL is rewritten ----
    {
        let opts = ConnectOptions::new(&host, &user, &pass).current_schema(sch);
        let conn = Connection::connect(&opts)?;
        println!("connected, qualification schema = {:?}", conn.schema());
        // unqualified names resolve against the schema:
        let rows = conn.query_all("SELECT id, v FROM T1", &[])?;
        println!("unqualified SELECT  -> {} row(s)", rows.len());
        conn.execute("INSERT INTO T1 VALUES (2, 'inserted')")?;
        let n = conn.query_all("SELECT COUNT(*) FROM T1", &[])?[0].get::<i64>(0)?;
        println!("unqualified INSERT  -> table now has {n} row(s)");
        // session schema is untouched by the driver:
        println!(
            "server session schema = {:?} (unchanged)",
            conn.session_schema()
        );
    }

    // ---- runtime switch via set_schema ----
    {
        let mut conn = Connection::connect(&ConnectOptions::new(&host, &user, &pass))?;
        conn.set_schema(Some(sch));
        let rows = conn.query_all("SELECT id FROM T1", &[])?;
        println!("set_schema(Some)    -> {} row(s)", rows.len());
        conn.set_schema(Option::<&str>::None);
        match conn.query_all("SELECT id FROM T1", &[]) {
            Ok(_) => println!("set_schema(None)   -> unexpectedly succeeded"),
            Err(e) => println!("set_schema(None)   -> fails as expected: {e}"),
        }
    }

    // ---- cleanup ----
    {
        let conn = Connection::connect(&ConnectOptions::new(&host, &user, &pass))?;
        let _ = conn.execute(&format!("DROP TABLE {sch}.T1"));
        let _ = conn.execute(&format!("DROP SCHEMA {sch} CASCADE"));
        println!("cleanup done");
    }
    Ok(())
}
