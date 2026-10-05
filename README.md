# signal_replay&analysis_tool —— 铁路信号进路分析器

从车站信号集中监测日志（TDCS/信号设备日志）与站场图数据出发，还原**列车/调车进路**
的办理与解锁过程：解析码位、套用站场拓扑、识别进路要素（信号机、道岔、轨道区段），
按时间线输出进路表并预判/核对。同时提供进路回放与站场图展示界面。

本仓由 `his_sim_tools` 主仓按 `signal_replay&analysis_tool/` 路径拆分而来，保留了原提交
历史（`git filter-repo`）。

> 目录名说明：**仓库目录名**为 `signal_replay_analysis_tool`（gitee 的仓库路径不允许
> `&`），而仓内的**工具包目录名**仍是 `signal_replay&analysis_tool`（测试与代码按此名
> 定位模块，不能改）。
>
> 在 PowerShell / bash 里引用包目录要加引号，例如
> `python "signal_replay&analysis_tool/signal_route_gui.py"`。

## 运行

图形界面（PySide6）：

```bash
python "signal_replay&analysis_tool/signal_route_gui.py"
```

命令行提取（详细参数见 `--help`）：

```bash
python "signal_replay&analysis_tool/signal_route_extractor.py" \
    --log 日志目录 --map 站场图.map --output-dir 输出目录
```

站点日志批量抽取脚本：`signal_replay&analysis_tool/extract_station_signal_logs.sh`。

## 配置

`signal_replay&analysis_tool/signal_route_extractor.py` 会在「当前工作目录 → 仓库根目录 →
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

共 56 个用例。其中 `tests/test_signal_route_map_lifecycle.py` 有 4 个失败 + 2 个错误
（`_signal_group_mast_vectors` 已不存在、信号颜色/几何常量与当前实现不一致），
在拆分前的主仓里同样失败，属既有测试与实现脱节，与本次拆分无关。

## 打包

- Nuitka（推荐）：`python scripts/package_signal_replay_nuitka.py`（先 `git submodule update --init`，
  并在仓库根放 `config.ini`）——见 [`docs/Nuitka打包信号进路分析工具.md`](docs/Nuitka打包信号进路分析工具.md)。
- cx_Freeze：`python "signal_replay&analysis_tool/setup.py" build`。

## 目录

| 路径 | 说明 |
| --- | --- |
| `signal_replay&analysis_tool/` | 工具本体（GUI、提取器、站场图、资源、cx_Freeze 打包脚本） |
| `scripts/package_signal_replay_nuitka.py` | Nuitka 打包脚本 |
| `docs/Nuitka打包信号进路分析工具.md` | 打包说明（产物结构、版本号、常见问题） |
| `tests/` | 进路生命周期与历史信号接口测试 |
| `his_common/` | **git 子模块**：打包脚本共用的平台差异模块（`nuitka_platform.py`） |
