# signal_replay&analysis_tool —— 铁路信号进路分析器

从车站信号集中监测日志（TDCS/信号设备日志）与站场图数据出发，还原**列车/调车进路**
的办理与解锁过程：解析码位、套用站场拓扑、识别进路要素（信号机、道岔、轨道区段），
按时间线输出进路表并预判/核对。同时提供进路回放与站场图展示界面。

本仓由 `his_sim_tools` 主仓拆分而来，保留了原提交
历史（`git filter-repo`）。

## 运行

图形界面（PySide6）：

```bash
python "signal_route_gui.py"
```

Linux 下使用安装了 PySide6 的 Python 执行
`python scripts/install_linux_desktop.py`，即可安装带中文名称和应用图标的桌面启动项。
修改后需退出旧进程并重新启动，任务栏标识才会更新。

命令行提取（详细参数见 `--help`）：

```bash
python "signal_route_extractor.py" \
    --log 日志目录 --map 站场图.map --output-dir 输出目录
```

### 互通原始日志地图回放

界面中勾选“导入互通原始报文（whole_pack_hex）”，再选择：

1. 一份或多份 `whole_pack_hex` 原始日志。
2. 含 `codeMapData` 的站场配置 JSON。
3. 包含对应 `<7位站码>.map` 的文件夹。
4. 结果输出目录。

分析完成后会自动切换至站场地图，可用“全站设备回放”、前后帧按钮和时间滑块查看信号、道岔和轨道区段状态。时间轴采用日志接收时间，原始报文时间保留在数据与详情中。

异常会写入输出目录的 `anomalies.csv`，在“异常检测”表中列出，并进入全站回放节点。异常帧的地图标题带 `⚠`，右侧状态详情会显示异常类型、完整性编号、码位和来源行。

所有未进入回放的原始消息还会写入 `discarded_messages.csv`，并在“丢弃消息”表中显示被丢弃报文的完整十六进制、来源 IP/端口、来源行、完整性编号、采用消息来源和丢弃原因。

同一能力也可用于命令行：

```bash
python signal_route_extractor.py \
    --log 原始日志.txt \
    --raw-signal-config 配置.json \
    --map-dir 地图目录 \
    --station-code 1626447 \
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
python -m unittest discover -s tests -p "test_signal_*.py" -v
```

共 88 个用例，覆盖原始报文解码、异常上报、地图状态快照、TYD Digit 顺序映射、进路生命周期和历史接口。

## 打包

- Nuitka（推荐）：`python scripts/package_signal_replay_nuitka.py`（先 `git submodule update --init`，
  并在仓库根放 `config.ini`）——见 [`docs/Nuitka打包信号进路分析工具.md`](docs/Nuitka打包信号进路分析工具.md)。
- cx_Freeze：`python "setup.py" build`。

## 目录

| 路径 | 说明 |
| --- | --- |
| `./` | 工具本体（GUI、提取器、站场图、资源、cx_Freeze 打包脚本） |
| `scripts/package_signal_replay_nuitka.py` | Nuitka 打包脚本 |
| `docs/Nuitka打包信号进路分析工具.md` | 打包说明（产物结构、版本号、常见问题） |
| `tests/` | 进路生命周期与历史信号接口测试 |
| `his_common/` | **git 子模块**：打包脚本共用的平台差异模块（`nuitka_platform.py`） |

原始报文模式可勾选“仅全量信号回放”（默认关闭，自动保存设置），重新分析后只用全量包更新信号、道岔和区段；两次全量之间保持上次状态，期间的增量变化不会展示。支持 JSON 和 Digit INI 配置。主命令行使用 `--raw-signal-full-only`，独立原始报文解码及地图生成脚本使用 `--full-only`。

“变化包状态”结果页可搜索设备名或零基码位，查看变化包每条记录的原始 0/1 值、时间、完整性编号及来源。JSON 配置和 Digit INI 均输出 `change_events.csv`；仅全量回放时仍解析并保留变化包明细，不将其应用到回放状态。原始位值不直接等同于信号开放/关闭，需结合配置解释。

Digit 信号回放按后缀解释：`-H` 红灯(1)、`-L/-LL` 绿灯(2)、`-B` 白灯(3)、`-A` 蓝灯(4)。Digit INI 和标记为 `mappingOnly` 的映射 JSON 使用此规则，其他后缀不作为这四种灯色输入；无有效灯位时显示未知。事件原始灯色值采用相同编码。

信号回放补充支持黄灯、双黄、黄闪黄、红闪/调车蓝闪、白闪、绿闪、黄闪、绿黄及红白；组合灯色分色显示，闪光灯位按显示动画呈现（不代表日志携带闪光相位）。所有已映射灯位均为0时继续显示未知，不自动推断红灯或蓝灯。

`tyd_digit_parser.py` 额外输出 `full_signal_by_time.csv`：前六列与 `digit_points.csv` 相同，后续各列为按日志时间排序的全量包，单元格为按 Digit 文件顺序映射的原始 0/1 值（不应用 inverted，不累计变化包）。列名使用日志时间，缺少时使用报文时间；同一时间的包用日志行号区分。截断或超出包声明范围的位留空；仅输出 Digit 已定义的点位。

分析结果的“全量信号状态”页签展示上述时间矩阵，可打开已有 CSV。搜索针对 Digit 配置六列，支持模糊包含和完全匹配；大文件在后台读取、搜索，表格分页展示，横向滚动查看各时间列。

解析原始日志时，Digit INI 与 JSON 配置路径均自动生成 `full_signal_by_time.csv`，并由“全量信号状态”页签加载。JSON 模式输出全量包声明的所有码位；`ad` 列表示零基报文位号，已知名称来自直接码位引用，未知名称、Digit 类型和 unit 留空，不据此推测原始 Digit 配置。要保留完整 Digit 元数据，请使用 Digit INI 配置重新分析。

地图回放 JSON 可能只保留部分灯位。为保证逐位表能搜索完整 Digit 点名，导出 JSON 时会嵌入完整 `digitPoints`（可用 `export_digit_code_map.py --digit-points digit_points.csv` 指定）；旧 mappingOnly JSON 会尝试读取同目录或上一级的 `digit_points.csv`，所有直接引用的码位与名称一致才采用。分析时优先使用完整 Digit 元数据，未映射至地图的 Digit 点也可搜索。
