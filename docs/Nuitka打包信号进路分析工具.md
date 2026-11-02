# Nuitka 多平台打包

## 快速开始

在 GitHub 仓库打开 **Actions → Multi-platform build → Run workflow**：

1. 选择分支，填写版本号（例如 `1.2.3`）。
2. 选择 `standalone`（默认目录版）、`onefile` 或 `both`。
3. 完成后在本次运行底部 **Artifacts** 下载各平台的压缩包与 `.sha256` 校验文件，保留期 14 天。

工作流文件为 `.github/workflows/build.yml`。手动触发前需将其提交到 GitHub 仓库默认分支。
GitHub 仓库为 `huerli/signal_replay_analysis_tool`；需将代码推送至该仓库后执行。

| 平台 | Runner | 架构 | 产物 |
| --- | --- | --- | --- |
| Windows | windows-2022 | x64 | ZIP，内含 EXE 与运行资源 |
| Linux | ubuntu-22.04 | x64 | tar.gz，保留执行权限与符号链接 |
| macOS | macos-15 | ARM64 / Apple Silicon | tar.gz，目录版或完整 .app |

各平台使用 Python 3.12 原生编译，Nuitka 不支持跨系统编译。
macOS 产物未做开发者证书签名和公证；未提供 Intel 或 universal 版本。
Linux 运行环境需兼容构建机的 glibc，并具备 Qt 系统库。

## 自动触发

- 手动 `workflow_dispatch`：可指定版本和模式。
- 推送 `v主版本.次版本.修订号` 标签（例如 `v1.2.3`）：三个平台构建目录版，版本取标签。
- 修改程序、测试、打包脚本、资源或工作流的 PR：执行测试和三个平台目录版构建，使用测试版本 `1.0.0`。

只上传 Actions Artifacts，不自动创建 GitHub Release。构建作业仅有 `contents: read` 权限。
每个平台先执行完整 unittest 测试与打包环境检查，再编译、归档、验证 SHA-256 并上传。
某个平台失败时其他平台继续执行；应检查三个作业均成功。

## 依赖与配置

`requirements-build.txt` 包含 GUI 依赖、Nuitka 与压缩依赖。
Linux 作业自动安装 C 编译工具、patchelf 和 Qt 所需系统库。
Windows 使用 Nuitka 下载的 MinGW64，macOS 使用 runner 自带的 clang。

平台辅助模块 `scripts/nuitka_platform.py` 随主仓提供（源于原 `his_common` 实现），
GitHub Actions 不拉取外部子模块，不需要 Gitee 仓库权限。

CI 显式使用 `--config-file config.example.ini`，随包文件命名仍为 `config.ini`。
不需要提交本地接口账号配置或设置 Secrets。使用者解压后可修改示例配置，填写实际端点。
地图、日志和分析输出均不参与打包。

## 本地构建

在目标系统的仓库根目录执行（Python 3.12，64 位）：

```bash
python -m pip install -r requirements-build.txt
python scripts/package_signal_replay_nuitka.py --check-only --config-file config.example.ini
python scripts/package_signal_replay_nuitka.py --mode standalone --version 1.2.3 --config-file config.example.ini
```

Linux / Debian / Ubuntu 构建前安装：

```bash
sudo apt-get install -y build-essential patchelf libgl1 libegl1 libxkbcommon-x11-0 libxcb-cursor0
```

本地默认使用仓库根的 `config.ini`；如要分发示例配置，显式使用 `--config-file config.example.ini`。
脚本不会自动安装 GUI 或系统依赖，`--install-nuitka` 仅在缺少 Nuitka 时自动安装 Nuitka。
构建中断可按 Ctrl+C，图形程序通过关闭窗口退出。

常用参数：

| 参数 | 说明 |
| --- | --- |
| `--target native/windows/macos/linux` | 默认本机；拒绝非本机目标 |
| `--mode onefile/standalone/both` | 本地默认 onefile；macOS 的 onefile 映射为 app bundle |
| `--version 1.2.3` | 指定版本；省略时从 `build_nuitka/version.json` 自动递增 |
| `--config-file PATH` | 选择随包配置，目标名固定为 config.ini |
| `--check-only` | 检查依赖、资源与工具，不编译 |
| `--clean` | 清理所选模式的旧构建目录，保留历史版本 |
| `--show-console` | 保留调试控制台 |
| `--python PATH` | 指定运行 Nuitka 的 Python |
| `--no-cache-copy` | 不复用已有 Nuitka 下载缓存 |

## 发布包结构

压缩包位于 `build_nuitka/signal_route_analyzer/release/`，例如：

```text
signal_route_analyzer_1.2.3_windows-x64_standalone.zip
signal_route_analyzer_1.2.3_linux-x64_standalone.tar.gz
signal_route_analyzer_1.2.3_macos-arm64_onefile.tar.gz
```

每个压缩包附带同名 `.sha256` 文件。解压后得到同名目录，包含完整程序及依赖、
`assets/`、`config.ini` 和 `version.txt`。目录版必须整体分发。
macOS app bundle 名为 `signal_route_gui.app`，显示应用名为 `signal_route_analyzer`。
Unix 请用支持保留权限及符号链接的工具解压 tar.gz。

版本记录仅在本次所选模式全部构建成功后保存；`--clean` 不重置版本。
指定版本可重复构建，同名的该平台/模式发布目录和压缩包会被替换。

## 排查

- 环境检查失败：查看具体缺少的 Python 模块、资源或构建工具。
- Qt xcb 插件加载失败：Linux 安装上面的 Qt 依赖，Windows 检查目录版的 Qt platforms 插件。
- 体积大或单文件启动慢：使用 `standalone`。
- 原有 cx_Freeze 入口仍可使用 `python setup.py build`；GitHub 工作流统一使用 Nuitka。
