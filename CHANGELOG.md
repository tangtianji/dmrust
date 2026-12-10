# Changelog

本项目遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

## [0.1.0] - 2026-12-10

首个开源版本。

### 核心

- 基于达梦官方 DPI C API 的高性能驱动；`libdmdpi.so` **运行时动态加载**（libloading），编译期零达梦依赖
- 连接管理：`ConnectOptions`（含 `from_env()` 全环境变量配置，无内置默认值）、事务（`commit`/`rollback`/`transaction()`）、自动感知事务状态
- 预处理语句：绑定缓冲区按语句复用、重复执行零分配；单行执行 + `execute_many` 数组化批量写入（`DSQL_ATTR_PARAMSET_SIZE`，单次 `dpi_exec`）
- 取数：数组化分页 fetch（默认 100 行/页）+ 借用快速路径（`fetch_page` + `col_*` 零分配访问器）
- 类型：`DECIMAL` ≤38 位精度无损（i128 定标数）、DATE/TIME/TIMESTAMP、LOB（CLOB/BLOB 分块读取，`dpi_lob_read3` 精确处理字符数 vs 字节数，多字节安全）
- 字符集：登录请求 UTF-8；服务器为 GBK/GB18030/BIG5 时自动转码（encoding_rs）；简/繁/CJK 扩展区生僻字/中文标点/全角/emoji 全链路往返测试覆盖
- Schema：客户端 SQL 词法改写，为未限定表名拼接 `schema.` 前缀（不使用 `SET SCHEMA`），覆盖 FROM/JOIN/UPDATE/INSERT/DELETE/MERGE/TRUNCATE 及子查询、CTE、别名等位置
- 连接池：同步 `Pool`，线程安全（`Connection` 可 `Send` 不可 `Sync`）
- 性能：BIGINT 占位符按二进制 SBIGINT 绑定（省去服务端逐行文本解析）；文本绑定路径零分配（`encode_cow`/`write!` 直写复用缓冲）；>4 KiB 字符串/二进制自动走 `DSQL_DATA_AT_EXEC` 流式绑定

### 测试与基准

- 61 项测试：单元 36 + 复杂场景 9 + 真库集成 13 + 文档 3；未配置 `DM_*` 环境变量或服务器不可达时真库测试自动跳过
- 示例：`demo` / `bench` / `schema_probe` / `fetch_size_probe` / `batch_probe`
- 对比基准：dmPython 2.5.7（`tools/bench_dmPython.py`）、dm-pure 1.2.4（`bench-compare/`），数据与结论见 README