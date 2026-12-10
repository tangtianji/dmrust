#!/usr/bin/env python3
"""dmPython baseline benchmark — mirrors examples/bench.rs scenarios.

Usage:
  DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password> python3 tools/bench_dmPython.py
"""
import os
import time

import dmPython

N = 20000
CHUNK = 500


def main():
    def need(name):
        v = os.environ.get(name)
        if not v:
            raise SystemExit("error: %s is not set (e.g. export %s=...)" % (name, name))
        return v

    host = need("DM_HOST")
    user = need("DM_USER")
    pwd = need("DM_PASS")

    host_only, _, port = host.partition(":")
    conn = dmPython.connect(user, pwd, host_only, int(port or 5236))
    cur = conn.cursor()

    cur.execute("DROP TABLE IF EXISTS DM_RUST_BENCH")
    cur.execute(
        "CREATE TABLE DM_RUST_BENCH ("
        "id BIGINT, k INT, v VARCHAR(64), f DOUBLE, d DECIMAL(20,4), ts TIMESTAMP)"
    )
    conn.commit()

    # 1. single-row inserts with formatted SQL
    t0 = time.time()
    for i in range(N):
        cur.execute(
            "INSERT INTO DM_RUST_BENCH VALUES (%d, %d, 'value-%d', %f, '%d.1234', '2026-01-01 00:00:00')"
            % (i, i % 1000, i, i * 0.5, i)
        )
    conn.commit()
    dt = time.time() - t0
    print("1. single-row INSERT (formatted SQL)    : %d rows in %8.2fs (%8.0f rows/s)"
          % (N, dt, N / dt))

    # 2. parameterised single-row inserts
    cur.execute("DELETE FROM DM_RUST_BENCH")
    conn.commit()
    t0 = time.time()
    for i in range(N):
        cur.execute(
            "INSERT INTO DM_RUST_BENCH VALUES (?, ?, ?, ?, ?, ?)",
            (i, i % 1000, "value-%d" % i, i * 0.5, "%d.1234" % i,
             "2026-01-01 00:00:00"),
        )
    conn.commit()
    dt = time.time() - t0
    print("2. single-row INSERT (bound params)     : %d rows in %8.2fs (%8.0f rows/s)"
          % (N, dt, N / dt))

    # 3. executemany
    cur.execute("DELETE FROM DM_RUST_BENCH")
    conn.commit()
    t0 = time.time()
    cur.executemany(
        "INSERT INTO DM_RUST_BENCH (id, k, v) VALUES (?, ?, ?)",
        [(i, i % 1000, "value-%d" % i) for i in range(N)],
    )
    conn.commit()
    dt = time.time() - t0
    print("3. executemany INSERT                   : %d rows in %8.2fs (%8.0f rows/s)"
          % (N, dt, N / dt))

    # 4. multi-row VALUES
    cur.execute("DELETE FROM DM_RUST_BENCH")
    conn.commit()
    t0 = time.time()
    start = 0
    while start < N:
        end = min(start + CHUNK, N)
        vals = ",".join(
            "(%d, %d, 'value-%d', %f, '%d.1234', '2026-01-01 00:00:00')"
            % (i, i % 1000, i, i * 0.5, i)
            for i in range(start, end)
        )
        cur.execute("INSERT INTO DM_RUST_BENCH VALUES " + vals)
        start = end
    conn.commit()
    dt = time.time() - t0
    print("4. multi-row VALUES INSERT (500/stmt)   : %d rows in %8.2fs (%8.0f rows/s)"
          % (N, dt, N / dt))

    # repopulate for read tests
    cur.execute("DELETE FROM DM_RUST_BENCH")
    conn.commit()
    start = 0
    while start < N:
        end = min(start + CHUNK, N)
        vals = ",".join(
            "(%d, %d, 'value-%d', %f, '%d.1234', '2026-01-01 00:00:00')"
            % (i, i % 1000, i, i * 0.5, i)
            for i in range(start, end)
        )
        cur.execute("INSERT INTO DM_RUST_BENCH VALUES " + vals)
        start = end
    conn.commit()

    # 5. SELECT all rows
    t0 = time.time()
    cur.execute("SELECT id, k, v, f, d, ts FROM DM_RUST_BENCH ORDER BY id")
    rows = cur.fetchall()
    s = sum(r[0] for r in rows)
    dt = time.time() - t0
    print("5. SELECT fetchall (6 columns)          : %d rows in %8.2fs (%8.0f rows/s), checksum=%d"
          % (len(rows), dt, len(rows) / dt, s))

    # 6. SELECT iterate
    t0 = time.time()
    cur.execute("SELECT id, k, v, f, d, ts FROM DM_RUST_BENCH ORDER BY id")
    cnt = 0
    for r in cur:
        cnt += 1
    dt = time.time() - t0
    print("6. SELECT cursor iteration              : %d rows in %8.2fs (%8.0f rows/s)"
          % (cnt, dt, cnt / dt))

    cur.execute("DROP TABLE DM_RUST_BENCH")
    conn.commit()
    cur.close()
    conn.close()
    print("bench finished OK")


if __name__ == "__main__":
    main()