#!/usr/bin/env python3
"""Complex-scenario throughput benchmark: dmPython baseline.

Mirrors bench-compare/src/bin/complex_bench.rs scenario-for-scenario
(same data shape, same checksum formula) so the three drivers are comparable.
Schema isolation: dedicated schema `test3`, all SQL explicitly qualified.

Machine-readable output (one line per measurement):
  RESULT driver=dmpython scenario=<s> rows=<n> ms=<t> rate=<rows/s> [err=<msg>]

Usage:
  DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> \
    python3 tools/complex_bench_dmPython.py
"""
import os
import sys
import time

import dmPython

N = 20000
NT = 2000
POOL_THREADS = 4
POOL_PER = 5000
SCH = "test3"

DDL = [
    "CREATE TABLE {s}.CX_A (id BIGINT, k INT, v VARCHAR(64), d DOUBLE)",
    "CREATE TABLE {s}.CX_B (dept INT, dname VARCHAR(32))",
    "CREATE TABLE {s}.CX_L (id BIGINT, k INT, v VARCHAR(64), d DOUBLE)",
    "CREATE TABLE {s}.CX_TX (id BIGINT, v VARCHAR(64))",
    "CREATE TABLE {s}.CX_T (id BIGINT, chinese VARCHAR(200), "
    "dec DECIMAL(30,10), d DOUBLE, dt DATE, ts TIMESTAMP)",
]


def row_v(i):
    return "row-%d-中文" % i


def row_dec(i):
    return "%d.1234567890" % i


ROW_CHINESE = "达梦复杂场景测试：简、繁、𠀀扩展、，。；！【】全角１２３"


def emit(scenario, rows, seconds, err=None):
    ms = seconds * 1000.0
    if err:
        print("RESULT driver=dmpython scenario=%s rows=%d ms=%.2f rate=0 err=%s"
              % (scenario, rows, ms, err))
    else:
        rate = rows / seconds if seconds > 0 else 0.0
        print("RESULT driver=dmpython scenario=%s rows=%d ms=%.2f rate=%.0f"
              % (scenario, rows, ms, rate))
        print("  dmpython %-14s %6d rows in %9.2f ms  (%9.0f rows/s)"
              % (scenario, rows, ms, rate))


def as_f64(v):
    try:
        return float(v)
    except (TypeError, ValueError):
        try:
            return float(str(v))
        except (TypeError, ValueError):
            return 0.0


def env(name):
    v = os.environ.get(name)
    if not v:
        raise SystemExit("error: %s is not set (e.g. export %s=...)" % (name, name))
    return v


def setup(conn):
    cur = conn.cursor()
    try:
        cur.execute("DROP SCHEMA %s CASCADE" % SCH)
    except Exception:
        pass
    cur.execute("CREATE SCHEMA %s" % SCH)
    for ddl in DDL:
        cur.execute(ddl.format(s=SCH))
    ids = list(range(N))
    cur.executemany(
        "INSERT INTO %s.CX_A VALUES (?, ?, ?, ?)" % SCH,
        [(i, i % 997, row_v(i), i * 0.5) for i in ids],
    )
    conn.commit()
    cur.executemany(
        "INSERT INTO %s.CX_B VALUES (?, ?)" % SCH,
        [(1, "研发"), (2, "市场"), (3, "财务")],
    )
    conn.commit()


def main():
    host_full = env("DM_HOST")
    user = env("DM_USER")
    pwd = env("DM_PASS")
    host_only, _, port = host_full.partition(":")
    conn = dmPython.connect(user, pwd, host_only, int(port or 5236))
    setup(conn)
    q = lambda sql: sql.replace("CX_", "%s.CX_" % SCH)  # qualify table refs

    # 1. join
    t0 = time.time()
    cur = conn.cursor()
    cur.execute(q("SELECT a.id, b.dname FROM CX_A a JOIN CX_B b ON (a.k % 3) + 1 = b.dept ORDER BY a.id"))
    rows = cur.fetchall()
    emit("join", N, time.time() - t0)
    assert len(rows) == N

    # 2. aggregate
    t0 = time.time()
    cur.execute(q("SELECT k % 100 g, SUM(d) s, AVG(d) a, MIN(d) mn, MAX(d) mx, COUNT(*) c "
                  "FROM CX_A GROUP BY k % 100 HAVING COUNT(*) > 10 ORDER BY g"))
    g = cur.fetchall()
    emit("aggregate", N, time.time() - t0)
    assert g

    # 3. subqueries
    t0 = time.time()
    cur.execute(q("SELECT id FROM CX_A WHERE id IN (SELECT id FROM CX_A WHERE id >= 19990) ORDER BY id"))
    s1 = cur.fetchall()
    cur.execute(q("SELECT COUNT(*) FROM CX_A x WHERE EXISTS (SELECT 1 FROM CX_B y WHERE y.dept = (x.k % 3) + 1)"))
    s2 = cur.fetchall()
    cur.execute(q("SELECT id, (SELECT COUNT(*) FROM CX_B y WHERE y.dept = (x.k % 3) + 1) c "
                  "FROM CX_A x WHERE id < 100 ORDER BY id"))
    s3 = cur.fetchall()
    emit("subquery", N, time.time() - t0)
    assert len(s1) == 10 and len(s3) == 100

    # 4. pagination
    t0 = time.time()
    seen = 0
    off = 0
    while True:
        cur.execute(q("SELECT id FROM CX_A ORDER BY id LIMIT 50 OFFSET %d" % off))
        page = cur.fetchall()
        seen += len(page)
        if len(page) < 50:
            break
        off += 50
    emit("pagination", seen, time.time() - t0)
    assert seen == N

    # 5. mixed transactions (10 commit + 1 rollback)
    t0 = time.time()
    conn.autoCommit = False
    for txn in range(10):
        cur.executemany(q("INSERT INTO CX_TX VALUES (?, ?)"),
                        [(txn * 100 + j, row_v(j)) for j in range(100)])
        cur.execute(q("UPDATE CX_TX SET v = 'upd' WHERE id < 1000"))
        cur.execute(q("SELECT COUNT(*) FROM CX_TX"))
        cur.fetchall()
        conn.commit()
    cur.executemany(q("INSERT INTO CX_TX VALUES (?, ?)"),
                    [(9000 + j, row_v(j)) for j in range(100)])
    conn.rollback()
    conn.autoCommit = True
    emit("txn_mixed", 1000, time.time() - t0)

    # 6/7. wide types: write then read+checksum
    t0 = time.time()
    cur.executemany(
        q("INSERT INTO CX_T VALUES (?, ?, ?, ?, ?, ?)"),
        [(i, ROW_CHINESE, row_dec(i), i * 0.5,
          "2026-03-14", "2026-03-14 09:26:53") for i in range(NT)],
    )
    conn.commit()
    emit("types_write", NT, time.time() - t0)

    t0 = time.time()
    ck_id = 0
    ck_dec = 0.0
    cur.execute(q("SELECT id, chinese, dec FROM CX_T"))
    for row in cur:
        ck_id += int(row[0])
        assert row[1] == ROW_CHINESE
        ck_dec += as_f64(row[2])
    emit("types_read", NT, time.time() - t0)
    assert ck_id == sum(range(NT)) and ck_dec > 0

    # 8/9. bulk load + bulk read
    t0 = time.time()
    cur.execute("DELETE FROM %s.CX_L" % SCH)
    conn.commit()
    cur.executemany(q("INSERT INTO CX_L VALUES (?, ?, ?, ?)"),
                    [(i, i % 997, row_v(i), i * 0.5) for i in range(N)])
    conn.commit()
    emit("bulk_load", N, time.time() - t0)

    t0 = time.time()
    cur.execute(q("SELECT id, k, v, d FROM CX_L ORDER BY id"))
    rows_n = 0
    id_sum = 0
    for row in cur:
        id_sum += int(row[0])
        rows_n += 1
    emit("bulk_read", N, time.time() - t0)
    assert rows_n == N and id_sum == sum(range(N))

    # 10. concurrent write+read (one connection per thread)
    import threading
    t0 = time.time()
    sums = {}

    def worker(th):
        c = dmPython.connect(user, pwd, host_only, int(port or 5236))
        w = c.cursor()
        tbl = "%s.CX_P%d" % (SCH, th)
        try:
            w.execute("DROP TABLE %s" % tbl)
        except Exception:
            pass
        w.execute("CREATE TABLE %s (id BIGINT, v VARCHAR(64))" % tbl)
        c.commit()
        w.executemany(q("INSERT INTO CX_P%d VALUES (?, ?)" % th),
                      [(i, "t%d-%d" % (th, i)) for i in range(POOL_PER)])
        c.commit()
        w.execute(q("SELECT id FROM CX_P%d ORDER BY id" % th))
        s = 0
        for row in w:
            s += int(row[0])
        sums[th] = s
        try:
            w.execute("DROP TABLE %s" % tbl)
            c.commit()
        except Exception:
            pass
        c.close()

    threads = [threading.Thread(target=worker, args=(th,)) for th in range(POOL_THREADS)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    emit("pool_concurrent", POOL_THREADS * POOL_PER, time.time() - t0)
    assert sum(sums.values()) == sum(range(POOL_PER)) * POOL_THREADS

    try:
        cur.execute("DROP SCHEMA %s CASCADE" % SCH)
        conn.commit()
    except Exception:
        pass
    cur.close()
    conn.close()
    print("# complex_bench dmpython done")


if __name__ == "__main__":
    main()