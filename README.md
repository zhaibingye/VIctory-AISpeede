# VIctory：Xbox Series X / Series S

VIctory 是在 Windows 进程内运行 Xbox Series 游戏代码的兼容层：原生执行 x86-64 游戏代码，适配平台接口，将 Xbox 的图形命令和着色器转为宿主 D3D12 工作。默认 Xbox Series S（XSS），可选 Series X（XSX）。**当前公开包是预发布：过场可能黑屏，局部材质可能异常，BVH 高压场景仍可能卡顿或退出。**

## 快速开始

1. 打开 [beta.0.1.30 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.30-beta)，下载 Windows x64 的 ZIP 并解压。不要下载页面自动生成的 `Source code` 来当启动器。
2. 准备自己合法持有的 Xbox Series 版游戏（本次测试的是 `v1.0.2.1`）。在解压目录打开 PowerShell，替换下面的游戏入口路径后运行：

   ```powershell
   .\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
   ```

3. 出现账户提示后按画面提示确认；提示按 Xbox 手柄 `A` 时，可按键盘 `Enter`。也可以把解压后的 `victory.exe`、`Play-VIctory.cmd` 和整个 `fidelityfx` 目录放在游戏入口旁，双击 `Play-VIctory.cmd`。`.30` 修复只用 DLSS 超分、不开插帧时 Streamline 收不到呈现通知的问题。见[本版说明及已知限制](docs/release-0.1.30.md)。

**公开 `.30` 和后续开发源码的默认值不同。** 两者均默认 Series S、超分自动（质量档）、插帧关；可用 `--console series-x` 或 F1 选择 Series X。公开 `.30` 默认开原 Xbox BVH；后续开发源码默认关，自动补一层间接光与反射估算。后者不等价于原版光追；需要 BVH 时，可在 F1 开启后保存重启，或本次传 `--set VICTORY_BVH_BUILDER=1`。保留已有明确的 BVH 选择，无需清设置、缓存或存档。

**后续开发源码始终保留已修复的水体体积光照。** 该效果不随 BVH 切换，已不提供单独的 F1 开关或启动参数；公开 `.30` 仍保留当时的选项。

**开发版超分和帧生成独立选择。** 超分替代游戏把内部渲染分辨率重建到输出分辨率的那一次调用，不再放大最终画面。`--upscaler auto|dlss|fsr|off` 可指定超分后端；要插帧，使用 `--framegen 2 --fg-type auto|dlss|fsr`（示例只选一个后端）。自动优先用实际渲染卡支持的 DLSS 功能，不支持就分别尝试 FSR；例如 RTX 3060 Laptop 可用 DLSS 超分搭配 FSR 2× 帧生成。生成帧不是游戏多渲染了一帧，二者的帧率分别统计。

支持的 NVIDIA 功能缺组件时才询问，只有同意才下载。先从官方 GitHub 获取；失败后经 `https://gh-proxy.com/` 重试一次，仍须通过相同的校验。拒绝、无交互或失败时尝试对应的 FSR 功能。手选 FSR 不为该功能下载 NVIDIA 组件。NVIDIA 默认 DLL 目录是 `%LOCALAPPDATA%\victory\nvidia-sdk\Streamline\bin\x64`；[已核验的 AMD 运行库及许可证](docs/fidelityfx-runtime.md)放在 EXE 旁的 `fidelityfx\`，移动程序时请一起复制。

**F1 设置菜单默认简体中文。** 在首行“语言 / Language”用左右键即时切换到 English；选择“保存设置供下次启动使用”即可记住选择。这只影响 F1 界面，不改变游戏语言或输入法。

## 操作方法

### 键盘操作

让游戏窗口保持在前台。即使没接手柄，也能用键盘模拟 Xbox 手柄；游戏显示手柄按键提示时，可按下表对应的键。

| 键盘 | Xbox 手柄 / 用途 |
|---|---|
| `W` / `A` / `S` / `D` | 左摇杆：前 / 左 / 后 / 右移动 |
| `I` / `J` / `K` / `L` | 右摇杆：上 / 左 / 下 / 右转视角 |
| `Enter` / `Backspace` | `A` / `B`（通常是确认 / 返回） |
| `X` / `Y` | `X` / `Y` |
| `↑` / `↓` / `←` / `→` | 十字方向键 |
| `Q` / `E` | 左 / 右肩键（`LB` / `RB`） |
| `Z` / `C` | 左 / 右扳机（`LT` / `RT`） |
| `F` / `H` | 按下左 / 右摇杆（`LS` / `RS`） |
| `Esc` / `Tab` | 菜单键（Menu）/ 视图键（View） |

按 `F1` 打开 VIctory 设置：`↑` / `↓` 选项目，`←` / `→` 改选项，`Enter` 执行操作，`F1` 或 `Esc` 关闭。

### 开启鼠标控制

鼠标捕获默认关闭。按 `F1`，选中 **捕获鼠标（Mouse Capture）**，用左右键切到 **开**，再选择 **保存并立即重启** 并按 `Enter`。也可选 **保存设置供下次启动使用**，之后手动重启。要关闭则切回 **关**，保存并重启。

开启后，光标在游戏窗口内隐藏并锁定；按 `Alt+Tab` 切到其他窗口即可释放。鼠标移动和按键由游戏处理，不会模拟手柄右摇杆；如果游戏不响应鼠标，仍可用 `I` / `J` / `K` / `L` 转动视角。

也可以在启动时仅为本次运行开启：

```powershell
.\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe" --set VICTORY_MOUSE_CAPTURE=1
```

## 开发目标

**最低准入配置是 Windows PC、16 GB RAM + 6 GB 独立显存。目标是在还原同一 Xbox 档位应有画面的前提下，提高实际渲染帧率，降低帧时间、内存、显存与搬运开销。** 性能基线取本项目改动前的可复现版本；同场景、同画质、同渲染工作量比较改前与改后，Series S 与 Series X 分开报告。不能用生成帧、降低画质或少做渲染来证明提速。

## 当前优先：修复画面

从本项目实机可复现的错误材质和丢绘入手，定位到具体着色器、资源或提交后再修复。每处最多三次独立修复尝试，未通过就归档并转下一处；不开关遮掩、不降低画质。保留 BVH 的高压路线单独验收。见[画面验收与止损规则](docs/xss-render-correctness.md)。

## 长期路线：重构 CPU/GPU 缓冲同步

本阶段不以调开关、改阈值或减少某个内部计数为目标。**交付物是一类高成本缓冲的完整同步路径：在保持数据正确可见的前提下，删除不必要的快照、回读或等待。** 产品源码以 `main` 为准；缓冲架构实验与产品默认分开。保留已验证的缓冲放置、分块上传和点 mip 修正。重构不设模块或规模上限；选哪条路径，由真实帧的关键等待、资源成本和可验证的正确性决定。实测和取舍记在[缓冲同步阶段记录](docs/buffer-sync.md)。

先取一个真实可操作帧，追踪 GPU 写过的大缓冲：谁写了哪些字节，下一位消费者是谁，最迟何时需要看到新值？若后续只由 GPU 使用，应让数据留在 GPU；若 CPU 或别名要读，必须在读取前同步。先量出可安全省掉的成本，再决定是否替换；收益上限不足就改查 GPU 执行或提交架构。详见[架构路线与交付条件](docs/development.md#架构路线与交付条件)。

**正常入口：** `play`、普通 `run <游戏入口> --execute` 和双击共用上述启动默认，再应用已保存的 F1 设置和显式参数；不会自动跑开发测试或启用诊断采集。游戏不在 EXE 旁或当前目录时，可设 `VICTORY_GAME_DIR` 或给 `play` 传入游戏路径。排查时可用 `run --execute --engine-defaults` 绕过 F1、直接继承环境；不带 `--execute` 的 `run` 只检查加载。详见[入口设置与排查](docs/development.md#入口设置与排查)。

**默认缓冲设置：** 常规显存准入门槛为 1 MiB；从 `.25` 起，允许着色器写入的较小缓冲也可竞争原有预算，`--set VICTORY_PLACE_WRITABLE=0` 可回退。`.28` 起，启动器也开启合并的 BVH arena、整段私有 CPU 后备、具备 Fence 退役资格的分块上传和同一 Direct 队列的独立比较提交。仍由宿主核定资格，`--set VICTORY_STREAM_SEND=0` 可回到连续包。[.26 的分块测量](docs/stream-upload-study.md)是旧策略的结果，不是现行 BVH 默认的整机收益。

## 当前证据与验收

**已验证首次可控：** 本机在 `3845c25` 的 `run --execute --console series-s` 路径进入监狱宿舍，同一场景内已独立验证左右转镜头、走动改变角色位置并推进教学。启动、菜单、过场或仅渲染出 3D 画面均不算通过。这条历史基线在宿舍约 4–5 FPS。随后 `beta.0.1.21` 的 `play` 和实际 `Play-VIctory.cmd` 在默认关闭 BVH、隔离关闭 DLSS 和帧生成时也进入同一宿舍，并验证镜头、走动和修复后的面部。首次可控不是全流程稳定的证明。

[Series X 的历史冷启动](docs/series-x-restore.md)见到 4K 宿舍和教学提示，但未验证操控。Series S 的 `.26` 冷启动 `run` 已验证宿舍操控；后续 `.28` 开启 BVH 的默认路线另见[该版实测](docs/release-0.1.28.md#验证范围)。关 BVH 的结果不能替代保留光照和渲染工作的高压验收。

早期代码来源和贡献者致谢保留在[历史版本记录](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.29-beta/README.md#当前证据与验收)中。

- [运行架构：Xbox 代码怎样在 Windows 执行](docs/xss-runtime-architecture.md)
- [开发原则](docs/development.md) · [项目分工、无人值守授权与停止条件](docs/development.md#推进与隔离) · [项目记忆与接续顺序](MEMORY.md)
- [发布记录与校验值](docs/releases.md) · [构建包版本命名](docs/development.md#构建包版本)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
