# DirectX 12 Agility SDK（Windows x64）

[当前公开 `.38` Windows x64 包](release-0.1.38.md)随包提供微软 [Microsoft.Direct3D.D3D12 1.620.2](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2)，沿用[`.34` 的部署方式](release-0.1.34.md)。旧公开版 `.32` 不包含该目录或 `d3d12-check`。使用新版时保留 `victory.exe` 同级的 `D3D12\`；启动时不下载或安装 DirectX，也不改系统目录。

`victory.exe` 按[微软的应用本地加载协议](https://devblogs.microsoft.com/directx/gettingstarted-dx12agility/)导出 `D3D12SDKVersion=620` 和 `D3D12SDKPath=.\D3D12\`。系统 `D3D12.dll` 从 EXE 所在目录解析路径（不是当前工作目录或游戏目录），在首次探测或创建设备时选择运行库。Windows 自带运行库已同版或更新时，由系统按其规则选择，不降级。随包的 `d3d12SDKLayers.dll` 仅在请求 D3D12 调试层时使用，普通运行不启用。

这能排除较旧的系统 D3D12 运行库导致的 Shader Model 限制，不能让不支持相关能力的 GPU 或驱动获得新能力。仍需要支持 Agility 的 Windows 版本及更新、支持所用 Shader Model 的显卡驱动。无需游戏即可验证默认适配器：

```powershell
.\victory.exe d3d12-check
.\victory.exe d3d12-check --debug-layer
```

第一条显示当前进程的 `D3D12Core.dll` 路径和驱动报告的 Shader Model（最高查询至 6.9）；低于 6.6 时返回错误。第二条还会请求并显示调试层的路径；若系统选择自己的运行库，调试层可能需要 Windows 可选功能“图形工具”。

## 准备源码构建或离线打包

Windows PowerShell **7.4+**，从源码工作树运行。将缓存放入项目约定的 `依赖/` 或其他隔离依赖目录，把目标设为该构建实际的 EXE 同级目录。示例沿用[构建缓存](development.md#复用构建缓存)中的变量：

```powershell
$agilityCache = Join-Path $deps 'directx-agility-1.620.2'
$d3d12 = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/D3D12'
.\scripts\pack\stage-agility.ps1 -Cache $agilityCache -Destination $d3d12
# 缓存缺官方 .nupkg 时，可显式追加 -DownloadMissing 从 NuGet 取回。
```

脚本只接收固定 SHA-256 的官方 NuGet 包，并验证提取出的两个 x64 DLL、`LICENSE.txt` 和原始的 `distributable files.txt`（包内改名为 `distributable-files.txt`）。只写新的隔离目标；已有目录仅复验，不修补或覆盖。发布脚本 `scripts/pack/release-windows.ps1` 要求传入 `-AgilityCache $agilityCache`，从同一缓存离线准备并逐文件校验 ZIP。普通构建、打包和游戏启动均不会自行联网取 SDK。

两件 DLL 均列在微软包的可再分发清单中。它们不受 VIctory 的 GPL 许可覆盖；随包保留微软许可原文和清单，向他人分发前须遵守其中的分发条件。仓库不提交 DLL、许可副本或 NuGet 缓存。
