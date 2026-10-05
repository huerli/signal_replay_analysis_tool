# 使用 Nuitka 打包铁路信号进路分析器

本文说明如何在 Windows x64 环境中，把 `signal_replay&analysis_tool/signal_route_gui.py` 打包为可执行程序。命令均在本仓库根目录（目录名 `signal_replay&analysis_tool`，PowerShell 里含 `&` 的路径要用引号）中运行。

> 前置条件：① 克隆后先执行 `git submodule update --init`（`scripts/` 依赖 `his_common` 子模块里的 `nuitka_platform.py`）；② 在仓库根放一份 `config.ini`（接口端点配置，模板见 `config.example.ini`），否则脚本会以「缺少打包所需文件」退出。

## 1. 准备环境

分析器基于 **PySide6**（不是 PyQt5），构建前确认当前 Python 能导入它：

```powershell
python --version
python -c "import PySide6, PySide6.QtWidgets; print('PySide6 可用')"
python -m nuitka --version
```

Nuitka 未安装时可用 `--install-nuitka` 参数交给脚本自动安装。

## 2. 快速构建脚本

仓库提供了 `scripts/package_signal_replay_nuitka.py`：

```powershell
python scripts\package_signal_replay_nuitka.py
```

常用参数：

```powershell
# 只检查 Python、PySide6、Nuitka、本地模块和资源
python scripts\package_signal_replay_nuitka.py --check-only

# 构建便于排查 Qt 插件/DLL 问题的目录版
python scripts\package_signal_replay_nuitka.py --mode standalone

# 同时构建目录版和单文件版，并清理旧产物
python scripts\package_signal_replay_nuitka.py --mode both --clean

# Nuitka 未安装时自动安装
python scripts\package_signal_replay_nuitka.py --install-nuitka

# 保留控制台窗口，便于查看启动期错误
python scripts\package_signal_replay_nuitka.py --show-console

# 不从 Nuitka 默认缓存复用已下载的编译器（默认会自动复用）
python scripts\package_signal_replay_nuitka.py --no-cache-copy

# 指定其他 Python 环境
python scripts\package_signal_replay_nuitka.py `
  --python "C:\Python312\python.exe"
```

## 3. 产物结构

单文件版（默认）：

```text
build_nuitka\signal_route_analyzer\onefile\signal_route_analyzer.exe   ← 构建中间产物
build_nuitka\signal_route_analyzer\release\signal_route_analyzer_1.0.0\  ← 可分发目录
  ├─ signal_route_analyzer.exe
  ├─ version.txt                       (1.0.0)
  ├─ assets\signal_analyzer_icon.ico   （窗口图标）
  └─ config.ini                        （接口端点配置）
```

目录版：

```text
build_nuitka\signal_route_analyzer\standalone\signal_route_gui.dist\signal_route_analyzer.exe
```

目录版必须整体分发，不能只复制其中的 EXE。

## 4. 版本号

每次编译都会把版本号写入版本目录下的 `version.txt`：首次为 `1.0.0`，之后每次编译修订号 +1（`1.0.0` → `1.0.1` → …），产物目录名随之变化，历史版本保留在 `release\` 下。同名版本目录若已存在会先清理再重建。

版本记录保存在 `build_nuitka\version.json`（`key` 为 `signal_route_analyzer`，与轨迹回放/轨迹获取两个工具互不影响），因此 `--clean` 或手动删除产物目录都不会重置版本号；删除该文件即从 `1.0.0` 重新开始。构建失败时不会写入 `version.txt`，也不消耗版本号。

## 5. 纳入的本地模块与数据文件

入口脚本同级的两个模块通过 `--include-module` 显式收集：

- `signal_route_extractor`
- `signal_route_map`

脚本会把 `signal_replay&analysis_tool` 目录加进 `PYTHONPATH`，保证 Nuitka 能解析这两个模块（它们不在包里，是入口脚本的同级文件）。

数据文件同时打进包并复制到发布目录：

| 数据 | 打包参数 | 运行时查找位置 |
|---|---|---|
| `signal_replay&analysis_tool\assets` | `--include-data-dir=…\assets=assets` | `signal_route_gui.application_icon_path()` 用 `__file__` 所在目录找 `assets\signal_analyzer_icon.ico` |
| 仓库根 `config.ini` | `--include-data-files=…\config.ini=config.ini` | `signal_route_extractor.load_history_signal_endpoints()` 依次在 `Path.cwd()`、`__file__` 上级目录、`sys.executable` 同级目录查找 |

打进包可覆盖 onefile 解压目录的情况，发布目录里再各放一份可覆盖"双击 EXE、工作目录即 EXE 目录"的情况。

`signal_replay&analysis_tool\map`（`*.map` 站场文件）、`log`、`signal_route_output` 都是运行期由用户在界面里选择的数据/输出目录，不参与打包。

## 6. 参数说明

- `--mode`：`onefile`（默认）、`standalone` 或 `both`。
- `--python`：执行 Nuitka 的解释器，默认当前解释器。
- `--clean`：构建前清理所选模式的旧产物。
- `--no-cache-copy`：不把 Nuitka 默认缓存里已下载的编译器等内容复制到项目缓存。
- Nuitka 侧固定参数：`--mingw64`、`--assume-yes-for-downloads`、`--update-check=never`、`--enable-plugin=pyside6`、`--windows-console-mode=disable`（`--show-console` 时改为 `force`）。

## 7. 缓存复用

脚本把 `NUITKA_CACHE_DIR` 固定为 `build_nuitka\cache`，并在构建前把 Nuitka 默认缓存（`%LOCALAPPDATA%\Nuitka\Nuitka\Cache`）中已下载的 64 位 GCC 和 dependency walker 复制过去复用，避免同一台机器因为缓存目录不同而重复下载约 267 MB 的工具链：只复制目标缺失的条目，同一磁盘用硬链接（几乎瞬时、不额外占盘），跨盘才真实复制。确实需要 Nuitka 自行下载时，加 `--no-cache-copy`。

## 8. 常见问题

### 找不到 Qt platform plugin

确认构建命令里保留了 `--enable-plugin=pyside6`。排查时先构建目录版，检查 `.dist\PySide6\plugins\platforms\qwindows.dll` 是否存在。

### EXE 启动后没有图标，或读不到接口端点配置

说明 `assets`/`config.ini` 没有跟着走。单文件版请确认使用的是 `release\signal_route_analyzer_<版本>\` 目录（EXE 与 `assets`、`config.ini` 同级），或检查构建命令里是否包含 `--include-data-dir` 与 `--include-data-files`。

### 体积大、启动慢

PySide6 自带完整 Qt 运行库，单文件版还要在首次启动时解压到临时目录，因此体积和启动时间都明显大于轨迹回放工具。对启动时间敏感时改用目录版。

### 日志反复提示下载 64 位 GCC / 系统 MinGW 被忽略

系统 `C:\MinGW\bin\gcc.exe` 若是 32 位（`gcc -dumpmachine` 输出 `mingw32`），与 64 位 Python 不匹配，Nuitka 会忽略它并使用缓存里的 winlibs 64 位工具链（日志中的 `Version C compiler: gcc (15.2.0)`）。打包脚本会在构建前自动复用默认缓存中已下载的内容，不会重复下载 267 MB；`--no-cache-copy` 可关闭该行为。

### 日志显示 `commercial grade 'not installed'`

这是 Nuitka 在提示未安装其付费商业版（Nuitka Commercial），开源版固定如此，不影响构建，也不是 Python 依赖缺失。

### 还想继续用 cx_Freeze

`signal_replay&analysis_tool\setup.py` 保持不变，仍可用 `python setup.py build` 走 cx_Freeze 流程；Nuitka 脚本只是并存的一种构建方式。

## 9. 清理构建文件

确认不再需要构建缓存和产物后，可在仓库根目录执行：

```powershell
Remove-Item -LiteralPath .\build_nuitka -Recurse -Force
```
