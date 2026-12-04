# VIctory beta.0.1.34 · Windows x64

下载 NVIDIA DLSS／帧生成组件时，控制台现在显示下载来源、已下载 / 总 MiB 和百分比。官方 GitHub 失败后，代理重试会从 0% 重新开始。下载结束后另行提示校验和安装；同意下载、文件验证和 FSR 回退策略不变。包内不分发 NVIDIA DLL。

完整解压到新目录，保留 `victory.exe` 同级的 `D3D12\` 和 `fidelityfx\`；仍使用 DirectX 12 Agility SDK 1.620.2。双击启动器，或运行 `victory.exe play "自己的游戏入口路径"`。要主动安装 DLSS 组件，可运行 `victory.exe get-dlss`。

本地验收使用 Windows PowerShell 5.1 的离线下载夹具，检查进度、超长响应拒绝以及代理重试；另在原生控制台确认进度条显示并清除。本次没有重下真实 SDK 或运行游戏。
