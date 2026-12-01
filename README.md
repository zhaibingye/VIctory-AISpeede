# VIctory：Xbox Series X / Series S

当前开发版默认 Xbox Series S（XSS），保留 Series X（XSX）供选择。开发延续现有 `main` 和 `arch/xss-buffer-sync`。以 [VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 为主要源码参考，择取经过验证的改动合入本项目，不更换代码基座或项目历史。`beta.0.1.27` 将通过宿舍操控验证的 BVH 实验路线、游戏内 DLSS／FSR 超分、独立帧生成和中英文 F1 菜单整合到主线。**这是预发布：过场可能黑屏，局部材质可能异常，BVH 高压场景仍可能卡顿或退出。**

## 快速开始

1. 打开 [beta.0.1.29 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.29-beta)，下载 Windows x64 的 ZIP 并解压。不要下载页面自动生成的 `Source code` 来当启动器。
2. 准备自己合法持有的 Xbox Series 版游戏（本次测试的是 `v1.0.2.1`）。在解压目录打开 PowerShell，替换下面的游戏入口路径后运行：

   ```powershell
   .\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
   ```

3. 出现账户提示后按画面提示确认。也可以把解压后的 `victory.exe`、`Play-VIctory.cmd` 和整个 `fidelityfx` 目录放在游戏入口旁，双击 `Play-VIctory.cmd`。`.29` 保留默认 BVH 组合，修复 DLSS 显存预算告警后 FSR 插帧停止的问题。手动开启插帧及读懂左上角帧率的方法见[本版说明](docs/release-0.1.29.md)。

**旧 `.26` 发布包仍是 Series S。** 当前开发版 `play`、普通 `run --execute` 和双击默认 Series S；可用 `--console series-x` 或 F1 的主机档位选择 Series X。已有 F1 选择保留，显式参数优先。**当前开发版的正常启动默认开启 BVH 光追和配套缓冲改进，超分自动（质量档），帧生成关闭。** 两种主机档位、所有场景共用这套启动设置，不需要另外传参。要关闭光追，可在 F1 中关闭并保存后重启，或本次传 `--set VICTORY_BVH_BUILDER=0`。已发布的 `.27` 默认仍关闭 BVH，旧包不会被改写。开启 BVH 后加载仍可能内存不足。包中不含游戏或存档；更新前建议备份 `%LOCALAPPDATA%\victory`，不必删除旧缓存或存档。

**开发版超分和帧生成独立选择。** 超分替代游戏把内部渲染分辨率重建到输出分辨率的那一次调用，不再放大最终画面。`--upscaler auto|dlss|fsr|off` 可指定超分后端；要插帧，使用 `--framegen 2 --fg-type auto|dlss|fsr`（示例只选一个后端）。自动优先用实际渲染卡支持的 DLSS 功能，不支持就分别尝试 FSR；例如 RTX 3060 Laptop 可用 DLSS 超分搭配 FSR 2× 帧生成。生成帧不是游戏多渲染了一帧，二者的帧率分别统计。

支持的 NVIDIA 功能缺组件时才询问，只有同意才下载。先从官方 GitHub 获取；失败后经 `https://gh-proxy.com/` 重试一次，仍须通过相同的校验。拒绝、无交互或失败时尝试对应的 FSR 功能。手选 FSR 不为该功能下载 NVIDIA 组件。NVIDIA 默认 DLL 目录是 `%LOCALAPPDATA%\victory\nvidia-sdk\Streamline\bin\x64`；[已核验的 AMD 运行库及许可证](docs/fidelityfx-runtime.md)放在 EXE 旁的 `fidelityfx\`，移动程序时请一起复制。

**F1 设置菜单默认简体中文。** 在首行“语言 / Language”用左右键即时切换到 English；选择“保存设置供下次启动使用”即可记住选择。这只影响 F1 界面，不改变游戏语言或输入法。

## 开发目标

**最低准入配置是 Windows PC、16 GB RAM + 6 GB 独立显存。目标是在同等正确画面、同一可操作场景下，相对 [VIctory-NVIDIA 的最新正式发布](https://github.com/trustno1-coder/VIctory-NVIDIA/releases/latest) 明显提高实际渲染帧率，并降低内存、显存与带宽开销。** 每轮固定发布标签、完整源码提交和官方 EXE 校验值；对照统一主机模式（Series X 与 Series S 分开）、关闭 BVH，不用上游分支 HEAD 代替发布包。保留 BVH 的验收另做。优化的是通用路径，不为本机单做低配版，也不能让更高配置更慢或更卡。优先消除通用的内存、显存和搬运浪费，不靠降画质、删渲染工作或给所有机器套固定资源上限达标。

## 当前优先：修复画面

在现有 `.26` 架构线上继续定位可复现的错误材质和丢绘。有对应的 NVIDIA 修复时，先核对是否解决同一问题，再在本项目里单独移植和复测。每处最多三次独立修复尝试，未通过就归档并转下一处；不开关遮掩、不降低画质。保留 BVH 的高压路线单独验收。见[画面验收与止损规则](docs/xss-render-correctness.md)。

## 长期路线：重构 CPU/GPU 缓冲同步

本阶段不以调开关、改阈值或减少某个内部计数为目标。**交付物是一类高成本缓冲的完整同步路径：在保持数据正确可见的前提下，删除不必要的快照、回读或等待。** 后续在现有 `arch/xss-buffer-sync` 上开发，保留已验证的缓冲放置、分块上传和点 mip 修正；只移植 NVIDIA 能独立验证的修复或优化，不把其默认预设或整套架构一起带入。重构不设模块或规模上限；选哪条路径，由真实帧的关键等待、资源成本和可验证的正确性决定。实测和取舍记在[缓冲同步阶段记录](docs/buffer-sync.md)。

先取一个真实可操作帧，追踪 GPU 写过的大缓冲：谁写了哪些字节，下一位消费者是谁，最迟何时需要看到新值？若后续只由 GPU 使用，应让数据留在 GPU；若 CPU 或别名要读，必须在读取前同步。先量出可安全省掉的成本，再决定是否替换；收益上限不足就改查 GPU 执行或提交架构。详见[架构路线与交付条件](docs/development.md#架构路线与交付条件)。

**正常入口：** `play`、普通 `run <游戏入口> --execute` 和双击共用上述启动默认，再应用已保存的 F1 设置和显式参数；不会自动跑开发测试或启用诊断采集。游戏不在 EXE 旁或当前目录时，可设 `VICTORY_GAME_DIR` 或给 `play` 传入游戏路径。排查时可用 `run --execute --engine-defaults` 绕过 F1、直接继承环境；不带 `--execute` 的 `run` 只检查加载。详见[入口设置与排查](docs/development.md#入口设置与排查)。

**默认缓冲设置：** 常规显存准入门槛为 1 MiB；从 `.25` 起，允许着色器写入的较小缓冲也可竞争原有预算。二者均不提高显存总预算；`--set VICTORY_PLACE_WRITABLE=0` 可回到只按大小准入。开发版正常启动默认使用合并的 BVH arena、CPU 私有来源、不可变分块上传和独立比较列表。仍检查真实 Fence、提交顺序和上传资格；`--set VICTORY_STREAM_SEND=0` 可回到连续包。`.26` 的[按需分块实测](docs/stream-upload-study.md)是旧默认的历史记录。

## 当前证据与验收

**已验证首次可控：** 本机在 `3845c25` 的 `run --execute --console series-s` 路径进入监狱宿舍，同一场景内已独立验证左右转镜头、走动改变角色位置并推进教学。启动、菜单、过场或仅渲染出 3D 画面均不算通过。这条历史基线在宿舍约 4–5 FPS。随后 `beta.0.1.21` 的 `play` 和实际 `Play-VIctory.cmd` 在默认关闭 BVH、隔离关闭 DLSS 和帧生成时也进入同一宿舍，并验证镜头、走动和修复后的面部。首次可控不是全流程稳定或已超越上游的结论。

[Series X 单轮对照](docs/series-x-restore.md)中，本项目显示宿舍及操控提示，但未验证操控；NVIDIA 在同一宿舍前因 D3D12 命令列表关闭失败退出。不能据此比较同场景性能。[原 Series S 对照](docs/nvidia-release-baseline.md)中，`.26` 通过宿舍操控验证。[原 victory-fork 冷暖 `run` 数据](docs/victory-fork-run.md)保留作历史参考。新架构须通过两道实机验收：一是在宿舍同场景验证画面与操控，并实测性能和资源改善；二是保留 BVH 构建，在高压力路线验证正确性和稳定性，最终从 `play` 或双击正常启动到可操作。上游和候选均使用同等设置；不能用关闭渲染工作的 `run` 成绩替代第二道验收。自然存档用于固定对照场景，不替代正常启动。

早期源码从 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的提交 [`6b3ce6ce54288df514585caa6880f91468c8bc54`](https://github.com/fxceless/victory-fork/commit/6b3ce6ce54288df514585caa6880f91468c8bc54) 起步，感谢 [VIctory](https://github.com/Marvisak/VIctory)、[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 和各分支的贡献者。[Xenia](https://github.com/xenia-project/xenia) 只作思路参考，不合用就不用，也不是项目依赖。

- [运行架构：Xbox 代码怎样在 Windows 执行](docs/xss-runtime-architecture.md)
- [开发原则](docs/development.md) · [项目分工、无人值守授权与停止条件](docs/development.md#推进与隔离) · [项目记忆与接续顺序](MEMORY.md)
- [发布记录与校验值](docs/releases.md) · [构建包版本命名](docs/development.md#构建包版本)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
