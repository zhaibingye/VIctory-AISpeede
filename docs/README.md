# 文档导航

| 你要做什么 | 入口 |
|---|---|
| 下载、安装、更新、玩游戏或排查启动问题 | [玩家手册](usage.md) |
| 判断某项修复有没有进主线或公开版、是否实际验证过 | [主线状态与验证边界](main-status.md) |
| 查对应版本的 EXE、源码、ZIP 校验值和限制 | [发布记录](releases.md) |
| 构建、修改、设计对照或准备交付 | [开发与验证](#开发与验证) |
| 查某个旧实验为什么没有合入 | [历史记录与实验](#历史记录与实验) |

## 玩家使用

- [玩家手册](usage.md)：默认画质、F1 与按键、升级、存档、常见排查。
- [DirectX 12 Agility SDK](agility-sdk.md)：随包运行库、系统和驱动要求、`d3d12-check`。
- [DLSS](dlss.md) 与 [AMD FidelityFX](fidelityfx-runtime.md)：超分和插帧分别配置，组件从哪里来，怎么确认实际运行。
- [着色器预编译与 PSO 预热](shader-cache.md)：可选命令，不是正常启动必经步骤。

## 当前状态与发行

- [主线状态与验证边界](main-status.md) 只汇总当前公开版、已确认状态和未验证的范围。
- [发布记录](releases.md) 是下载与制品校验入口。各版说明是当时的快照，不用旧版文档解释现行默认。
- [开发接续](../MEMORY.md) 只说明如何接手、哪些工作已经归档；不取代玩家手册或验收记录。

## 开发与验证

- [图形运行时六阶段](gfx-stage-6.md)：本地构建、五个子系统的调用链与整合验收。
- [开发规范](development.md)：确定范围、构建、选择必要验证、实机与性能口径、发包和清理。
- [运行架构](xss-runtime-architecture.md)：加载、HLE、D3D12.X 到宿主 GPU 的路径及变动范围。
- [Series S 画面验收](xss-render-correctness.md)：如何匹配镜头和真正写入者、何时止损；历史实录单列。
- [诊断、捕获与回放](replay.md)：只用于取证，不等价于普通构建验收。
- [资料管理规则](asset-policy.md)：游戏文件、派生数据、日志和存档的仓外隔离要求。

## 历史记录与实验

这些页按当时的代码、配置和样本解读。**未采用不等于待合并；旧数据缺失不靠补值或重跑凑结论。** 现行行为从播放器和主线状态入口查，不复用旧命令作为默认配置。

| 主题 | 记录 |
|---|---|
| 启动与可控路线 | [Series S 启动与画面历史](launch-render-history.md) · [Series X 恢复记录](series-x-restore.md) |
| 图形路径与候选 | [渲染路径精简](renderer-cleanup.md) · [输出目标恢复实验](om-binding-study.md) · [历史画面实录](xss-render-correctness.md#实机结果与重启条件) |
| GPU 缓冲成本 | [缓冲同步](buffer-sync.md) · [冻结回读实验](relay-readback-study.md) · [可写缓冲放置](writable-placement-study.md) · [分块上传](stream-upload-study.md) |
| 数据、启动和窗口生命周期 | [主线代码审计记录](main-code-audit.md) |
