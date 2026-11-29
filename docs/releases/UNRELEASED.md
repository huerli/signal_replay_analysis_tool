# UNRELEASED

> 每次完成一个功能项、交互调整或问题修复后，立即在下方对应分组追加一条说明；版本发布时将全部内容归档到 `docs/releases/V<版本号>.md` 并重置本文件。

## 新增与改进

- 接入公共 `shared/toolbox-updater` 在线更新能力，在顶部栏新增“检查更新”入口与下载/安装进度弹窗（支持 SHA-256 校验及 Windows MSI / Linux DEB / macOS DMG 升级）。
- 新增 `AGENTS.md` 与 `docs/releases/UNRELEASED.md` 逐项变更记录规范。

## 问题修复

- 切换结果标签页后返回时恢复表格和详情区的位置，筛选或翻页时保留横向位置。
- 选择结果、切换回放帧或追加运行记录时保留当前查看位置。运行记录滚动到底部时会继续跟随最新内容。

## 升级与使用说明

- 可通过顶部栏“检查更新”在线检测并下载新版本安装包；发布端可使用工作区根目录 `..\publish-gui.cmd`。

## 编译效率

- 本地启动使用支持增量编译的快速 Release 配置，减少反复编译的等待。
- 共享 sccache 编译缓存，减少各工具重复编译公共依赖。
- 开发构建保留行号调试信息，Windows x64 使用 LLD 链接器。

- 统一 Windows 安装包为 MSI（.msi），Linux 安装包为 DEB（.deb）。
- 更新说明统一使用共享 Markdown 排版，隐藏旧发布模板的内部填写提示。
- 修复 Windows 在线更新下载成功后，Windows Installer 无法打开 MSI 的问题。

- 按工作区规范清理源码中遗留的单元测试模块。
