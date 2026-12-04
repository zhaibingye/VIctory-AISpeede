# VIctory beta.0.1.33 · Windows x64

相比 .32，这个版本增加应用本地 [DirectX 12 Agility SDK 1.620.2](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2)。完整解压到新目录，保留 `victory.exe` 同级的 `D3D12\` 和 `fidelityfx\`。双击启动器，或运行 `victory.exe play "自己的游戏入口路径"`。

- `D3D12\` 内的 `D3D12Core.dll` 和 `d3d12SDKLayers.dll` 来自同一微软 NuGet 包。普通运行不启用调试层；不替换系统 DLL，不在启动时下载 SDK。
- 无需启动游戏即可运行 `victory.exe d3d12-check` 查看实际加载的运行库及 Shader Model，加 `--debug-layer` 可核对调试层。较新的 Windows 可选择其自带运行库。仍需支持相关功能的显卡和驱动。
- 微软 DLL 单独适用 `D3D12/LICENSE.txt`，不属于 VIctory 的 GPL 授权。使用和分发时须遵守微软许可条款。

启动设置与 .32 相同。本机在不加载游戏的情况下创建 D3D12 设备，确认从包内目录加载两件 DLL（调试层单独请求），默认适配器报告 Shader Model 6.8。未用本构建验证游戏画面、性能或完整流程。
