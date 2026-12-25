# signal_replay_analysis_tool —— 铁路信号进路分析器（Rust + Tauri v2）

## 快速开始

### 启动桌面程序

```bash
./start.sh
```

Windows：

```cmd
start.cmd
```

使用信号回放接口时，“地图文件夹”可选择地图根目录。在“局点配置 → 地图子目录”填写文件夹名，例如广铁机务使用 `gz`。选择该局点后，程序在 `<地图根目录>/gz` 中查找站图。留空时使用主界面所选目录。

| 局点 | 默认地图子目录 |
|---|---|
| 成都机务、成都轨道车 | `cd` |
| 广铁机务、广铁轨道车、黑石铺 | `gz` |
| 南宁机务、南宁轨道车 | `nn` |
| 太原 | `ty` |
| 株洲测试 | `test` |

**用数据库码位回放信号日志**：选择“信号服务日志”，填写日志文件、地图目录、7 位站码和数据库连接，然后点击“开始分析”。对于 Record 全量日志，程序使用报文中的源站标识和所选站码查询原始位号及逻辑规则。可直接选择含多个源站的整批日志。多个场的码位均匹配时，优先使用当前输出目录中上次保存的场码和源站，并重新从数据库读取该场的规则。首次成功读取后，输出目录中的 `record_code_map.json` 可用于“使用离线码位缓存”回放同站、同源的 Record 日志。

使用 Digit INI 回放时，在“日志回放”中可多选同一站的分卷日志，回放按时间拼接。若 Record 日志混有多个源站且配置未指定源站，在“报文源站”填写目标编码，例如 `DTZ`。命令行支持多次传入 `--log`，并用 `--record-source DTZ` 筛选。

### 复核疑似进路中断

选择匹配的站场地图并重新分析，在“异常检测”中搜索“疑似进路中断”。按记录中的时间、信号链和区段回看全站设备变化，也可在“进路分析”中搜索同一进路编码，查看说明与实际占用序列。

| 提示 | 回放中观察到的现象 |
| --- | --- |
| 中间断带 | 中间区段未见占用就失去白光带，两侧仍有光带。 |
| 锁闭提前解除 | 信号仍开放或已见车辆进入，前方未占用区段的白光带提前消失。 |
| 走行中断 | 已沿路径走行一段，后续锁闭区段未见占用即释放，且已观察到本次锁闭全部解除。 |
| 信号提前关闭 | 信号关闭前接近区段已转为占用，关闭时仍占用，直至本次解锁均未见车辆进入。 |

“实际走行进路”和可信度描述已匹配的走行证据，不能证明全程走完。中断提示用于筛查，计划折返、人工取消和采样遗漏仍需结合办理记录复核。程序要观测到本次开放和相应的锁闭、释放变化，路径未决、缺少白光带或日志截断时可能无法判定。白光带消失后 1 秒内直接转为红光带时按占用处理，减少分包误报。

每条完整进路保留最早一条中断提示。`anomalies.csv` 提供可搜索的文字详情，`route_anomalies.json` 中的 `route_id`、`segment_id` 分别关联完整进路和基本进路，`summary.json` 中的 `routeInterruptions` 统计提示条数。

### 构建 Release 二进制

```bash
cargo build --release --workspace
```

产物位于：
- 桌面程序：`target/release/signal-route-analyzer`（Windows 为 `.exe`）
- 命令行工具：`target/release/signal-route-cli`（Windows 为 `.exe`）

### 命令行用法

```bash
# 查看完整参数
./target/release/signal-route-cli --help

# Digit INI 仅导出映射码位（可省略 --log）
./target/release/signal-route-cli \
  --raw-signal-config /path/stationDigit.ini \
  --map-dir /path/maps \
  --station-code 1626435 \
  --output-dir /path/output

# 原始日志 / Record 回放
./target/release/signal-route-cli \
  --log /path/record.txt \
  --signal-source record \
  --raw-signal-config /path/Digit.ini \
  --map-dir /path/maps \
  --station-code 1626456 \
  --output-dir signal_route_output
```

## 项目介绍

本分支为 `signal_replay_analysis_tool` 的完整 **Rust + Tauri v2** 重写版本：

- **100% Rust 核心引擎（`crates/core`）**：完整实现 CL01 互通完整报文（`whole_pack_hex`）、Record 全量快照、YD 服务日志（`replayYDSignal`）、TDCS 日志（`update cache`）、历史信号回放接口、PostgreSQL / 离线码位缓存、站场拓扑与进路生命周期求解、Digit INI / CONDLL 核验与 `code<7位站码>.json` 导出（支持无信号日志仅生成映射码位）、设备超时审计、异常检测与全量信号时间矩阵导出。
- **1:1 复刻原 PySide6 界面（`ui/` + `src-tauri/`）**：严格保持顶部栏、430px 可折叠配置侧栏、4 项指标卡片、12 个结果页签、表格排序/分页/详情 HTML 面板、要素反查、全量信号前六列固定 + 多条件筛选、全屏展示（Esc 退出）与所有交互细节。
- **WebGL2 + 视口裁切 2D 硬件加速站场平面图**：静态轨道/股道/道岔切割几何一次性上传至 GPU VBO，拖动与缩放仅更新 4 个着色器 Uniform，配合视口裁切的信号机灯头（含双色/闪光动画）、道岔状态与缩放分级标签，大图缩放拖动丝滑不卡顿。
- **独立命令行工具（`crates/cli`）**：不依赖 Python，支持离线分析、历史接口拉取及无日志 Digit INI 映射导出。

## 目录结构

| 路径 | 说明 |
| --- | --- |
| `crates/core/` | Rust 核心分析引擎（报文解码、SQLite 地图读取、拓扑与进路求解、Digit/CONDLL 映射、历史接口、PostgreSQL 码位） |
| `crates/cli/` | Rust 独立命令行入口 `signal-route-cli` |
| `src-tauri/` | Tauri v2 桌面后端（后台分析线程、状态快照存储、分页全量信号索引、系统文件对话框、配置持久化） |
| `ui/` | 零构建依赖 ES Module 前端（1:1 复刻原 Qt CSS 样式 + WebGL2/Canvas 硬件加速地图渲染器） |
| `assets/` | 应用图标资源 |
| `config.example.ini` | 历史信号接口初始局点示例，可复制为仓库根目录 `config.ini`。桌面端可在“信号回放接口 → 局点配置”中管理局点，首次修改后使用用户配置目录中的 `endpoints.json`（含接口凭据） |

## 测试

```bash
cargo test --workspace
```
