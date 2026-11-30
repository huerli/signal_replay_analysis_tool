# UNRELEASED

> 每次完成一个功能项、交互调整或问题修复后，立即在下方对应分组追加一条说明；版本发布时将全部内容归档到 `docs/releases/V<版本号>.md` 并重置本文件。

## 新增与改进

- 新增「导出 query_result」功能（桌面端顶部工具栏及 CLI `--export-query-result`）：支持将下载的信号 JSON（`*_信号数据.txt`）结合 PostgreSQL 或离线码位缓存 JSON 按码位顺序（信号机/道岔/区段）转换为 PostgreSQL `psql` 对齐表格形式的 `query_result` 文本文件。

## 问题修复

- 修复运行时窗口与任务栏图标缺失的问题：生成标准多分辨率 PNG 图标并更新 `bundle.icon` 配置，启动时显式设置窗口图标并自动补全 Linux 桌面图标项。

## 升级与使用说明

- （待补充）
