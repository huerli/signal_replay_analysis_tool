# AGENTS.md — signal_replay_analysis_tool（铁路信号进路分析器）

本文件用于规范协作开发、逐项变更记录、版本迭代及打包发布流程。

## 1. 逐项记录与版本发布说明规范（强制）

**每调整一个项点（新增功能、界面/交互调整、解析规则变更、性能优化、缺陷修复等），都必须立即写入当前版本的更新说明中；在版本发布时，统一汇总并提交该版本周期内累积的全部更新说明。**

### 开发阶段（每项改动即时记录）
1. 每次完成一个需求或问题修复后，**在提交或结束本次任务前**，必须立即向 `docs/releases/UNRELEASED.md` 对应分组追加一条简洁、面向使用者的变更记录（如版本已提前递增并存在 `docs/releases/V<当前版本>.md`，则直接追加到该文件）。
2. 禁止等到发版时再事后凭记忆补写，禁止遗漏已修改的功能点或修复项。
3. 每条记录应写清“改了什么 / 解决了什么问题 / 使用上有什么变化”，避免只写模糊词（如“优化代码”）。

### 发版阶段（汇总归档、版本同步与提交）
1. **同步全部版本文件**（遵循 SemVer `X.Y.Z`）：
   - `src-tauri/tauri.conf.json`（`version`）
   - `Cargo.toml`（`[workspace.package].version`，各子 crate 均通过 `version.workspace = true` 继承）
   > 可直接使用工作区根目录发布器 `..\publish-gui.cmd` 或 `..\publish.cmd signal-route-analyzer --bump patch` 自动同步上述文件。
2. **归档并提交全部累积更新说明**：
   - 将 `docs/releases/UNRELEASED.md` 中自上一版本以来累积的**全部更新项**整理归档为 `docs/releases/V<版本号>.md`（例如 `docs/releases/V1.0.1.md`），补齐发布日期与验证说明。
   - 重置 `docs/releases/UNRELEASED.md` 为空白模板，供下一版本继续逐项累积。
   - 将版本文件变更、`docs/releases/V<版本号>.md` 与重置后的 `docs/releases/UNRELEASED.md` 一并纳入 Git 提交。
   - 使用发布器上传时，发布器会自动读取 `docs/releases/V<版本号>.md`（若尚未归档也会自动加载 `docs/releases/UNRELEASED.md` 并在正式发布后自动归档与重置），写入线上 `latest.json` 的 `body` 字段。

### 更新说明格式参考（`docs/releases/V<版本号>.md`）
```markdown
# V1.0.1（YYYY-MM-DD）

简要概括本版本核心变化。

## 新增与改进

- ...

## 问题修复

- ...

## 升级与使用说明

- ...

## 验证与产物

- 已运行的测试与构建平台说明。
```

## 2. 目录结构与常用命令

- `crates/core/`：Rust 核心解析与进路求解引擎
- `crates/cli/`：独立命令行工具 `signal-route-cli`
- `src-tauri/`：Tauri v2 桌面后端
- `ui/`：零构建依赖 ES Module 前端
- 运行全部测试：`cargo test --workspace`
- 编译 Release 二进制：`cargo build --release --workspace`
- 统一发布工具（位于工作区根目录）：
  - 图形界面：`..\publish-gui.cmd`（Windows）/ `../publish-gui.sh`（Linux / macOS）
  - 命令行：`..\publish.cmd signal-route-analyzer`（支持 `--bump patch|minor|major`、`--skip-build`、`--dry-run`）
- 线上更新地址：`https://64.81.112.231:9443/signal-route-analyzer/latest.json`

## 3. 提交与安全注意事项

- **单元测试代码不留在项目中**：不在项目目录中新增或保留单元测试文件（`tests/`）及 `#[cfg(test)]` 单元测试模块；临时验证脚本使用后需立即清理。
- 严禁提交包含局点账号、本地日志或分析结果的文件（如 `config.ini`、`output/`、`signal_route_output/`、`mapcode/`、`*.log`）。
- 涉及界面或分析逻辑修改后，提交前请执行 `cargo check --workspace` 验证编译通过。
