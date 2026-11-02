# 从 his_common/nuitka_platform.py 收入的本项目打包辅助模块。
# CI 无需访问外部子模块；平台行为的修改在本仓库审查和验证。
"""Nuitka 打包的平台差异处理。

三个 package_*_nuitka.py 脚本共用本模块。Nuitka **不能交叉编译**：Windows
的 .exe 必须在 Windows 上生成，macOS 的 .app 必须在 macOS 上生成，因此这
里的职责不是「跨平台编译」，而是让同一份脚本在三个原生系统上各自工作。

涉及的平台差异：

================  ==================  ====================  ==================
关注点            Windows             macOS                 Linux
================  ==================  ====================  ==================
编译器            --mingw64（自动下载） 系统 clang             系统 gcc
可执行文件后缀     .exe                无（.app 是目录）       无
图标              --windows-icon-from-ico  --macos-app-icon     无（随桌面环境）
控制台            --windows-console-mode   --macos-app-console-mode 无此开关
产物形态          单文件 .exe          --mode=app 出 .app       单文件 ELF
================  ==================  ====================  ==================
"""

from __future__ import annotations

from dataclasses import dataclass
import sys

# 支持的目标平台。值同时用作 --target 的取值与发布包命名。
TARGET_WINDOWS = "windows"
TARGET_MACOS = "macos"
TARGET_LINUX = "linux"

ALL_TARGETS = (TARGET_WINDOWS, TARGET_MACOS, TARGET_LINUX)


@dataclass(frozen=True)
class PlatformProfile:
    """当前构建目标平台的差异集合。"""

    target: str
    #: 可执行文件后缀，Windows 为 ".exe"，其余为空
    executable_suffix: str
    #: 发布包后缀，用于 release 目录命名与压缩
    archive_suffix: str
    #: 供构建脚本展示的平台描述
    description: str

    @property
    def is_windows(self) -> bool:
        return self.target == TARGET_WINDOWS

    @property
    def is_macos(self) -> bool:
        return self.target == TARGET_MACOS

    @property
    def is_linux(self) -> bool:
        return self.target == TARGET_LINUX


PROFILES = {
    TARGET_WINDOWS: PlatformProfile(
        target=TARGET_WINDOWS,
        executable_suffix=".exe",
        archive_suffix="windows-x64",
        description="Windows x64",
    ),
    TARGET_MACOS: PlatformProfile(
        target=TARGET_MACOS,
        executable_suffix="",
        archive_suffix="macos",
        description="macOS",
    ),
    TARGET_LINUX: PlatformProfile(
        target=TARGET_LINUX,
        executable_suffix="",
        archive_suffix="linux-x64",
        description="Linux x64",
    ),
}


def native_target() -> str:
    """把当前解释器所在平台映射为构建目标。

    只有在这三个平台上才能真正产出对应产物；其它平台（如 FreeBSD）即使
    能装 Nuitka 也没有验证过，这里一并拒绝。
    """
    if sys.platform == "win32":
        return TARGET_WINDOWS
    if sys.platform == "darwin":
        return TARGET_MACOS
    if sys.platform.startswith("linux"):
        return TARGET_LINUX
    raise SystemExit(
        f"不支持的构建平台：{sys.platform}。"
        f"Nuitka 无法交叉编译，请在 {', '.join(ALL_TARGETS)} 之一上运行。"
    )


def resolve_target(requested: str | None) -> PlatformProfile:
    """校验并解析构建目标。

    请求的目标与当前平台不一致时直接报错：Nuitka 不能交叉编译，继续下去只
    会在链接阶段以难以理解的方式失败，不如提前说清楚。
    """
    native = native_target()
    if requested is None or requested == "native":
        return PROFILES[native]

    if requested not in PROFILES:
        raise SystemExit(
            f"未知的构建目标：{requested}。可选：native, {', '.join(ALL_TARGETS)}")

    if requested != native:
        raise SystemExit(
            f"无法交叉编译：当前平台是 {native}，但请求构建 {requested}。\n"
            f"  Nuitka 不支持交叉编译——{requested} 的产物必须在 {requested} "
            f"系统上生成。\n"
            f"  请在目标系统上直接运行本脚本（不加 --target 即为本机平台）。"
        )
    return PROFILES[requested]


def target_help() -> str:
    """--target 参数的帮助文本，动态反映当前平台。"""
    try:
        native = native_target()
    except SystemExit:
        native = "未知"
    return (
        f"构建目标平台，默认 native（当前 {native}）。"
        f"Nuitka 不能交叉编译，指定非本机平台会直接报错。"
    )


def compiler_arguments(profile: PlatformProfile) -> list[str]:
    """按平台返回编译器相关参数。"""
    if profile.is_windows:
        # 使用 Nuitka 自动下载的 64 位 MinGW 工具链。
        return ["--mingw64"]
    # macOS 用系统 clang，Linux 用系统 gcc，都不需要额外指定。
    return []


def compilation_mode_arguments(profile: PlatformProfile, mode: str) -> list[str]:
    """映射项目构建模式到 Nuitka 原生模式参数。

    项目把发布类型称为 onefile；Nuitka 在 macOS 上应使用 app 模式，才能
    生成完整的 .app bundle（Contents/MacOS、Info.plist 和依赖库）。
    """
    if profile.is_macos and mode == "onefile":
        return ["--mode=app"]
    return [f"--{mode}"]


def console_arguments(profile: PlatformProfile, *, show_console: bool) -> list[str]:
    """按平台返回控制台窗口相关参数。

    Windows 与 macOS 有对应的开关；Linux 上没有控制台窗口的概念，
    由启动方式决定，因此返回空列表。
    """
    console_mode = "force" if show_console else "disable"
    if profile.is_windows:
        return [f"--windows-console-mode={console_mode}"]
    if profile.is_macos:
        return [f"--macos-app-console-mode={console_mode}"]
    return []


def icon_arguments(profile: PlatformProfile, base_path) -> list[str]:
    """按平台选择图标参数。

    base_path 为不含后缀的图标路径（如 download_his_track_replay_track/assets/xxx_icon）。
    Windows 用 .ico，macOS 用 .icns；Linux 不把图标嵌入可执行文件，图标由
    桌面环境的 .desktop 文件指定，因此返回空列表。
    """
    if profile.is_windows:
        icon = base_path.with_suffix(".ico")
        return [f"--windows-icon-from-ico={icon}"] if icon.is_file() else []
    if profile.is_macos:
        icon = base_path.with_suffix(".icns")
        return [f"--macos-app-icon={icon}"] if icon.is_file() else []
    return []


def macos_app_bundle_arguments(
        profile: PlatformProfile, *, app_name: str, mode: str) -> list[str]:
    """macOS app 模式使用应用名称生成 bundle 元数据。

    ``compilation_mode_arguments`` 已把项目的 onefile 发布类型映射为 Nuitka
    的 ``--mode=app``；此处只补充 bundle 名称，不能再传已废弃的模式开关。
    """
    if not profile.is_macos or mode != "onefile":
        return []
    return [f"--macos-app-name={app_name}"]


def expected_executable_path(
        profile: PlatformProfile,
        mode: str,
        output_directory,
        *,
        executable_name: str,
        dist_name: str,
):
    """按平台与构建模式推导 Nuitka 的产物路径。"""
    if mode == "onefile":
        if profile.is_macos:
            # macOS 的 Nuitka app mode 产出的是完整 .app 目录。
            return output_directory / f"{executable_name}.app"
        return output_directory / f"{executable_name}{profile.executable_suffix}"
    return output_directory / f"{dist_name}.dist" / (
        f"{executable_name}{profile.executable_suffix}")


def archive_name(executable_base: str, version: str, profile: PlatformProfile) -> str:
    """发布压缩包的文件名。"""
    return f"{executable_base}_{version}_{profile.archive_suffix}.zip"


def archive_format() -> str:
    """发布压缩包格式。

    统一用 zip：三个平台都能直接解开，且 Python 标准库自带写入支持
    （tar.gz 在 Windows 上解压体验较差）。
    """
    return "zip"


def describe_runtime_dependencies(profile: PlatformProfile) -> list[str]:
    """返回该平台分发时需要告知使用方的运行时依赖说明。"""
    if not profile.is_linux:
        return []
    return [
        "Linux 产物依赖系统 Qt 库。目标机器需安装：",
        "  sudo apt install -y libxcb-cursor0 libxkbcommon-x11-0 libgl1 libegl1",
        "缺少 libxcb-cursor0（Qt 6.5+ 新增硬性依赖）会导致启动即报",
        "  Could not load the Qt platform plugin \"xcb\"",
        "排查脚本：./scripts/check_qt_runtime.sh",
    ]


def is_native(profile: PlatformProfile) -> bool:
    """当前是否在本机平台构建（用于提示未验证的路径）。"""
    try:
        return native_target() == profile.target
    except SystemExit:
        return False


#: 免 root 补齐的构建工具目录（patchelf 等），由 bootstrap_linux_build_tools
#: 提供。存在时加入 PATH，避免构建因缺工具而失败。
BUILD_TOOLS_DIRNAME = ".buildtools"


def linux_required_tools() -> tuple[str, ...]:
    """Linux 上构建 standalone/onefile 必需的外部工具。

    Nuitka 在 Linux 上需要 patchelf 改写 ELF 的 rpath，缺失时会直接
    FATAL 退出（"standalone mode on Linux requires 'patchelf'"）。
    它不在 Ubuntu 默认安装里。
    """
    return ("patchelf",)


def missing_linux_tools(project_root=None) -> list[str]:
    """返回缺失的 Linux 构建工具。

    同时检查系统 PATH 与项目内 .buildtools/bin：后者是 bootstrap_build_tools.sh
    免 root 解包出来的，构建时会被加入 PATH，因此存在即视为可用。
    """
    if not sys.platform.startswith("linux"):
        return []
    from shutil import which

    local_dir = None
    if project_root is not None:
        from pathlib import Path as _Path

        candidate = _Path(project_root) / BUILD_TOOLS_DIRNAME / "bin"
        if candidate.is_dir():
            local_dir = candidate

    missing = []
    for name in linux_required_tools():
        if which(name) is not None:
            continue
        if local_dir is not None and (local_dir / name).is_file():
            continue
        missing.append(name)
    return missing


def local_build_tools_dir(project_root) -> str:
    """项目内免 root 工具目录的绝对路径。"""
    return str((project_root / BUILD_TOOLS_DIRNAME / "bin").resolve())


def apply_build_environment(env, project_root) -> dict:
    """把项目内免 root 工具加入 PATH，供 Nuitka 查找外部工具。

    同时把 .qtlibs（若存在，由 setup_qt_libs.sh 生成）加入 LD_LIBRARY_PATH：
    构建期 Nuitka 需要用 patchelf/ldd 解析 Qt 依赖，路径不全可能误判。
    """
    from os import environ, pathsep
    from pathlib import Path as _Path

    tools_dir = _Path(local_build_tools_dir(project_root))
    if tools_dir.is_dir():
        env["PATH"] = str(tools_dir) + pathsep + env.get("PATH", "")

    qt_libs = (_Path(project_root) / ".qtlibs").resolve()
    if qt_libs.is_dir():
        existing = env.get("LD_LIBRARY_PATH", "")
        env["LD_LIBRARY_PATH"] = (
            str(qt_libs) + (pathsep + existing if existing else "")
        )
    return env


def build_tools_hint(project_root) -> list[str]:
    """缺工具时给出的补救说明。"""
    missing = missing_linux_tools(project_root)
    if not missing:
        return []
    tools = " ".join(missing)
    return [
        f"检测到缺少构建工具：{tools}",
        "  Ubuntu/Debian 系统包安装：",
        f"    sudo apt install -y {tools}",
        "  免 root 方案（解包到项目内）：",
        "    ./scripts/bootstrap_build_tools.sh",
    ]
