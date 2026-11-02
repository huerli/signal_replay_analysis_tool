"""使用 Nuitka 打包铁路信号进路分析器（signal_replay&analysis_tool）。

本脚本可在 Windows / macOS / Linux 上直接运行，产出本机平台的产物。
Nuitka 不支持交叉编译，指定非本机 --target 会直接报错。
"""

from __future__ import annotations

import argparse
import json
import hashlib
import platform
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

# 允许直接以 `python scripts/package_xxx.py` 运行：此时脚本目录不一定在
# sys.path 上，需要显式加入仓库根目录才能导入 scripts 中的
# 平台差异模块（随主仓库提供，不依赖外部子模块）。
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from scripts import nuitka_platform as np  # noqa: E402


PROJECT_ROOT = Path(__file__).resolve().parents[1]
APP_DIRECTORY = PROJECT_ROOT
ENTRY_SCRIPT = APP_DIRECTORY / "signal_route_gui.py"
ASSETS_DIRECTORY = APP_DIRECTORY / "assets"
#: 不含后缀的图标路径。按平台自动选 .ico / .icns，Linux 不嵌图标。
ICON_BASE = ASSETS_DIRECTORY / "signal_analyzer_icon"
SHARED_CONFIG_FILE = PROJECT_ROOT / "config.ini"
BUILD_ROOT = PROJECT_ROOT / "build_nuitka" / "signal_route_analyzer"
CACHE_DIRECTORY = PROJECT_ROOT / "build_nuitka" / "cache"
#: 不含后缀的可执行文件名。Windows 会补 .exe，Linux 无后缀。
EXECUTABLE_BASE = "signal_route_analyzer"
#: 当前构建目标平台，由 main() 依据 --target 设定。
PROFILE: np.PlatformProfile = (
    np.PROFILES[np.TARGET_WINDOWS] if sys.platform == "win32"
    else np.PROFILES[np.TARGET_MACOS] if sys.platform == "darwin"
    else np.PROFILES[np.TARGET_LINUX]
)
RELEASE_DIRECTORY = BUILD_ROOT / "release"


def executable_name() -> str:
    """当前平台的可执行文件名（含后缀）。"""
    return f"{EXECUTABLE_BASE}{PROFILE.executable_suffix}"

# 入口脚本同级的本地模块。显式列出可覆盖函数内导入，
# 也让后续代码调整时的打包范围更直观。
LOCAL_MODULES = (
    "signal_route_extractor",
    "signal_route_map",
    "raw_signal_decode",
    "interop_record",
    "full_signal_table",
    "map_digit_relation",
    "tyd_digit_parser",
    "export_digit_code_map",
)

# 信号进路分析器运行时会用 __file__ 所在目录查找窗口图标；extractor 也会在
# 同级目录里找 config.ini。这两个资源必须作为数据文件打进包里：
# onefile 解压后 __file__ 指向解压目录，随包数据刚好在同处；standalone 的
# .dist 目录同理。发布目录里再各放一份，双击 EXE 运行时也能命中。
DATA_DIRECTORIES = ((ASSETS_DIRECTORY, Path("assets")),)
DATA_FILES = ((SHARED_CONFIG_FILE, Path("config.ini")),)

# 每次编译自动递增的版本号。状态文件放在构建目录里，--clean 重建
# release 目录时不会把版本号冲掉。
VERSION_STATE_FILE = PROJECT_ROOT / "build_nuitka" / "version.json"
VERSION_KEY = "signal_route_analyzer"
INITIAL_VERSION = "1.0.0"


def configure_console_encoding() -> None:
    """让 Windows 终端和构建日志稳定显示中文。"""
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            reconfigure(encoding="utf-8", errors="replace")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "使用 Nuitka 构建 signal_route_gui.py "
            "的 Windows / macOS / Linux 原生产物。"
        )
    )
    parser.add_argument(
        "--target",
        choices=("native",) + np.ALL_TARGETS,
        default="native",
        help=np.target_help(),
    )
    parser.add_argument(
        "--mode",
        choices=("onefile", "standalone", "both"),
        default="onefile",
        help="构建类型，默认 onefile。",
    )
    parser.add_argument(
        "--python",
        default=sys.executable,
        dest="python_executable",
        help="执行 Nuitka 的 Python 路径，默认使用当前解释器。",
    )
    parser.add_argument(
        "--install-nuitka",
        action="store_true",
        help="当前 Python 未安装 Nuitka 时自动安装。",
    )
    parser.add_argument(
        "--clean",
        action="store_true",
        help="构建前清理所选模式的旧产物。",
    )
    parser.add_argument(
        "--check-only",
        action="store_true",
        help="只检查环境、依赖和资源，不执行构建。",
    )
    parser.add_argument(
        "--no-cache-copy",
        action="store_true",
        dest="no_cache_copy",
        help="不从 Nuitka 默认缓存复用已下载的编译器等内容。",
    )
    parser.add_argument(
        "--show-console",
        action="store_true",
        help="构建保留控制台窗口的调试版本。",
    )
    parser.add_argument("--version", help="指定发布版本（例如 1.2.3），默认自动递增。")
    parser.add_argument("--config-file", type=Path, default=SHARED_CONFIG_FILE,
                        help="打包配置文件，CI 应指定 config.example.ini。")
    args = parser.parse_args()
    if args.version and not re.fullmatch(r"\d+\.\d+\.\d+", args.version):
        parser.error("--version 必须为 主版本.次版本.修订号")
    return args


def run_python(
    python_executable: str,
    arguments: list[str],
    *,
    env: dict[str, str],
) -> None:
    command = [python_executable, *arguments]
    try:
        subprocess.run(command, cwd=PROJECT_ROOT, env=env, check=True)
    except FileNotFoundError as exc:
        raise SystemExit(f"找不到 Python：{python_executable}") from exc
    except subprocess.CalledProcessError as exc:
        raise SystemExit(f"命令执行失败，退出码：{exc.returncode}") from exc


def python_module_exists(
    python_executable: str,
    module_name: str,
    *,
    env: dict[str, str],
) -> bool:
    result = subprocess.run(
        [
            python_executable,
            "-c",
            (
                "import importlib.util, sys; "
                f"sys.exit(0 if importlib.util.find_spec({module_name!r}) else 1)"
            ),
        ],
        cwd=PROJECT_ROOT,
        env=env,
        check=False,
    )
    return result.returncode == 0


def validate_project_files() -> None:
    missing: list[Path] = []
    if not ENTRY_SCRIPT.is_file():
        missing.append(ENTRY_SCRIPT)
    # 图标按平台选 .ico / .icns；Linux 不使用图标，两项都不存在也不阻塞。
    if not PROFILE.is_linux:
        icon = ICON_BASE.with_suffix(".ico" if PROFILE.is_windows else ".icns")
        if not icon.is_file():
            missing.append(icon)
    for module_name in LOCAL_MODULES:
        module_file = APP_DIRECTORY / f"{module_name}.py"
        if not module_file.is_file():
            missing.append(module_file)
    for source, _target in (*DATA_DIRECTORIES, *DATA_FILES):
        if not source.exists():
            missing.append(source)
    if missing:
        details = "\n".join(f"  - {path}" for path in missing)
        raise SystemExit(f"缺少打包所需文件：\n{details}")


def ensure_inside_build_root(path: Path) -> Path:
    build_root = BUILD_ROOT.resolve()
    target = path.resolve()
    if target == build_root or not target.is_relative_to(build_root):
        raise SystemExit(f"拒绝修改构建目录之外的路径：{target}")
    return target


def remove_build_directory(directory: Path) -> None:
    if not directory.exists():
        return
    try:
        shutil.rmtree(ensure_inside_build_root(directory))
    except PermissionError as exc:
        raise SystemExit(
            f"无法清理构建目录，可能仍有打包程序正在运行：{directory}"
        ) from exc


def default_nuitka_cache_directory() -> Path | None:
    """返回 Nuitka 未指定缓存目录时使用的缓存位置（存在才返回）。"""
    candidates: list[Path] = []
    configured = os.environ.get("NUITKA_CACHE_DIR")
    if configured:
        candidates.append(Path(configured))
    local_appdata = os.environ.get("LOCALAPPDATA")
    if local_appdata:
        candidates.append(Path(local_appdata) / "Nuitka" / "Nuitka" / "Cache")
    for candidate in candidates:
        if candidate.is_dir():
            return candidate
    return None


def _same_volume(first: Path, second: Path) -> bool:
    first_drive = os.path.splitdrive(str(first.resolve()))[0]
    second_drive = os.path.splitdrive(str(second.resolve()))[0]
    return first_drive.lower() == second_drive.lower()


def _copy_cache_tree(source: Path, destination: Path) -> None:
    """同盘时用硬链接复制（几乎瞬时且不额外占盘），否则真实复制。"""
    if _same_volume(source, destination):
        try:
            shutil.copytree(source, destination, copy_function=os.link)
            return
        except OSError:
            shutil.rmtree(destination, ignore_errors=True)
    shutil.copytree(source, destination)


def reuse_nuitka_download_cache(
    *,
    destination: Path = CACHE_DIRECTORY,
    source: Path | None = None,
    enabled: bool = True,
) -> list[Path]:
    """把默认缓存里已下载的内容复制进项目缓存，避免 Nuitka 重复下载。

    Nuitka 下载的东西（winlibs 64 位 GCC、dependency walker 等）都放在缓存
    目录的 downloads 子目录下，体积很大：一个 GCC 压缩包约 267 MB、解压后约
    1.2 GB。之前按默认缓存构建过的机器，这里逐项复制即可复用，省掉重新下载。
    只复制目标缺失的条目，返回本次复制的目标路径列表。
    """
    if not enabled:
        return []
    origin = source if source is not None else default_nuitka_cache_directory()
    if origin is None or not origin.is_dir():
        return []
    if origin.resolve() == destination.resolve():
        return []
    downloads = origin / "downloads"
    if not downloads.is_dir():
        return []

    copied: list[Path] = []
    destination_downloads = destination / "downloads"
    for entry in sorted(downloads.iterdir()):
        target = destination_downloads / entry.name
        if target.exists():
            continue
        destination_downloads.mkdir(parents=True, exist_ok=True)
        if entry.is_dir():
            _copy_cache_tree(entry, target)
        else:
            shutil.copy2(entry, target)
        copied.append(target)
    return copied


def reuse_cache_or_report(disabled: bool) -> None:
    """构建前复用默认缓存里已下载的内容，并输出可见的结果。"""
    if disabled:
        print("已按 --no-cache-copy 跳过缓存复用，Nuitka 会自行下载所需内容。")
        return
    origin = default_nuitka_cache_directory()
    if origin is None:
        print("未找到 Nuitka 默认缓存，首次构建需要下载 64 位 GCC 工具链。")
        return
    copied = reuse_nuitka_download_cache(source=origin)
    if not copied:
        print(f"默认缓存 {origin} 中没有需要复用的下载内容。")
        return
    print("已从默认缓存复用以下下载内容，无需重新下载：")
    for target in copied:
        print(f"  - {target}")


def load_version_state() -> dict:
    """读取各产物的版本记录；文件缺失或损坏时按空记录处理。"""
    if not VERSION_STATE_FILE.is_file():
        return {}
    try:
        with VERSION_STATE_FILE.open("r", encoding="utf-8") as handle:
            state = json.load(handle)
    except (OSError, json.JSONDecodeError):
        return {}
    return state if isinstance(state, dict) else {}


def next_version(current: str) -> str:
    """按 主版本.次版本.修订号 递增修订号，格式异常时回到 1.0.0。"""
    match = re.fullmatch(r"\s*(\d+)\.(\d+)\.(\d+)\s*", current or "")
    if match is None:
        return INITIAL_VERSION
    major, minor, patch = (int(part) for part in match.groups())
    return f"{major}.{minor}.{patch + 1}"


def current_version() -> str:
    """本次构建使用的版本号：首次构建为 1.0.0，之后每次编译 +1。"""
    saved = load_version_state().get(VERSION_KEY)
    if not isinstance(saved, str) or not saved.strip():
        return INITIAL_VERSION
    return next_version(saved)


def save_version_state(version: str) -> None:
    """构建成功后写回版本号；构建失败时不消耗版本号。"""
    state = load_version_state()
    state[VERSION_KEY] = version
    VERSION_STATE_FILE.parent.mkdir(parents=True, exist_ok=True)
    with VERSION_STATE_FILE.open("w", encoding="utf-8") as handle:
        json.dump(state, handle, indent=2, ensure_ascii=False)
        handle.write("\n")


def write_release_version(release_directory: Path, version: str) -> Path:
    """在 release 目录下写出 version.txt。"""
    version_file = release_directory / "version.txt"
    version_file.write_text(f"{version}\n", encoding="utf-8")
    return version_file


def copy_runtime_resources(output_directory: Path) -> None:
    """复制程序按 EXE 同级路径读取的图标资源和 config.ini。"""
    for source, relative_target in DATA_DIRECTORIES:
        destination = ensure_inside_build_root(output_directory / relative_target)
        if destination.exists():
            shutil.rmtree(destination)
        shutil.copytree(source, destination)
    for source, relative_target in DATA_FILES:
        destination = ensure_inside_build_root(output_directory / relative_target)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)


def expected_executable(mode: str, output_directory: Path) -> Path:
    if PROFILE.is_macos and mode == "onefile":
        return output_directory / f"{ENTRY_SCRIPT.stem}.app"
    return np.expected_executable_path(
        PROFILE,
        mode,
        output_directory,
        executable_name=EXECUTABLE_BASE,
        dist_name="signal_route_gui",
    )


def build(
    mode: str,
    *,
    python_executable: str,
    env: dict[str, str],
    clean: bool,
    show_console: bool,
    version: str,
) -> None:
    output_directory = BUILD_ROOT / mode
    if clean:
        remove_build_directory(output_directory)
    output_directory.mkdir(parents=True, exist_ok=True)

    arguments = [
        "-m",
        "nuitka",
        *np.compilation_mode_arguments(PROFILE, mode),
        # ── 平台相关参数 ──────────────────────────────────────────
        *np.compiler_arguments(PROFILE),
        *(["--lto=no"] if PROFILE.is_windows else []),
        *np.console_arguments(PROFILE, show_console=show_console),
        *np.icon_arguments(PROFILE, ICON_BASE),
        *np.macos_app_bundle_arguments(
            PROFILE, app_name=EXECUTABLE_BASE, mode=mode),
        # ── 平台无关参数 ──────────────────────────────────────────
        "--assume-yes-for-downloads",
        # 构建不需要联网查询 Nuitka 新版本；关掉可省掉每次构建的
        # 「Update status」查询。
        "--update-check=never",
        # 界面与地图面板都基于 PySide6。
        "--enable-plugin=pyside6",
        f"--output-dir={output_directory}",
        f"--output-filename={EXECUTABLE_BASE}",
    ]
    for source, target in DATA_DIRECTORIES:
        arguments.append(f"--include-data-dir={source}={target.as_posix()}")
    for source, target in DATA_FILES:
        arguments.append(f"--include-data-files={source}={target.as_posix()}")
    arguments.extend(f"--include-module={name}" for name in LOCAL_MODULES)
    arguments.append(str(ENTRY_SCRIPT.relative_to(PROJECT_ROOT)))

    print(f"正在构建 {mode} 版本……", flush=True)
    run_python(python_executable, arguments, env=env)

    executable = expected_executable(mode, output_directory)
    if not executable.exists():
        raise SystemExit(f"Nuitka 未生成预期文件：{executable}")

    if executable.is_dir():
        size_mb = sum(
            item.stat().st_size for item in executable.rglob("*") if item.is_file()
        ) / (1024 * 1024)
    else:
        size_mb = executable.stat().st_size / (1024 * 1024)
    print(f"构建完成：{executable}（{size_mb:.2f} MB）")
    prepare_release(executable, mode=mode, version=version)


def prepare_release(executable: Path, *, mode: str, version: str) -> Path:
    """整理完整运行目录，归档并对最终压缩包生成 SHA-256。"""
    architecture = platform.machine().lower()
    architecture = {"amd64": "x64", "x86_64": "x64", "aarch64": "arm64"}.get(
        architecture, architecture)
    name = f"{EXECUTABLE_BASE}_{version}_{PROFILE.target}-{architecture}_{mode}"
    release = RELEASE_DIRECTORY / name
    remove_build_directory(release)
    release.mkdir(parents=True)
    if mode == "standalone":
        shutil.copytree(executable.parent, release, dirs_exist_ok=True, symlinks=True)
    elif executable.is_dir():
        shutil.copytree(executable, release / executable.name, symlinks=True)
    else:
        shutil.copy2(executable, release / executable.name)
    copy_runtime_resources(release)
    write_release_version(release, version)
    # tar 保留 Unix 可执行权限与 macOS bundle 内的符号链接。
    archive = Path(shutil.make_archive(
        str(RELEASE_DIRECTORY / name), "zip" if PROFILE.is_windows else "gztar",
        root_dir=RELEASE_DIRECTORY, base_dir=name))
    with archive.open("rb") as handle:
        digest = hashlib.file_digest(handle, "sha256").hexdigest()
    archive.with_name(archive.name + ".sha256").write_text(
        f"{digest}  {archive.name}\n", encoding="utf-8")
    print(f"可分发压缩包：{archive}")
    return archive


def main() -> int:
    global PROFILE, DATA_FILES

    configure_console_encoding()
    args = parse_args()
    # 非本机平台会在此直接报错：Nuitka 不能交叉编译。
    PROFILE = np.resolve_target(args.target)
    DATA_FILES = ((args.config_file.resolve(), Path("config.ini")),)
    validate_project_files()

    CACHE_DIRECTORY.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["NUITKA_CACHE_DIR"] = str(CACHE_DIRECTORY)
    env["PYTHONIOENCODING"] = "utf-8"
    # 把项目内免 root 工具（patchelf）与 Qt 库加入搜索路径。
    np.apply_build_environment(env, PROJECT_ROOT)
    # 入口脚本位于工具根目录，将该目录加入 PYTHONPATH
    # 以保证 --include-module 能解析到同级的 signal_route_*.py。
    existing_pythonpath = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = (
        f"{APP_DIRECTORY}{os.pathsep}{existing_pythonpath}"
        if existing_pythonpath
        else str(APP_DIRECTORY)
    )

    print(f"项目目录：{PROJECT_ROOT}")
    print(f"入口脚本：{ENTRY_SCRIPT}")
    print(f"Python：{args.python_executable}")
    print(f"构建目标：{PROFILE.description}（{PROFILE.target}）")
    print(f"可执行文件：{executable_name()}")

    hints = np.build_tools_hint(PROJECT_ROOT)
    if hints:
        for line in hints:
            print(line)
        raise SystemExit("缺少构建工具，请先按上面的提示安装。")

    run_python(args.python_executable, ["--version"], env=env)
    run_python(
        args.python_executable,
        [
            "-c",
            (
                "import struct; "
                "assert struct.calcsize('P') == 8, '需要 64 位 Python'; "
                "import PySide6, PySide6.QtCore, PySide6.QtGui, PySide6.QtWidgets; "
                "print('PySide6 可用')"
            ),
        ],
        env=env,
    )

    if not python_module_exists(
        args.python_executable, "nuitka", env=env
    ):
        if not args.install_nuitka:
            raise SystemExit(
                "当前 Python 未安装 Nuitka。请增加 --install-nuitka 参数后重试。"
            )
        print("正在安装 Nuitka……", flush=True)
        run_python(
            args.python_executable,
            ["-m", "pip", "install", "Nuitka"],
            env=env,
        )

    run_python(args.python_executable, ["-m", "nuitka", "--version"], env=env)
    if args.check_only:
        print("环境、依赖和资源检查通过，未执行构建。")
        return 0

    reuse_cache_or_report(args.no_cache_copy)

    version = args.version or current_version()
    print(f"本次构建版本号：{version}")

    modes = ("standalone", "onefile") if args.mode == "both" else (args.mode,)
    for mode in modes:
        build(
            mode,
            python_executable=args.python_executable,
            env=env,
            clean=args.clean,
            show_console=args.show_console,
            version=version,
        )
    save_version_state(version)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
