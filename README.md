# 铁路信号进路分析器（Rust）

## 快速开始

在项目目录运行启动脚本：

```bash
./start-rust.sh              # Linux / macOS
# Windows 双击 start-rust.cmd，或在终端执行 start-rust.cmd
```

脚本自动切换到项目目录，检测并安装 rustup 和 Rust 1.99.0，再由 Cargo 下载锁定的依赖并编译启动。已有工具链和依赖会复用，不改变 Rust 默认工具链。首次启动需要网络、下载空间和编译时间；安装失败时停止并显示错误，修复后可重新运行。关闭窗口即可停止，终端运行时也可按 Ctrl+C。附加参数直接传给程序，例如 `./start-rust.sh --version`。

- Ubuntu/Debian：自动补齐编译器、桌面开发库和中文字体；缺少依赖时通过 `sudo` 请求管理员权限。其他 Linux 发行版需自行安装对应系统库。
- macOS：缺少 Xcode Command Line Tools 时打开系统安装窗口，安装完成后重新运行脚本。
- Windows x64：通过 PowerShell 启动，缺少 Visual C++ Build Tools 时使用 `winget` 安装 C++ 工具和 Windows SDK，可能弹出管理员授权窗口；若缺少 `winget`，先安装 Windows 的“应用安装程序”。系统要求重启时，重启后重新运行脚本。

Linux 编译需要系统开发库（Ubuntu/Debian）：

```bash
sudo apt-get install build-essential pkg-config fonts-noto-cjk libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

直接构建、运行和测试：

```bash
cargo run --manifest-path rust/Cargo.toml --release --locked -p signal-route-analyzer
cargo test --manifest-path rust/Cargo.toml --workspace --locked
```

本分支维护 Rust 桌面应用。旧 Python 应用及打包配置保留在 `main` 分支；本分支仅保留兼容性验证需要的两个 Python 参考文件。应用运行无需 Python，发布和验证脚本使用 Python 3.12。

界面内嵌 Noto Sans CJK 简体中文字体，不依赖系统字体或运行目录，避免中文显示为方框。字体来源与许可证见 `assets/fonts/README.md`；发布包附带字体许可证。

## 使用方法

1. 在左侧选择信号来源，配置日志或接口、站场图、站码和输出目录。
2. 点击“开始分析”，通过结果页签查看进路、设备事件、异常和码位矩阵。
3. 在“站场平面图”使用时间轴和播放按钮查看设备状态；进路表支持在地图中回放选中进路。

左侧配置栏通过中间分隔线拖动调整宽度，拖到最左侧收起，从左边缘向右拖动展开；宽度自动保存。界面沿用 Python GUI 的配色、分组表单、底部固定操作区和记录详情区。侧栏变窄时可横向滚动查看表单，并为结果区保留至少 400 像素宽度。窗口高度小于 850 或宽度小于 1280 时自动压缩标题；统计卡统一为紧凑单行，地图与表格页保持相同显示和位置，最小窗口为 800×520。地图可用宽度不足 1100 时默认收起信号详情，勾选“信号详情”可打开浮动详情窗口；播放工具栏自动换行，状态说明支持悬停查看全文。结果页签保持单行并支持横向滚动，筛选工具栏随窗口宽度换行；表格支持固定表头、列宽调整、整行选择、完整记录复制和一键清空筛选。全量信号矩阵只搜索前六列配置字段，时间列分组显示。

命令行示例：

```bash
./start-rust.sh --help
./start-rust.sh --log ./sample.log --signal-source record \
  --raw-signal-config ./Digit.ini --map ./1626456.map \
  --station-code 1626456 --output-dir ./signal_route_output
```

`--log` 可重复指定。支持 `record`、`whole_pack_hex`、`tdcs`、`yd` 来源；完整参数见 `--help`。`--raw-signal-full-only` 只应用全量快照；`--track-occupied-timeout 600` 设置持续占用阈值。TDCS/YD 可用 `--code-map code_map_cache.json` 读取离线码位，在线 PostgreSQL 码位在界面配置。

接口 CLI 示例：

```bash
./start-rust.sh --endpoint 局点名 --start "2026-11-01 10:00:00" \
  --end "2026-11-01 12:00:00" --station-code 1626456
```

界面的“开始时间”按原版作为中心时间，“时间范围”默认 30 分钟，范围为 1–10080，分别向前、向后展开查询区间。例如 12:00、360 分钟表示查询 06:00–18:00。时间默认显示当前 UTC+08:00 时间；在输入框内直接输入日期和时间，清空后结束编辑时恢复当前时间。非空时间须符合 `YYYY-MM-DD HH:MM:SS` 格式。CLI 的 `--start` / `--end` 仍为明确的区间起止时间。

临时接口密码从 `SIGNAL_API_PASSWORD` 读取，接口时间按 UTC+08:00 解释。

## 配置与数据

复制 `config.example.ini` 为 `config.ini`，填写局点和接口连接参数。程序依次查找当前目录、源码项目目录和可执行文件同级目录的配置。配置中可能包含凭据，请勿提交。

PostgreSQL 密码只从本次界面输入或 `SIGNAL_PG_PASSWORD` 读取，不写入界面持久化设置。接口请求密码不写入结果或界面设置。

站场图、日志、离线码位和 Digit/CONDLL 配置由用户提供。结果写入指定输出目录，Digit 映射 JSON 位于其 `mapcode/` 子目录。本地业务数据和分析结果不作为源码管理，也不随清理旧应用删除。

地图目录按原版先查找根目录的 `<7位站码>.map`，再递归查找；找到多份同名地图时提示缩小目录范围。Digit 配置按文件名和所在目录匹配本地站名，唯一匹配时自动回填站码；JSON 配置读取其站码。

结果加载优先使用 `replay.json`，也支持原版 `frame_state_maps.csv` 四类状态 Map；缺少快照时可从设备事件 CSV 恢复。分析完成后直接复用内存中的回放状态，变化时间点索引在后台建立，替换结果时也在后台释放旧快照，减少大数据量加载时的界面停顿。地图拖动和缩放复用当前帧的设备状态与详情缓存，换帧时更新，避免每次鼠标移动都重新解算全站设备。右侧信号详情包含帧索引、变化信号、异常说明和四类原始状态，时间轴及前后帧按钮按设备变化或异常节点导航。地图保留完整码及场码限定名称，避免不同场同名设备混用。

## 能力与迁移边界

支持 Record 全量、CL01 全量/变化报文、Digit 顺序码位与 JSON 映射、TDCS/YD 设备状态回放，导出全量矩阵、变化包、异常与帧状态。支持 PostgreSQL 在线码位读取、TDCS 合并场码和离线缓存；历史接口支持鉴权、签名请求、两小时分片和去重。

进路分析结合站场拓扑、道岔状态和轨道占用证据，区分实际、候选和未解析进路，包含锁闭周期、占用序列、列车/调车结束、级联与接管规则。Digit/CONDLL 审计核对物理引用，逻辑索引单列，不执行 CONDLL 逻辑表达式。

跨场物理补连及部分复杂终点规则尚未完成等价验证。历史接口支持多场同名设备：按场码分别保存快照，再按完整设备码或场码与名称绑定地图；同一时刻合成全站快照。验证记录与详细限制见 [Rust 迁移说明](rust/MIGRATION.md)。

## 验证

```bash
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --locked -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace --locked
python3 scripts/check_rust_compat.py --binary rust/target/release/signal-route-analyzer
python3 scripts/check_rust_updater.py --binary rust/target/release/signal-route-analyzer
```

兼容性脚本使用合成报文与 `scripts/reference/` 中的历史解码器比较，不读取业务日志或连接服务。

## 发布与更新

发布脚本离线回归检查（Python 3.12，不访问 GitHub、不需要凭据）：

```bash
python3.12 -m unittest discover -s scripts -p 'test_release*.py' -v
python3.12 scripts/rust_release.py version
```

GitHub Actions 的 **Rust build and release** 对所有分支提交及 PR 执行验证、三平台构建和打包，包含当前 Rust 开发分支。先验证版本及发布脚本，再执行 Windows x64、Linux x64、macOS ARM64 的格式、Clippy、测试、构建和解压启动检查。手动运行默认仅构建；推送与 `rust/Cargo.toml` workspace version 一致的 `vMAJOR.MINOR.PATCH` 标签后，所有平台成功才进入发布任务。手动勾选 `publish` 时必须选择对应版本标签，选择分支会在验证阶段报错。

发布任务核对标签提交、Cargo.lock 中的项目版本、完整资产与 SHA256，并检查 ZIP CRC、重复条目、空文件、符号链接及 Unix 可执行权限。创建或恢复草稿后，上传并重新下载资产，核对其与本次构建文件的字节摘要一致后才公开发布。已公开版本不允许覆盖。发布包为 `signal-route-analyzer-<版本>-<平台>.zip` 及 `.zip.sha256`，解压后运行根目录可执行文件，无需 Rust 或 Python。Linux/macOS 如未保留执行位，执行 `chmod +x signal-route-analyzer`；Linux 需要桌面环境与 OpenGL。

界面的“检查更新”读取 `huerli/signal_replay_analysis_tool` 最新正式 Release，匹配当前平台，下载 ZIP 并校验 SHA256。确认安装后退出旧进程，替换并重启；新程序完成界面渲染后清除备份，启动失败或超时恢复旧版。缺少匹配平台包或校验失败时停止升级。当前没有代码签名或独立签名公钥。更新窗口展示当前/最新版本、北京时间的发布时间、基础 Markdown 更新说明和上次检查时间；没有可访问正式 Release 时显示说明，不将 404 判为“已是最新版”。可选“启动时及每 6 小时自动检查”，默认关闭；自动检查不下载或安装，仅在发现新版本时提示。

## 目录

| 路径                                   | 用途                                 |
| -------------------------------------- | ------------------------------------ |
| `rust/app/`                          | egui 桌面界面、地图、表格和命令行    |
| `rust/core/`                         | 信号解析、进路分析、接口、码位和审计 |
| `rust/updater/`                      | 更新检查、校验、安装与回滚           |
| `assets/`                            | 应用图标                             |
| `scripts/`                           | Rust 发布、打包与验证脚本            |
| `scripts/reference/`                 | 兼容性测试参考解码器                 |
| `.github/workflows/rust-release.yml` | 跨平台构建与发布                     |
