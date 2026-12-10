# 贡献指南

## 开发环境

- Rust 1.75+（建议 stable，`rustup` 安装）
- 达梦 DM8 服务器（可选）：真库测试需要；未配置或不可达时自动跳过
- `libdmdpi.so`：DM 安装自带（`$DM_HOME/bin`），运行时动态加载；可用环境变量 `DM_DPI_PATH` 显式指定路径

## 快速上手

```bash
# 1. 配置连接参数（模板见 tools/env.sh.example；env.sh 已被 .gitignore 忽略）
cp tools/env.sh.example tools/env.sh   # 填入真实值
source tools/env.sh

# 2. 测试（单元 + 文档测试无需服务器；真库测试需 env 配置且服务器可达）
cargo test

# 3. 端到端演示
cargo run --release --example demo
```

## 约定

- 提交前通过 `cargo fmt --all --check` 与 `cargo clippy --all-targets`
- 公共 API 变更必须附带或更新测试；真库行为变更请在有 DM8 环境时跑全量 `cargo test`
- 连接参数一律来自环境变量或调用方代码，**不得在代码中硬编码任何地址/账号/密码**
- 提交信息建议 [Conventional Commits](https://www.conventionalcommits.org/zh-hans/)（`feat:` / `fix:` / `docs:` / `perf:` / `test:` / `refactor:`）
- 达梦 DPI 头文件（`vendor/dpi/`）为达梦专有材料，不随仓库分发，也不要在 issue/PR 中粘贴其内容

## 许可

贡献即同意按 [Apache-2.0](LICENSE) 授权你的贡献。