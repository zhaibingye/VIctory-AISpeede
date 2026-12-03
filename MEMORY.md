# 项目记忆：接续开发先看这一页

先读 [README](README.md)、[当前主线状态](docs/main-status.md)和[开发原则](docs/development.md)。不要用工作区未提交内容、实验分支或旧包推定主线行为；用 `git worktree list` 找到实际的 `main`。本机原目录 `archive/main-wip` 仍有保留的未提交改动，不覆盖或代提交。旧实验的独立提交可从本地归档包恢复，不把已退役路径加回主线。

## 核对版本、验收和所有者

- **三项身份分开：** 源码提交、实测 EXE SHA-256、最终生效设置。[公开发布记录](docs/releases.md)的 `.30` 不含后续渲染精简、存档修复和 F1 重启重构；精简阶段的有界 FSR 真游戏轮次也不是 .31 的发布构建。看[主线验证边界](docs/main-status.md#已合入分别验证了什么)，不要把宿舍可见当成已可操控。
- **优先真实画面与消费者。** [画面验收](docs/xss-render-correctness.md)区分紫纸、人物腕臂、拉伸几何、过场及 BVH 高压。隔离测试优先最新 `main` 普通 `play`，只额外开 FSR 2×；实际渲染与生成帧分报。[运行架构](docs/xss-runtime-architecture.md)和[缓冲阶段记录](docs/buffer-sync.md)用于确认真实写入者、下一消费者和同步边界。排队、GPU 完成、CPU 可见、移出目录、销毁和物理驻留降低都不等价。
- **历史证据不要当默认配置。** 旧可控镜头与性能试验见[启动历史](docs/launch-render-history.md)、[可写缓冲](docs/writable-placement-study.md)和[分块上传](docs/stream-upload-study.md)。共享中转和描述符规范化的分项证据见[渲染精简](docs/renderer-cleanup.md)，不外推到整帧。旧快照可查 [`.30` 标签的接续笔记](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.30-beta/MEMORY.md)。
- **本地构建和启动隔离。** 复用固定 [Cargo target](docs/development.md#复用构建缓存)，不把重建的 EXE 当旧基线。不在真玩家档、F1 文件或缓存上试跑新构建；分离配置、数据、缓存和 `LOCALAPPDATA`，不清系统驱动缓存。源码、私有记录与已有安装包按[资料管理规则](docs/asset-policy.md)隔离。
- **当前代码审计**见[问题、修复和定向证据](docs/main-code-audit.md)；复合队列终止及 Direct 至 CPU 可见的竞态尚需证据。没有新复现，不重试已淘汰的方案。
