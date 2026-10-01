# Linux 下 Qt 平台插件加载失败排查

本文记录 PySide6 GUI 在 Linux 上启动时报
`Could not load the Qt platform plugin "xcb"` 的原因与排查方法。
Windows / macOS 不会遇到本问题。

## 现象

在 Ubuntu 24.04 上直接运行：

```bash
.venv/bin/python download_his_track_replay_track/download_histrack_lts.py
```

得到：

```text
qt.qpa.plugin: From 6.5.0, xcb-cursor0 or libxcb-cursor0 is needed to load the Qt xcb platform plugin.
qt.qpa.plugin: Could not load the Qt platform plugin "xcb" in "" even though it was found.
This application failed to start because no Qt platform plugin could be initialized.
Available platform plugins are: offscreen, vkkhrdisplay, vnc, eglfs, linuxfb,
  wayland-brcm, wayland-egl, wayland, minimalegl, minimal, xcb.
Aborted (core dumped)
```

## 原因

PySide6 的 Linux wheel **不包含系统库**，Qt 平台插件（`libqxcb.so`）依赖一批由
发行版提供的共享库。Ubuntu 默认不安装 `libxcb-cursor0`，而它是 **Qt 6.5+ 新增
的硬性依赖**（Qt 6.5 起 xcb 插件会调用 `xcb_cursor_library_init`）。

本仓库 `.venv` 中的实际缺口（用 `ldd` 确认）：

```text
libxcb-cursor.so.0 => not found     被 libqxcb.so、libQt6XcbQpa.so.6、
                                    libqxcb-egl-integration.so、
                                    libqxcb-glx-integration.so 需要
```

## 注意：那句提示并不总是准确的

Qt 打印的 `xcb-cursor0 or libxcb-cursor0 is needed` 是它对「xcb 初始化失败」
的**统一文案**，并非总是精确指向真正缺的库。以下情况也会打印同一句话：

- 缺少 `DISPLAY` / `WAYLAND_DISPLAY`（纯 SSH 会话、未连接显示服务）
- 缺少其它 xcb 组件（如 `libxcb-shape0`、`libxkbcommon-x11-0`）

区分方法：用 `QT_DEBUG_PLUGINS=1` 运行，看插件是否真的加载成功：

```bash
QT_QPA_PLATFORM=xcb QT_DEBUG_PLUGINS=1 .venv/bin/python -c \
  "from PySide6.QtGui import QGuiApplication; QGuiApplication([])" 2>&1 | \
  grep -iE "loaded library|could not connect|not found"
```

- 出现 `libqxcb.so" loaded library` + `could not connect to display`
  → 插件已加载，问题在**显示服务**，不是缺库。
- 出现 `Cannot load library ... libxcb-cursor.so.0: cannot open shared object file`
  → 确实是**缺库**。

实测示例（本机无 DISPLAY 时）：

```text
qt.core.library: ".../platforms/libqxcb.so" loaded library
qt.qpa.xcb: could not connect to display          ← 真正原因
qt.qpa.plugin: From 6.5.0, xcb-cursor0 ...        ← 误导性提示
```

## 排查工具

仓库提供了诊断脚本，会列出真正缺失的库（已排除 Qt6 内部互相引用与可选的
数据库/合成器插件这类无关缺口）：

```bash
./scripts/check_qt_runtime.sh
```

输出示例：

```text
✗ 缺少以下系统库：

  libxcb-cursor.so.0           (被 libqxcb.so 需要)
  ...
```

## 修复方式一：安装系统包（推荐）

有 root 权限时最干净：

```bash
sudo apt install -y libxcb-cursor0
```

若还缺其它组件，一并安装：

```bash
sudo apt install -y libxcb-cursor0 libxkbcommon-x11-0 libxcb-icccm4 \
                    libxcb-keysyms1 libxcb-shape0 libxcb-randr0 \
                    libxcb-render-util0 libxcb-xinerama0 libegl1 libgl1
```

## 修复方式二：免 root（解包到项目内）

没有 sudo 权限时，可把包解到项目内并用 `LD_LIBRARY_PATH` 生效：

```bash
./scripts/setup_qt_libs.sh          # 下载并解包到 .qtlibs/
export LD_LIBRARY_PATH="$(pwd)/.qtlibs:$LD_LIBRARY_PATH"
.venv/bin/python download_his_track_replay_track/download_histrack_lts.py
```

或一步启动：

```bash
./scripts/setup_qt_libs.sh --run
```

`.qtlibs/` 已加入 `.gitignore`，属本机环境产物，不会入库。

> 该方式只对**源码运行**有效。打包后的 EXE 无法靠外部 `LD_LIBRARY_PATH`
> 生效（启动脚本已被编译进二进制），因此**分发 Linux 产物时必须把系统库
> 依赖写进说明**，让使用方自行安装 `libxcb-cursor0`。

## 验证修复

```bash
./scripts/check_qt_runtime.sh       # 应输出 ✓ Qt 平台插件依赖完整
```

修复后即可正常启动：

```bash
.venv/bin/python download_his_track_replay_track/download_histrack_lts.py
```

## 一个相关的验证细节

自动化验证 GUI 能否构造时，用 `offscreen` 平台可以绕开 xcb：

```bash
QT_QPA_PLATFORM=offscreen .venv/bin/python scripts/smoke_gui.py
```

但 `offscreen` **不会加载 `libqxcb.so`**，因此它无法暴露本问题。
要验证 xcb 链路，需在两种方式间选择：

- 有显示服务时：本机桌面会话直接运行。
- 无显示服务时：安装 `xvfb` 后用 `xvfb-run` 提供虚拟显示。

## 参考

- Qt 6.5 引入该提示的提交：[GUI: give more warning when can't load xcb since 6.5.0](https://invent.kde.org/davidedmundson/qtbase/-/commit/f7519a89d27de7e473bb864cb377aa679c619c0c)
- 同类误导性报错实例：[FreeCAD #31163 — missing libxcb-shape.so.0 / misleading Qt xcb-cursor error](https://github.com/FreeCAD/FreeCAD/issues/31163)
