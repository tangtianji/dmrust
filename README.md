# dmrust — 达梦数据库（DM8）高性能 Rust 驱动

[![CI](https://github.com/tangtianji/dmrust/actions/workflows/ci.yml/badge.svg)](https://github.com/tangtianji/dmrust/actions/workflows/ci.yml)

`dmrust` 是参照达梦官方 Python 驱动 dmPython 重写的 Rust 驱动。
它通过达梦官方 **DPI C API**（`libdmdpi.so`）与服务器通信，但用 Rust 重新实现了
全部上层逻辑：连接管理、预处理语句、参数绑定、结果集解码、LOB、事务与连接池。

**English TL;DR** — `dmrust` is a high-performance Rust driver for the Dameng
(达梦 DM8) database, built on Dameng's official **DPI C API** (`libdmdpi.so`)
with **runtime dynamic loading**: compiling requires no Dameng installation.
Features: type-safe native API, prepared-statement reuse, array-bound batch
writes, zero-allocation borrowed row access, LOB streaming, charset transcoding
(UTF-8 / GBK / GB18030 / BIG5), client-side schema qualification, transactions,
and a synchronous connection pool. 完整文档见下文（中文）；API 文档：
`cargo doc --open`（发布后为 docs.rs）。

## 安装

```bash
cargo add dmrust            # 或 Cargo.toml 中：dmrust = "0.1"
```

crate 名为 `dmrust`；代码中的导入路径为 `dm_rust`（如 `use dm_rust::prelude::*;`）。

与 dmPython 的关键区别：**运行时动态加载** `libdmdpi.so`（`libloading`），
编译期不依赖任何达梦安装；去掉了 Python 对象层的开销，提供类型安全的原生 API。

## 特性

| 能力 | 说明 |
|---|---|
| 动态加载 DPI | 无需安装达梦客户端即可编译；运行时自动搜索 `libdmdpi.so` |
| 预处理语句复用 | 绑定缓冲区按语句复用，重复执行零分配 |
| 数组化取数 | 默认每 100 行一页批量 fetch（`DSQL_ATTR_ROW_ARRAY_SIZE`） |
| 借用快速路径 | `fetch_page` + `col_i64`/`col_f64`/`col_text`/`col_bytes`/`col_value`：页内零分配直接借用字符串/二进制/数值（见下文） |
| 数组化批量写入 | `execute_many` 使用 `DSQL_ATTR_PARAMSET_SIZE` 一次 `dpi_exec` 写入全部行（与 dmPython executemany 同策略）；BIGINT 占位符按二进制 SBIGINT 绑定，省去服务端逐行文本解析 |
| 流式大对象绑定 | >4 KiB 的字符串/二进制自动走 `DSQL_DATA_AT_EXEC` + `dpi_put_data`（同 dmPython 长变量机制） |
| LOB | CLOB/BLOB 经 DPI locator 分块（1 Mi）读取；`dpi_lob_read3` 精确处理"字符数 vs 字节数"，多字节安全 |
| 字符集 | 登录时请求 UTF-8；服务器为 GBK/GB18030/BIG5 时用 `encoding_rs` 转码 |
| 中文兼容 | 简/繁/CJK 扩展区生僻字（4 字节 UTF-8)/中文标点/全角/emoji 全链路往返测试覆盖 |
| Schema | `ConnectOptions::current_schema` / `Connection::set_schema`：客户端 SQL 改写，自动为未限定表名拼接 `schema.` 前缀（不使用 `SET SCHEMA`，见下文） |
| 事务 | `commit`/`rollback`/`transaction()`，自动感知事务状态 |
| 连接池 | 同步 `Pool`，线程安全，借出即独占、归还自动回收 |
| 精确小数 | `DECIMAL` ≤38 位精度无损（i128 定标数），支持舍入/格式化 |

## 快速开始

```rust
use dm_rust::prelude::*;

fn main() -> dm_rust::Result<()> {
    // 连接参数全部可配置，无任何内置默认值；
    // 也可以用 ConnectOptions::from_env()? 从环境变量读取
    // （DM_HOST / DM_USER / DM_PASS / DM_SCHEMA）
    let opts = ConnectOptions::new("127.0.0.1:5236", "youruser", "yourpass")
        .current_schema("MY_SCHEMA")          // 可选
        .application_name("my-app");          // 可选
    let conn = Connection::connect(&opts)?;

    // DDL / DML
    conn.execute("CREATE TABLE t(id INT PRIMARY KEY, name VARCHAR(64))")?;

    // 参数化写入（语句复用）
    let mut ins = conn.prepare("INSERT INTO t VALUES (?, ?)")?;
    ins.execute(&[&1, &" hello"])?;
    ins.execute(&[&2, &" 世界"])?;

    // 查询（游标 + 数组化取数）
    let mut sel = conn.prepare("SELECT id, name FROM t WHERE id > ? ORDER BY id")?;
    let mut cur = sel.query(&[&0])?;
    while let Some(row) = cur.fetch()? {
        let id: i32 = row.get(0)?;
        let name: Option<String> = row.try_get(1)?;
        println!("{id} => {name:?}");
    }

    // 批量写入（数组绑定，单次 exec）
    let ids: Vec<i32> = (3..1000).collect();
    let names: Vec<String> = ids.iter().map(|i| format!("bulk-{i}")).collect();
    let rows: Vec<Vec<&dyn ToSql>> = (0..ids.len())
        .map(|k| vec![&ids[k] as &dyn ToSql, &names[k] as &dyn ToSql])
        .collect();
    let refs: Vec<&[&dyn ToSql]> = rows.iter().map(|r| r.as_slice()).collect();
    ins.execute_many(&refs)?;

    // 事务
    conn.set_autocommit(false)?;
    conn.transaction(|c| {
        c.execute("INSERT INTO t VALUES (9999, 'txn')")?;
        Ok(())
    })?;

    Ok(())
}
```

### 类型映射（绑定参数 `ToSql`）

| Rust 类型 | DM 类型 | C 表示 |
|---|---|---|
| `bool` | BIT | SLONG |
| `i8/i16/i32` | TINYINT/SMALLINT/INT | SLONG |
| `i64/u32/u64` | BIGINT | 二进制 SBIGINT（占位符为 BIGINT 时）；其余占位符走文本（同 dmPython vt_Bigint） |
| `f64` | DOUBLE | DOUBLE |
| `f32` | FLOAT | 文本（同 dmPython vt_Float） |
| `&str/String` | VARCHAR/CLOB | NCHAR（>4 KiB 走流式） |
| `&[u8]/Vec<u8>` | VARBINARY/BLOB | BINARY（>8188 走流式） |
| `NaiveDate/NaiveTime/NaiveDateTime` | DATE/TIME/TIMESTAMP | 对应 DPI 结构体 |
| `Decimal` | DECIMAL | 文本（无损） |
| `Option<T>`/`Value::Null` | 任意 | 指示符 -1 |

结果解码为 `Value`，再用 `row.get::<T>()` / `row.try_get::<T>()` 提取
（`FromSql` 覆盖上述全部类型及 `Value` 本身）。

### 借用快速路径（零分配读取）

大结果集可用 `Cursor` 的页级接口 + `col_*` 访问器直接从可复用的列缓冲区读取，
每行不再产生 `Row` / `Vec<Value>` / `String` 分配：

```rust
let mut sel = conn.prepare("SELECT id, name, data FROM t WHERE id > ?")?;
let mut cur = sel.query(&[&0])?;
loop {
    let n = cur.fetch_page()?; // 取一页（默认 100 行），返回本页行数；0 = 取完
    if n == 0 { break }
    for r in 0..n {
        if cur.is_null(1, r) { continue }
        let id: Option<i64> = cur.col_i64(0, r)?;       // INT/BIGINT 等 → i64，无分配
        let name: Option<&str> = cur.col_text(1, r)?;   // VARCHAR/CHAR 直接借用
        let data: Option<&[u8]> = cur.col_bytes(2, r)?; // VARBINARY 直接借用
        // 浮点 → col_f64；日期/时间/DECIMAL/LOB 等 → col_value 解码为 Value
    }
}
```

- 借用值（`col_text`/`col_bytes`）只在**下一次** `fetch_page`/`fetch` 之前有效。
- `col_i64`/`col_f64` 覆盖二进制整数列与文本编码的 BIGINT/FLOAT/DEC；
  DECIMAL 转 i64 会丢弃小数部分，需要精确值时用 `col_value`。
- LOB（CLOB/BLOB）列一律经 `col_value` 分块解码读取（有分配）。
- 结果集较小或求省事时继续用 `query_all` / `Row` 全所有权 API 即可。

## 加载 libdmdpi.so

首次连接时按以下顺序搜索：

1. `ConnectOptions::dpi_path()` / `dm_rust::ffi::set_dpi_path()` 指定的路径
2. 环境变量 `DM_DPI_PATH`
3. `dlopen("libdmdpi.so")`（遵循 `LD_LIBRARY_PATH`）
4. `$DM_HOME/bin`、`/usr/local/dmdbms/bin`、`/opt/dmdbms/bin`、`/dm/dmdbms/bin`
5. dmPython wheel 内置副本（`/usr/local/lib*/python*/site-packages/dmPython*/libdmdpi*.so`）

### Schema 限定（客户端 SQL 改写）

指定 schema 后，驱动在 `prepare` 之前对 SQL 做词法改写，把**未限定**的表名
拼上 `schema.` 前缀——不依赖会话状态，也不发送 `SET SCHEMA`：

```rust
let opts = ConnectOptions::new(host, user, pass).current_schema("MY_SCHEMA");
let conn = Connection::connect(&opts)?;
// 实际发给服务器的是: SELECT * FROM MY_SCHEMA.t1
conn.query_all("SELECT * FROM t1", &[])?;
// INSERT / UPDATE / DELETE / MERGE 的目标表同样被改写
conn.execute("INSERT INTO t1 VALUES (1, 'x')")?;
// 运行期切换：conn.set_schema(Some("OTHER")) / set_schema(None)
// 已带前缀的引用（other.t1）原样透传；Connection::schema() 读取当前配置
```

改写器（`src/qualify.rs`，20 个单元测试）会正确跳过：字符串字面量、注释、
表别名（`FROM t1 a` / `AS a`）、CTE 名（`WITH c AS (...)`）、列清单
（`INSERT INTO t (a,b)`）、已限定名（`sch.t1`）、伪表（`DUAL`/`DUMMY`）、
DDL 目标（`CREATE/ALTER/DROP TABLE` 不改写）。覆盖 `FROM`、`JOIN`、
`UPDATE`、`INSERT INTO`、`DELETE FROM`、`MERGE INTO ... USING`、
`TRUNCATE TABLE` 及逗号表清单、子查询等位置。

> 注意：这是实用主义词法分析而非完整 SQL 解析器；极冷门语法
> （如 `GRANT ... ON table`）可能不改写。拿不准时显式写全
> `schema.table` 即可——已限定的名字永远原样透传。
> 另外，无效 schema 不会在连接时报错（纯客户端行为），首次使用时由
> 服务器报"无效的表或视图名"。

## 运行示例与测试

```bash
# 真库示例/测试/基准一律从环境变量读取连接参数（无内置默认值）：
#   export DM_HOST=<host>:5236 DM_USER=<user> DM_PASS=<password>
# 也可写入 tools/env.sh（参照 tools/env.sh.example，已被 .gitignore 忽略）后 source。

# 端到端演示（建表/全类型写入/中文/LOB/事务/executemany）
cargo run --release --example demo

# schema 支持演示
cargo run --release --example schema_probe

# 吞吐量基准
cargo run --release --example bench

# fetch 页大小对 SELECT 吞吐的影响
cargo run --release --example fetch_size_probe

# 批量插入优化探针（分块扫描 + bind/exec 计时拆分，DM_RUST_TIMING=1）
cargo run --release --example batch_probe

# 与 dmPython 对比基准
python3 tools/bench_dmPython.py

# 与 dm-pure（纯 Rust 协议驱动）头对头对比（同账号、test1/test2 双 schema 隔离）
cd bench-compare && cargo run --release

# 测试（单元 36 + 复杂场景 9 + 集成 13 + 文档 3，共 61；未配置环境变量或服务器不可达时真库测试自动跳过）
cargo test
```

## 性能（2026-12-10，DM8 内网测试环境，20 000 行）

| 场景 | dmrust | dmPython 2.5.7 |
|---|---:|---:|
| 单行预编译 INSERT（autocommit 开） | 2 345 行/s | 2 316 行/s |
| 单行 INSERT（autocommit 关 + 批量提交） | **4 004 行/s** | — |
| `execute_many`（数组绑定） | **70 411 行/s** | 51 472 行/s |
| 多行 VALUES INSERT（500/语句） | 58 842 行/s | 59 066 行/s |
| SELECT 取数 + 类型化提取（6 列） | 163 423–164 209 行/s | 138 970–159 235 行/s |

写入瓶颈在服务器端（每语句提交/网络往返），驱动层开销已接近 DPI 本身；
读路径与 dmPython 持平或更快，且无 GIL/对象分配开销，高并发下扩展性更好
（`Connection` 为 `Send`，配合 `Pool` 可线性扩展）。

### 对比 dm-pure（纯 Rust 协议驱动，crates.io `dm-pure` 1.2.4）

`bench-compare/` 用**同一账号**做头对头测试：dmrust 以 `current_schema("test1")`
连接并书写**不带 schema 的 SQL**（由驱动客户端改写拼前缀），dm-pure 连默认 schema
并显式写 `test2.<table>`。两表行数、校验和一致，确认互不干扰。

| 场景（20 000 行） | dmrust | dm-pure 1.2.4 | 胜出 |
|---|---:|---:|:--:|
| 连接建立 | 3.9 ms | 2.9 ms | ≈ |
| 单行参数化 INSERT | **2 284 行/s** | 857 行/s | **dmrust 2.7×** |
| 批量 INSERT（数组绑定） | 78 714 行/s | **93 400 行/s** | dm-pure 1.2× |
| 多行 VALUES INSERT（500/语句） | **104 689 行/s** | ERR(-6001) | **dmrust**（dm-pure 有 bug） |
| SELECT 2 万行（3 列全解码） | 268 915 行/s | **391 524 行/s** | dm-pure 1.5× |

（2026-12-10 批量插入优化后复测；运行间波动约 ±5%。）

结论与原因：

- **dmrust 胜在写路径**：预编译语句复用 + `PARAMSET_SIZE` 数组绑定 + DPI 官方写路径，
  单行插入是 dm-pure 的 2.8 倍；且多行 VALUES 正常（dm-pure 对**非参数化多行
  VALUES INSERT** 的响应帧解析有缺陷，报 -6001——但数据其实已写入服务端，属其实测 bug）。
- **dm-pure 胜在读路径与批量**：它直接解析 DM 协议帧，没有 DPI 这层 C 库间接，
  SELECT 解码更省；批量插入的线上协议也更紧凑。
- **批量插入已优化（2026-12-10）**：BIGINT 占位符改按二进制 SBIGINT 绑定
  （与 dm-pure/官方 Go 驱动同样的线上形式，经全量测试含 i64 极值往返验证），
  文本绑定路径全部零分配（`encode_cow`/`write!` 直写复用缓冲），
  同场景复测 76 341 → 78 714 行/s。实测分块大小（500～20 000）对 exec 速率
  无影响，`DSQL_ATTR_PACKET_SIZE`/`COMPRESS_MSG` 在本机 DPI 上不可设置
  （`dpi_set_con_attr` 返回 -1）。剩余差距来自 libdmdpi.so 的参数集编码层：
  dm-pure 走 DM 协议级 batch（cmd=5+13+4）直接发紧凑帧，DPI 路径无法绕开
  这层 C 库间接——这是架构性上限，非驱动实现问题。
- **fetch 页大小不是 dmrust 的瓶颈**：`examples/fetch_size_probe` 实测 SELECT 吞吐
  在 1～5000 行/页之间几乎持平（~290k 行/s），说明 DPI 已内部缓冲整个结果集，
  `dpi_fetch` 并非逐次网络往返；dmrust 读路径的开销在 DPI 行分解 + 每行 `Value` 物化，
  这是 DPI 架构的固有成本。

> 取舍：dmrust 基于达梦官方 DPI，写多读少 / 强一致 / 需要官方协议完备性的场景更稳更快；
> dm-pure 零外部依赖、读路径更轻，但仍在快速迭代（存在上述响应解析 bug）。
> 复现：`cd bench-compare && cargo run --release`（需先配置 DM_* 环境变量）。

## 复杂场景三驱动对比（dmrust / dmPython / dm-pure）

`tools/complex_bench.py` 编排 10 个复杂场景（JOIN、聚合、子查询、分页、混合事务、
宽类型读写、批量载入/读取、4 线程并发读写）的三驱动对比：数据形状三驱动一致、
schema 隔离（test1/test2/test3）、每轮独立进程。协议：**每驱动 3 轮、轮间 10s、
驱动间 30s**，表中为三轮均值（rows/s）。

| 场景 | dmrust | dmPython 2.5.7 | dm-pure 1.2.4 | 最优 |
|---|---:|---:|---:|:--:|
| join（20k 行关联） | 507 073 | 406 800 | 564 542 | dm-pure |
| aggregate（GROUP BY/HAVING） | **2 339 611** | 2 304 172 | 2 105 679 | dmrust |
| subquery（IN/EXISTS/标量子查询） | **1 526 887** | 1 466 185 | 1 316 026 | dmrust |
| pagination（LIMIT/OFFSET 400 页） | **13 525** | 13 264 | 12 957 | dmrust |
| txn_mixed（10 提交 + 1 回滚事务） | **14 599** | 14 535 | 12 633 | dmrust |
| types_write（中文/DECIMAL/日期时间宽行） | 50 860 | 41 767 | **55 182** | dm-pure |
| types_read（全量读取 + 校验和） | **198 018** | 141 626 | 186 771 | dmrust |
| bulk_load（数组绑定 20k 行） | 66 488 | 50 020 | **86 332** | dm-pure |
| bulk_read（全量读取 + 校验和） | 236 980 | 176 453 | **328 808** | dm-pure |
| pool_concurrent（4×5k 并发读写） | **114 796** | 65 359 | 109 260 | dmrust |

结论：

- **dmrust 对 dmPython 十场全胜**（无 GIL、无对象分配开销；并发场景差距最大，1.75×）；
- **dm-pure 胜在纯帧传输路径**（bulk 载入/读取、join 扫描、宽类型写入）：直接发协议帧，
  没有 DPI C 库间接层；
- **dmrust 胜在查询执行与事务/并发路径**（聚合/子查询/分页/事务/类型读取/池并发）：
  服务端执行为主，dmrust 的数组化取数 + 借用访问器把客户端开销压到最低；
- **实测发现 dm-pure 1.2.4 的 bug**：CLOB/BLOB 写入（`execute` 与 `executemany` 均复现）
  静默写空值（`bench-compare/src/bin/enc_probe` 可复现），故本对比的宽类型场景不含 LOB 列；
  LOB 的正确性与性能覆盖由 dmrust 自身测试套件（t20/t26）保证。

复现：`source tools/env.sh && python3 tools/complex_bench.py`（`--quick` 单轮；
结果同时写入 `tools/complex_bench_results.md`）。

## 中文兼容性

集成测试 `t12_chinese_compatibility` 覆盖：

- 常用简体 / 繁体中文（VARCHAR、CHAR、CLOB 三种列）
- CJK 扩展 B 区生僻字（𠀀 等，4 字节 UTF-8）
- 中文标点（，。；：？！——……《》【】）与全角数字
- 中英文数字符号混合串、emoji
- 中文作为 WHERE 等值/LIKE 参数
- >4 KiB 长中文 CLOB（流式绑定路径）

绑定与读取全链路按 UTF-8 处理；服务器字符集非 UTF-8 时自动转码
（单元测试覆盖 GBK/GB18030 往返）。

## 已知限制

- 仅支持 64 位（`DM64`）Linux/Unix 目标（`slength` 按 i64 建模）。
- DPI 句柄非线程安全：`Connection` 可 `Send` 不可 `Sync`；并发请用 `Pool`。
- `TIME` 无小数秒（DPI `dpi_time_t` 仅到秒）；`TIMESTAMP` 小数秒精度由服务器
  决定（默认 6 位，纳秒绑定会被服务器截断）。
- 对象类型（OBJECT/ARRAY/REF）、BFILE、存储过程 OUT 参数未实现。
- 异步 API 未提供；在 tokio 等运行时中请用 `spawn_blocking` 包裹。

## 目录结构

```
dmrust/
├── src/
│   ├── lib.rs         # 模块导出、prelude、文档
│   ├── ffi.rs         # DPI C API 绑定 + 运行时动态加载
│   ├── error.rs       # 错误类型与诊断记录
│   ├── charset.rs     # 字符集映射与转码
│   ├── types.rs       # SqlType / Value / Decimal / Interval
│   ├── convert.rs     # ToSql 绑定 / FromSql 提取
│   ├── connection.rs  # ConnectOptions / Connection / 事务 / schema 限定
│   ├── statement.rs   # 预处理语句、单行/数组绑定、流式大数据
│   ├── cursor.rs      # 列计划、数组化取数、行解码、LOB
│   ├── qualify.rs     # SQL 表名 schema 前缀改写器
│   └── pool.rs        # 同步连接池
├── examples/          # demo / bench / schema_probe / fetch_size_probe / batch_probe
├── tests/             # 真库测试：integration.rs（13 项基础）+ complex.rs（9 项复杂场景）
├── tools/             # 对比基准脚本（dmPython / 复杂场景三驱动）、env.sh 模板
└── bench-compare/     # 对比基准（独立 crate，不发布）：dm-pure 头对头 + 复杂场景
```

## 许可

[Apache-2.0](LICENSE)（含专利授权条款）。

- 本驱动在**运行时**动态加载达梦官方 DPI C 库（`libdmdpi.so`），使用方式与官方 dmPython 一致；DPI 库及其头文件归达梦所有，**不随本仓库分发**（构建也不依赖——FFI 绑定为手写，见 `src/ffi.rs`；需要参照头文件时从你的 DM8 安装目录获取）。
- 本项目与武汉达梦数据库股份有限公司**无任何关联**；「达梦」「Dameng」「DM」等名称为其商标，此处仅作描述性使用。