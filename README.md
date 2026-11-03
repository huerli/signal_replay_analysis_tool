# signal_replay&analysis_tool —— 铁路信号进路分析器

## 快速开始

Rust 桌面版启动（需要 Rust 1.99 或更新版本）：

```bash
./start-rust.sh              # Linux / macOS
# Windows 双击 start-rust.cmd，或在终端执行：
# start-rust.cmd
```

启动脚本自动切换到项目目录，Cargo 按当前系统编译并下载锁定的依赖；首次构建需要网络，后续复用缓存。脚本不会安装 Rust 或系统库。关闭窗口即可停止；终端运行时也可按 Ctrl+C。附加参数直接传给程序，例如 `./start-rust.sh --version`。
Linux 编译需要系统开发库（Ubuntu/Debian）：

```bash
sudo apt-get install build-essential pkg-config fonts-noto-cjk libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

也可直接运行：

```bash
cargo run --manifest-path rust/Cargo.toml --release --locked -p signal-route-analyzer
cargo test --manifest-path rust/Cargo.toml --workspace --locked
```

Rust 迁移版位于 `rust/`，保留左侧配置、右侧统计与结果页签的中文界面结构；具体迁移范围见下文。现有 Python 版本保留，下面的 Python 功能说明适用于原版本，不表示 Rust 已完全覆盖。

Rust 发布使用 **Actions → Rust build and release**：普通分支与 PR 仅检查和构建，手动运行默认只构建。版本以 `rust/Cargo.toml` 的 workspace version 为准；推送相同版本的 `vMAJOR.MINOR.PATCH` 标签后，Windows x64、Linux x64、macOS ARM64 全部成功才进入发布任务。发布任务核对标签提交、完整资产与 SHA256，先创建或恢复草稿，上传后再发布并核验。已公开版本不允许覆盖；改动代码应递增版本并使用新标签。当前没有代替用户推送标签或执行在线发布。

发布包为 `signal-route-analyzer-<版本>-<平台>.zip` 和对应 `.zip.sha256`。下载后解压运行根目录可执行文件，无需 Python 或 Rust。Linux/macOS 解压后如未保留执行位，执行 `chmod +x signal-route-analyzer`。Linux 仍需要桌面环境与 OpenGL。

Rust 界面的“检查更新”从 `huerli/signal_replay_analysis_tool` 的最新正式 GitHub Release 检查版本，按当前平台下载匹配 ZIP，核对 SHA256 后暂存；确认安装后退出旧进程，替换并重启；新版本完成界面渲染后才清除备份，启动失败或超时会恢复并重启旧版。没有匹配平台包、缺失校验文件或校验失败时停止升级。更新不会写入配置密码。SHA256 校验防止下载损坏；发布链依赖 GitHub 仓库权限保护，当前没有代码签名或独立签名公钥。

### Rust 迁移范围

Rust 已提供 Record 全量与 CL01 全量/变化报文解析、Digit 文件顺序码位与 JSON 映射、TDCS/YD 离线设备状态回放，以及全量矩阵、变化包、异常与帧状态导出。PostgreSQL 在线码位读取支持与原版相同的信号码位表、TDCS 合并场码与离线缓存；密码只从本次输入或 `SIGNAL_PG_PASSWORD` 读取。地图设备类型元数据用于区分信号灯色、道岔及轨道状态。信号回放接口支持从 `config.ini` 读取局点、登录鉴权、签名请求、两小时分片和响应去重；登录密码仅用于内存中的请求，不写入结果或界面持久化设置。接口时间按 UTC+08:00 解释。

Rust 同时提供基于站场拓扑、道岔状态与轨道占用证据的进路分析（实际、候选及未解析分类），已移植锁闭周期、占用序列、列车/调车结束、级联与接管规则。也支持 Digit/CONDLL 物理引用核对、逻辑索引单独列示、mapcode 导出，以及灯位全零、灯位冲突和持续红光区间诊断。跨场物理补连和部分复杂终点规则尚未完成等价验证；多场重名输入会明确拒绝，避免混用设备状态。CONDLL 逻辑表达式不执行，审计不构成全部逻辑等价证明。Rust 界面保留原版分栏、配色和页签结构，使用 egui 重绘，细部绘制仍与 Qt 有差异。需要原版完整进路判定口径时，Python 入口仍可运行。验证记录和迁移边界见 [Rust 迁移说明](rust/MIGRATION.md)。

Rust 结果页签随窗口宽度自动换行，搜索和筛选工具栏支持换行；可一键清空筛选，并显示匹配数/总记录数。未加载、无记录和搜索无匹配时分别提供操作提示。

结果表格使用固定表头、可调整列宽、隔行底色与整行选择；长文本截断后可悬停查看，底部显示完整记录。道岔/轨道事件以中文状态配合原始数值展示，CSV 导出仍保留原值。回放时间轴使用小矩形滑块。

0.2.1 修正站场选择交互：候选直接在可编辑站场输入框下弹出，不新增表单行；支持上下键选择、回车确认、Esc/点击外部关闭，并同时回填站名与 7 位站码。

Rust 初始界面默认进入“进路分析”，空指标显示横线；配置侧栏保留原版分组、左侧标签/右侧输入框和固定开始按钮。顶部状态标记可点击打开更新窗口。

Rust 地图回放按原版使用黑底轨道、状态光带与旋转信号机，右侧显示当前帧原始设备状态，底部时间轴可拖动；自动播放跳至下一次设备变化或异常。进路分析表中可选择“在站场图中回放进路”，并使用“适配进路”和“全站视图”。

Rust 命令行示例：

```bash
./start-rust.sh --help
./start-rust.sh --log ./sample.log --signal-source record \
  --raw-signal-config ./Digit.ini --map ./1626456.map \
  --station-code 1626456 --output-dir ./signal_route_output
# 与 Python 参考解码器对照（仅使用合成报文）：
python3 scripts/check_rust_compat.py --binary rust/target/release/signal-route-analyzer
```

`--log` 可重复指定。高级参数保留 `--route-window`、`--max-route-depth`、`--max-candidates`、`--signal-open-timeout`、`--switch-transition-timeout`；使用 `--help` 查看默认值。`--raw-signal-full-only` 只应用全量快照；`--track-occupied-timeout 600` 设置区段持续占用阈值。TDCS/YD 可用 `--code-map code_map_cache.json` 读取离线码位，在线 PostgreSQL 码位读取在 GUI 中配置；接口 CLI 可用 `--endpoint 局点名 --start "2026-11-01 10:00:00" --end "2026-11-01 12:00:00" --station-code 站码`，临时密码从 `SIGNAL_API_PASSWORD` 读取。所有输出置于指定目录，Digit 映射 JSON 位于该目录的 `mapcode/`。

原 Python 多平台打包保留为 **Legacy Python build (manual)**，仅手动运行；详见 [多平台打包说明](docs/Nuitka打包信号进路分析工具.md)。


图形界面（PySide6）：

```bash
python "signal_route_gui.py"
```

Linux 下使用安装了 PySide6 的 Python 执行
`python scripts/install_linux_desktop.py`，即可安装带中文名称和应用图标的桌面启动项。
修改后需退出旧进程并重新启动，任务栏标识才会更新。

TDCS、互通完整报文和 Record 已合并为“日志回放”入口：选择日志后自动识别格式并显示对应配置，也可用格式下拉框手动指定。信号服务日志和信号回放接口保留独立入口。

“站场名称/编码”输入停顿 300 毫秒后自动搜索，可继续输入或从候选列表选择站场；回车可立即查询。地图中的信号机已增大整站默认显示尺寸，并随缩放逐步放大。

命令行提取（详细参数见 `--help`）：

```bash
python "signal_route_extractor.py" \
    --log 日志目录 --map 站场图.map --output-dir 输出目录
```

从车站信号集中监测日志（TDCS/信号设备日志）与站场图数据出发，还原**列车/调车进路**
的办理与解锁过程：解析码位、套用站场拓扑、识别进路要素（信号机、道岔、轨道区段），
按时间线输出进路表并预判/核对。同时提供进路回放与站场图展示界面。

本仓由 `his_sim_tools` 主仓拆分而来，保留了原提交
历史（`git filter-repo`）。

### 信号来源与回放能力

左侧“信号来源（单选）”一次选择一种来源，自动展示对应能力和所需配置；分析只读取所选来源。来源和格式选择会保存，下次启动恢复。旧 TDCS、互通报文、Record 设置迁移到统一日志入口的对应格式。自动识别检查各文件前 4 MiB，未识别时可手动指定；检测到混合格式时提示分批回放。

| 信号来源 | 回放能力 | 需要的配置 |
| --- | --- | --- |
| 信号回放接口 | 信号、道岔、区段回放及进路分析 | 局点与时间范围 |
| 信号服务日志 | 信号、道岔、区段回放及进路分析 | `replayYDSignal` 日志、数据库码位或离线缓存 |
| TDCS 日志 | 信号、道岔、区段回放及进路分析 | `update cache` 日志、数据库码位或离线缓存 |
| 互通完整报文 | 全量及变化回放、码位矩阵、变化包明细 | `whole_pack_hex` 日志、站场 JSON 或 Digit INI |
| Record 全量日志 | 全量快照回放、码位矩阵；快照间保持上次状态 | Record 日志、站场 JSON 或 Digit INI |

互通完整报文与 Record 模式暂不生成进路分析。只有互通完整报文模式展示“仅全量信号回放”；Record 自身仅包含全量快照。

命令行可用 `--signal-source yd`、`tdcs`、`whole_pack_hex` 或 `record` 限定来源；默认 `auto` 保持自动识别。所选来源没有有效数据时提示错误，接口模式使用接口快照。

### 互通原始日志地图回放

在左侧“信号来源（单选）”选择“日志回放”，选择互通完整报文或 Record 日志后自动识别格式，再选择：

1. `whole_pack_hex` 原始日志，或 `收到监测互联互通全量数据包:TYD,time:...,hex:...` Record 全量日志。
2. 含 `codeMapData` 的站场配置 JSON，或对应站场的 Digit INI（Digit 模式一次选择一份日志）。
3. 包含对应 `<7位站码>.map` 的文件夹。
4. 结果输出目录。

分析完成后会自动切换至站场地图，可用“全站设备回放”、前后帧按钮和时间滑块查看信号、道岔和轨道区段状态。时间轴采用日志接收时间，原始报文时间保留在数据与详情中。

异常会写入输出目录的 `anomalies.csv`，在“异常检测”表中列出，并进入全站回放节点。异常帧的地图标题带 `⚠`，右侧状态详情会显示异常类型、完整性编号、码位和来源行。

使用 Digit INI 时，“要素映射”页展示地图图元对应的主状态名称、从 0 开始的报文码位和核对结论；选中行可查看 Digit AD、CONDLL 引用地址与来源行，点击要素名称可定位到地图。程序自动读取同目录的同站名前缀 `CONDLL.ini`（也支持不带前缀的 `CONDLL.ini`），核对物理引用的名称和 AD。CONDLL 的逻辑索引单独标记，不当作物理地址；当前回放不执行其逻辑表达式。核对范围为加载地图中的图元，同一区段的多个图元会分别列出。

核对状态区分“一致”“物理引用覆盖（有补充）”“未应用逻辑条件”和缺失/不一致；额外主码位会在说明中列出，不能据此认定回放行为完全等价。缺少主映射、物理引用不符、逻辑口径差异及 CONDLL 逻辑量声明数不符会汇入“异常检测”，支持按类别筛选；配置问题没有事件时间，不属于某个回放帧。未提供 CONDLL 时显示“未核验”。结果导出到 `element_mapping.csv` 和 `mapping_report.json`；同时按参考站场文件结构生成 `./mapcode/code<7位站码>.json`，文件名使用输入站码；内容包含当前站点信息、`inputType: 3`、创建/更新时间，以及字符串形式的 `codeMapData`（含 `lightList`、`switchList`、`railwayList` 等）。不生成数据库分配的 `id`。命令行可用 `--mapcode-dir` 修改该目录。JSON 配置及其他来源暂不提供此 Digit/CONDLL 对照表，重复使用输出目录时会清空旧表。

导出的要素顺序严格遵循站场配置：信号机取同目录 `CONDLL.ini` 的 `[信号机]` 顺序，道岔取 `[道岔]` 顺序，股道取 `teee.ini` 的 `[区段列表]` 顺序；每个要素内部的码位按 Digit 中从 0 开始的位号排列，其中道岔固定先输出定位（L）、再输出反位（U），再输出单锁（DS）、单封（DF），同类表示按位号排列；QH/QB 属于占用引用，当前 `switchList` 不输出这两类引用或空占位项。这与协议附录 A 中“控件按绘图先后顺序排列、同类设备按控件位置对应开关量”的约束一致，不再按名称排序。

Digit 回放还会按连续时间段汇总“信号灯色码位全部为0”“信号灯色码位冲突”和“区段持续红光带”。灯色码位尚未收齐时不作全零判断；长时间红光使用高级参数中的“轨道占用超时/秒”（命令行 `--track-occupied-timeout`，默认600秒）。同一区段的多个图元合并报告，详情包含开始/结束时间、帧数与码位证据；颜色仍依据日志中的实际表示值。

所有未进入回放的原始消息还会写入 `discarded_messages.csv`，并在“丢弃消息”表中显示被丢弃报文的完整十六进制、来源 IP/端口、来源行、完整性编号、采用消息来源和丢弃原因。

同一能力也可用于命令行：

```bash
python signal_route_extractor.py \
    --log 原始日志.txt \
    --raw-signal-config 配置.json \
    --map-dir 地图目录 \
    --station-code 1626447 \
    --output-dir signal_route_output \
    --mapcode-dir mapcode
```

Record 日志中的 `hex` 仅是开关量位图，按字节内低位在前解码；每行作为一次独立全量快照，相同位图在不同时间仍会保留。报文时间取 `time` 秒时间戳，回放时间取日志时间（缺失时回退到报文时间）。该格式不含声明路数和完整性编号：按字节容量读取，末字节可能含填充位，不做编号断档及连续全量一致性判断。Digit 模式按文件顺序映射，超过 Record 容量的配置点保持未知。两种配置均可生成全量信号时间矩阵。

选择 Digit 后，会按配置文件名/目录名匹配本地地图中的站场，并更新站码，避免沿用上一站。分析会核对同目录 CONDLL 中的源站缩写，其他站的报文不会覆盖当前站；具名 Digit 与地图站场不符时提示重新选择。道岔支持 `W1`、`W2` 等字母前缀及 `W2-W3` 组合区段；定位、反位码位均已收齐且均为0时显示“转换中/四开”，缺数据时显示未知。Record 容量末尾不足一字节、且各帧均为0的未定义位按尾部容量填充记录，不计作码位缺失提示。

例如，使用 Digit INI 分析 Record 日志：

```bash
python3 signal_route_extractor.py \
    --log "/home/huerli/Downloads/TYD 1029 all.txt" \
    --signal-source record \
    --raw-signal-config "docs/ty-hh-signal-code-data/太原东/TYD/Digit.ini" \
    --map-dir 地图目录 \
    --station-code 1626456 \
    --output-dir signal_route_output
```

原始模式不连接 PostgreSQL。详细数据口径和核验方法见
`docs/原始信号日志地图回放.md`。

站点日志批量抽取脚本：`extract_station_signal_logs.sh`。

## 配置

`signal_route_extractor.py` 会在「当前工作目录 → 仓库根目录 →
EXE 同级目录」查找 `config.ini`，读取其中的 `[Endpoints]` / `[Endpoint:*]`
（局点名称、`api_url`、`api_user`、`api_password`）作为历史信号查询的局点下拉。
模板见 `config.example.ini`，复制为仓库根的 `config.ini` 即可。

数据库（PostgreSQL 码位表）连接参数在界面里填写，密码只从界面或 `SIGNAL_PG_PASSWORD`
环境变量读取，不写盘。

## 依赖

```bash
python -m pip install -r requirements.txt      # PySide6（界面与部分测试）
```

命令行提取逻辑本身只用标准库。

## 测试

```bash
python -m unittest discover -s tests -v
```

用例覆盖原始报文与 Record 全量位图解码、异常上报、地图状态快照、TYD Digit 顺序映射、进路生命周期和历史接口。

## 打包

- Nuitka（推荐）：`python scripts/package_signal_replay_nuitka.py`（在仓库根放 `config.ini`，
  或增加 `--config-file config.example.ini`）——见 [`docs/Nuitka打包信号进路分析工具.md`](docs/Nuitka打包信号进路分析工具.md)。
- cx_Freeze：`python "setup.py" build`。

## 目录

| 路径 | 说明 |
| --- | --- |
| `./` | 工具本体（GUI、提取器、站场图、资源、cx_Freeze 打包脚本） |
| `scripts/package_signal_replay_nuitka.py` | Nuitka 打包脚本 |
| `scripts/nuitka_platform.py` | 主仓内的平台差异模块 |
| `.github/workflows/build.yml` | GitHub Actions 多平台构建 |
| `docs/Nuitka打包信号进路分析工具.md` | 打包说明（产物结构、版本号、常见问题） |
| `tests/` | 进路生命周期与历史信号接口测试 |
| `his_common/` | 保留的 git 子模块；当前打包流程无需拉取 |

原始报文模式可勾选“仅全量信号回放”（默认关闭，自动保存设置），重新分析后只用全量包更新信号、道岔和区段；两次全量之间保持上次状态，期间的增量变化不会展示。支持 JSON 和 Digit INI 配置。主命令行使用 `--raw-signal-full-only`，独立原始报文解码及地图生成脚本使用 `--full-only`。

“变化包状态”结果页可搜索设备名或零基码位，查看变化包每条记录的原始 0/1 值、时间、完整性编号及来源。JSON 配置和 Digit INI 均输出 `change_events.csv`；仅全量回放时仍解析并保留变化包明细，不将其应用到回放状态。原始位值不直接等同于信号开放/关闭，需结合配置解释。

Digit 信号回放结合后缀与地图信号类型解释：列车信号的 `-H` 为红灯(1)，地图明确标记为独立调车信号（`function_type=5` 且 `attach!=1`）时 `-H` 为蓝灯(4)；`-L/-LL` 为绿灯(2)、`-B` 为白灯(3)、`-A` 为蓝灯(4)。Digit INI 和标记为 `mappingOnly` 的映射 JSON 使用此规则；导出 JSON 会保存 `signalMetadata`，保留信号类型和附属属性。无有效灯位时显示未知，不根据名称猜测调车类型。事件原始灯色值采用相同编码。

Digit 股道区段的 `H/B` 或 `QH/QB` 分别表示红、白光带：两位均已读取且为 0 时为空闲，红光为 1 时优先显示占用，否则白光为 1 时显示锁闭；缺少配置或码位时保持未知。地图区段名 `8DG`、`1-5DG` 等可对应省略末尾 `DG` 的 `8-QH/QB`、`1-5-QH/QB`，精确名称配置优先。道岔占用直接使用 Digit 中已映射的 `QH/QB`，回放不读取 `CONDLL.ini` 或带站名前缀的 CONDLL 配置；没有对应码位时保持未知。

信号回放补充支持黄灯、双黄、黄闪黄、红闪/调车蓝闪、白闪、绿闪、黄闪、绿黄及红白；组合灯色分色显示，闪光灯位按显示动画呈现（不代表日志携带闪光相位）。所有已映射灯位均为0时继续显示未知，不自动推断红灯或蓝灯。

`tyd_digit_parser.py` 额外输出 `full_signal_by_time.csv`：前六列与 `digit_points.csv` 相同，后续各列为按日志时间排序的全量包，单元格为按 Digit 文件顺序映射的原始 0/1 值（不应用 inverted，不累计变化包）。列名使用日志时间，缺少时使用报文时间；同一时间的包用日志行号区分。截断或超出包声明范围的位留空；仅输出 Digit 已定义的点位。

分析结果的“全量信号状态”页签展示上述时间矩阵，可打开已有 CSV。搜索针对 Digit 配置六列，支持模糊包含和完全匹配；大文件在后台读取、搜索，表格分页展示，横向滚动查看各时间列。

解析原始日志时，Digit INI 与 JSON 配置路径均自动生成 `full_signal_by_time.csv`，并由“全量信号状态”页签加载。JSON 模式输出全量包声明的所有码位；`ad` 列表示零基报文位号，已知名称来自直接码位引用，未知名称、Digit 类型和 unit 留空，不据此推测原始 Digit 配置。要保留完整 Digit 元数据，请使用 Digit INI 配置重新分析。

地图回放 JSON 可能只保留部分灯位。为保证逐位表能搜索完整 Digit 点名，导出 JSON 时会嵌入完整 `digitPoints`（可用 `export_digit_code_map.py --digit-points digit_points.csv` 指定）；旧 mappingOnly JSON 会尝试读取同目录或上一级的 `digit_points.csv`，所有直接引用的码位与名称一致才采用。分析时优先使用完整 Digit 元数据，未映射至地图的 Digit 点也可搜索。

JSON 信号灯色引用按红灯、绿灯1、黄灯1、白灯、蓝灯、双绿、双黄、黄闪黄、红闪（调车蓝闪）、白闪、绿闪、黄闪、绿黄、红白的顺序导出，同类引用按位号排列；灯色状态码保持原有协议定义。关闭状态沿用现有配置，不将断丝（DS）作为关闭灯色。

JSON `railwayList` 的红光、白光引用分别优先使用与地图区段名称完全一致的 `区段名-H/QH`、`区段名-B/QB`，避免同时混入带括号说明的同名码位；缺少精确名称时保留原有候选映射。

JSON `switchList` 排除带括号附加说明的道岔引用（如 `11(ZYJ6)-U`），避免将型号相关表示混入普通道岔表示。

JSON 道岔引用按表示类型分别优先保留单独码位：例如同时存在 `10-L` 和 `10/12-L` 时保留 `10-L`；缺少单独码位的表示类型继续使用联动引用。

JSON 导出的 `lightList` 保持站场配置确定的信号机顺序；每个信号机内部的引用按上述灯色顺序整体倒序输出。

`codeMapData` 字符串内部使用 Unicode 转义保存非 ASCII 字符，例如显示名 `SⅥ` 保存为 `S\u2165`，引用名 `SVI-H` 保持原样；外层 JSON 自动转义字符串中的引号和反斜杠。

JSON 信号引用第二字段使用 teee 状态值，区别于内部灯色编号：H=1（独立调车为4）、L/U/LL/UU/USU/LS/US/LU/HB=2、B/BS=3、A=4、HS/BR=5。引用排列顺序不决定该字段的值。
