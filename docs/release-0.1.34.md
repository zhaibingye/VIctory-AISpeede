# VIctory beta.0.1.34 · Windows x64

下载 NVIDIA DLSS／帧生成组件时，控制台现在显示下载来源、已下载 / 总 MiB 和百分比。官方 GitHub 失败后，代理重试会从 0% 重新开始。下载结束后另行提示校验和安装；同意下载、文件验证和 FSR 回退策略不变。包内不分发 NVIDIA DLL。

相比上一公开版 `.32`，本版也随包部署 [DirectX 12 Agility SDK 1.620.2](agility-sdk.md)。完整解压到新目录，保留 `victory.exe` 同级的 `D3D12\` 和 `fidelityfx\`。双击启动器，或运行 `victory.exe play "自己的游戏入口路径"`。主动安装 DLSS 可运行 `victory.exe get-dlss`。使用微软 DLL 前须阅读并同意包内 `D3D12/LICENSE.txt`。

## 验证范围

- 从公开地址回下载 ZIP 和校验文件，确认 17 项白名单、包内 EXE 与实际测试构建一致。见[下载及校验](releases.md#上一预发布beta0134)。
- 无需游戏的 `d3d12-check` 确认加载随包的 D3D12 核心及显式请求的调试层，默认适配器报告 SM 6.8。不代表其它硬件的 Shader Model 提升。
- Windows PowerShell 5.1 离线夹具验证下载进度、超长响应拒绝和代理重试，原生控制台确认进度条显示及清除。未重下真实 NVIDIA SDK，未用本版验证游戏、画面或性能；过场黑屏、局部材质和高压问题仍可能出现。
