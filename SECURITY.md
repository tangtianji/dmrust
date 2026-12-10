# 安全政策

## 受支持版本

| 版本 | 支持状态 |
|------|----------|
| 0.1.x | ✅ |

## 报告漏洞

**请勿在公开 issue 中报告安全漏洞。** 请通过以下任一方式私密报告：

- GitHub：仓库页面 → Security → Advisories → "Report a vulnerability"（私密安全公告）
- 邮件联系维护者（GitHub 账号见仓库 owner）

请注明：影响版本、复现步骤、预期与实际行为。我们会尽快确认并给出时间线。

## 攻击面说明

本驱动通过 FFI 调用达梦 DPI C 库（`unsafe` 边界集中在 `src/ffi.rs` 及各模块的 DPI 调用点）。与不可信输入相关的路径包括：

- **SQL 文本**：启用 `current_schema` 时驱动做客户端词法改写（`src/qualify.rs`）——这是实用主义词法分析而非完整 SQL 解析器，极端构造可能不改写（见 README「已知限制」）；处理不可信 SQL 时请勿依赖该改写做安全隔离
- **字符集转码**：服务器字符集非 UTF-8 时使用 encoding_rs 转码
- **流式绑定**：>4 KiB 的字符串/二进制走 `DSQL_DATA_AT_EXEC` + `dpi_put_data`

发现内存安全问题（尤其 unsafe FFI 相关）请尽量附上 sanitizer（ASAN/TSAN）输出或复现工程。