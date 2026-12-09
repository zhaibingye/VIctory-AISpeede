# VIctory：Xbox Series X / Series S

VIctory 是在 Windows 进程内运行 Xbox Series 游戏代码的兼容层：原生执行 x86-64 游戏代码，适配平台接口，将 Xbox 的图形命令和着色器转为宿主 D3D12 工作。默认 Xbox Series S（XSS），可选 Series X（XSX）。**当前公开包是预发布：过场可能黑屏，局部材质可能异常，BVH 高压场景仍可能卡顿或退出。**

## 快速开始

1. 打开 [beta.0.1.38 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.38-beta)，下载 Windows x64 的 ZIP 并完整解压。不要下载页面自动生成的 `Source code` 来当启动器。
2. 准备自己合法持有的 Xbox Series 版游戏（本次测试的是 `v1.0.2.1`）。在解压目录打开 PowerShell，替换下面的游戏入口路径后运行：

   ```powershell
   .\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
   ```

3. 出现账户提示后按画面提示确认；提示按 Xbox 手柄 `A` 时，可按键盘 `Enter`。也可以把解压后的 `victory.exe`、`Play-VIctory.cmd`、`D3D12\` 和 `fidelityfx\` 一并放在游戏入口旁，再双击 `Play-VIctory.cmd`。见[本版说明及已知限制](docs/release-0.1.38.md)。

**`.38` 修复直接关闭窗口没有挂起并退出游戏的问题。** 保留 `.35` 的宿舍蓝门几何拉伸修复；警卫前臂彩格仍是独立的已知问题。

**在没有已保存的 F1 设置时，默认 Series S、自动质量档超分、关闭插帧和原 Xbox BVH。** 未请求 BVH 时使用间接光与反射估算，不等价于原版 BVH；修复后的水体体积光照不依赖此开关。已有 F1 选择继续生效，可手动开 BVH，也可用 F1 或 `--console series-x` 选 Series X。

**超分和帧生成独立选择。** 超分替代游戏原有的重建调用，不放大最终画面。在 `play` 命令末尾加 `--framegen 2 --fg-type fsr` 只请求 FSR 2× 帧生成，不会把超分改成 FSR。正常启动只有在请求的 NVIDIA 功能受支持且缺组件时才询问下载；未经同意不下载。见 [DLSS 设置与回退](docs/dlss.md)及 [AMD 运行库说明](docs/fidelityfx-runtime.md)。

**着色器可以手动预编译。** 用 `.\victory.exe shaders "D:\你的游戏目录"` 提前转译扫描到的着色器。正常启动按需使用缓存，不会进行全量预编译。见[着色器和管线预热](docs/shader-cache.md)。

**本版随包部署 [DirectX 12 Agility SDK 1.620.2](docs/agility-sdk.md)，并显示 DLSS 下载进度。** 用 `.\victory.exe d3d12-check` 核对运行库和 Shader Model。微软运行库不适用 VIctory 的 GPL，使用前须同意包内微软许可。[ZIP 校验值及验证范围](docs/releases.md#当前下载beta0138)。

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

目标配置是 Windows PC、16 GB RAM + 6 GB 独显。先还原相应 Xbox 档位的画面，再降低实际渲染帧时间、内存、显存和搬运开销。图形修复先定位错误的着色器、资源或提交；缓冲重构先确认实际写入者、下一消费者及最迟可见时点。**不把生成帧、降低画质或少做渲染算成性能收益。**

开发验证优先用最新主线的普通 `play`，只额外请求 FSR 2×；这不改变玩家默认。宿舍可见、画面正确、实际可控和开启 BVH 的高压验收分别报告。见[当前证据与限制](docs/main-status.md)和[画面验收规则](docs/xss-render-correctness.md)。

同源项目 [Foxhound](https://github.com/readmet3xt-lab/foxhound) 是本项目唯一指定的外部参考项目，用于对照渲染、着色器翻译和内存管理。它不是构建依赖，也不替代 Xbox 原版画面和本项目自己的实机基线。见[参考规则](docs/development.md#参考项目)。

## 文档入口

- **使用和排查：** [入口、F1 与参数](docs/development.md#入口设置与排查) · [着色器预热](docs/shader-cache.md) · [DLSS](docs/dlss.md) · [AMD FSR 运行库](docs/fidelityfx-runtime.md)
- **开发和验证：** [项目接续](MEMORY.md) · [运行架构](docs/xss-runtime-architecture.md) · [构建缓存](docs/development.md#复用构建缓存) · [代码审计](docs/main-code-audit.md) · [诊断与回放](docs/replay.md)
- **发布和资料：** [公开及本地版本校验值](docs/releases.md) · [包命名](docs/development.md#构建包版本) · [游戏资料管理规则](docs/asset-policy.md)

早期代码来源与贡献者致谢见[历史版本记录](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.29-beta/README.md#当前证据与验收)。

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
