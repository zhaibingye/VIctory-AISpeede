# DLSS 超分与帧生成（NVIDIA Streamline）

正常启动默认自动选择质量档超分，**不启用帧生成**。超分替换游戏原有的图像重建调用，不再放大完成合成的画面；插帧只消费真正提交的新输入。能用 DLSS 超分不等于能用 DLSS 插帧，两个功能按实际适配器分别检查。见[入口设置](development.md#入口设置与排查)与[运行架构](xss-runtime-architecture.md#4-超分合成与显示)。

## 选择与安装

直接用正常入口的图形参数，不靠旧的引擎预设：

```powershell
# 明确选择 DLSS 超分；未另请求插帧、F1 也未开启时只做超分。
.\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe" --upscaler dlss
# 保持默认的自动质量超分，只请求 FSR 2× 插帧。
.\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe" --framegen 2 --fg-type fsr
```

要请求 DLSS 插帧，用 `--framegen 2 --fg-type dlss`；选择不代表运行时一定可用。`--upscaler off` 只关宿主超分。自动选择和 NVIDIA 组件不可用时的回退按功能独立处理：能用 DLSS 超分时仍可搭配 [FSR 插帧](fidelityfx-runtime.md)，否则尝试对应 AMD 提供程序；没有合适提供程序就保留游戏自身路径和普通呈现。手选 FSR 不为对应的功能要求 NVIDIA SDK。

项目不分发 NVIDIA DLL。安装器下载固定的 [Streamline v2.14.16](https://github.com/NVIDIA-RTX/Streamline/releases/tag/v2.14.16) 完整 x64 ZIP（276,016,170 字节，约 263 MiB），只安装所需组件。默认 DLL 目录为 `%LOCALAPPDATA%\victory\nvidia-sdk\Streamline\bin\x64`，也可用 `VICTORY_STREAMLINE_DIR` 指定。正常启动只有在所需功能受支持、缺组件且用户同意时才下载；拒绝或不能交互时不自动下载。主动安装可运行 `victory get-dlss` 或源码中的 [`Get-NVIDIA-DLSS.cmd`](../Get-NVIDIA-DLSS.cmd)。

先从官方 GitHub 下载；传输失败或 ZIP 大小、SHA-256 不符才经 gh-proxy.com 重试一次。已校验的 ZIP 若后续签名不符，不安装也不重下。[本地 `.34`](release-0.1.34.md) 起在控制台显示来源、已下载 / 总 MiB 和百分比，切换到代理时从 0% 重算。100% 只表示收到了预期字节，不代表安装成功。输出重定向时不绘制进度条；公开 `.32` 不含此进度显示。

## 看什么才能确认工作

- `victory upscaler-check` 查看 SDK 与当前设备支持；`--device` 用合成纹理检查重建；`--present` 做合成呈现。它们不加载游戏，不能验证人物、运动矢量或玩法稳定性。
- 要单独测 SR 呈现通知，可用 `VICTORY_STREAMLINE_PRESENT=1` 配合 `upscaler-check --present`。这是合成探针，不是正常游玩必须配置的变量。公开 `.30` 已让就绪的 DLSS SR 在原生显示链上默认使用代理通知，不对已有插帧链二次包装；代理不可用时保留原生显示。
- 真游戏先看实际宿主重建和 `Present == S_OK`，再核对是否有新深度/运动输入和额外帧。只有组件加载、菜单选中 2× 或进程退出码为零都不够。FSR 以周期日志的 `fsr_prepares`／`fsr_generated_presents` 为准，分开报告实际渲染与生成帧；不等于物理显示器扫描次数。
- `presentCommon() was not observed` 说明该 SDK 未收到呈现通知，不直接证明这是某次 OOM 或崩溃的原因。DLSS 预算告警与真正的派发/分配失败分开记录。见[公开 `.30` 的合成验收](release-0.1.30.md#验证边界)和[FSR 连续性记录](fidelityfx-runtime.md)。

## 当前边界与历史

正常入口在需要插帧时配置有序提交，已不使用旧薄录制。Series S 的场景/UI 分平面，Series X 的无 HUD 图像有单独的采集路径；目前不据此宣称 Series X、DLSS-G、模式切换或所有 SDK/显卡组合都经过真游戏验收。旧 Series X 的偏移、调试开关、日志与首轮实验请看 [`.30` 标签的历史技术说明](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.30-beta/docs/dlss.md)，不把旧命令复制到现行启动配置。

FidelityFX 参数布局与启用游戏原有 FidelityFX 路径的工作来自 DexNom/VIctory（GPL-3.0-or-later）。
