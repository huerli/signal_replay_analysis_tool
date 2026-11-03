# 兼容性测试参考实现

此目录仅保留旧 Python 解码器的两个文件，供 `scripts/check_rust_compat.py` 与 Rust 回放结果交叉核对。参考实现保持原有行为，不作为应用入口，不参与 Rust 构建或发布包。

从项目根目录运行：

```bash
python3 scripts/check_rust_compat.py --binary rust/target/release/signal-route-analyzer
```

需要 Python 3.10 或更新版本。旧应用及完整历史可在 `main` 分支查看。
