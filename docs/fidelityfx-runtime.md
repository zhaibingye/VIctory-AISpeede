# 整合构建的 AMD runtime（Windows x64 / DX12）

宿主按 `<victory.exe 所在目录>/fidelityfx` 找 PC 运行库；这里不放游戏自己的 Xbox DLL。固定使用 AMD GPUOpen 的 [FSR SDK v2.4.0](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/releases/tag/v2.4.0)（仓库名 FidelityFX-SDK），与整合代码的 ABI 和哈希一致。只取该标签所指提交 [`7539ae8b6568ad29ed78a753404351daf3b5cca7` 的 signedbin](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/signedbin) 中的 DX12 loader、framegeneration、upscaler；不取 Vulkan、其他效果、样例或驱动。

## 路径与本机验证范围

超分只接管游戏原有的 FidelityFX upscale dispatch。DX12 合成夹具使用 320×192 的场景颜色、深度和运动矢量写出 640×384 纹理：对应调用只执行一次 PC 超分，游戏原超分不再执行；Present 之前的 Fence 回读即得到重建后的色块。帧生成独立使用真实提交的帧输入；缺新输入就不插，不复制旧帧凑数。

[`.32` 发布包验收](release-0.1.32.md#验证范围)单列基础图、生成图和真实游戏结果。核验时，`fsr_prepares` 只计成功准备；`fsr_generated_presents` 才计同一 SDK 帧 ID 生成成功且代理 `Present == S_OK` 的额外帧。首次确认使用双平面时另记 `FSR3 confirmed generation using sampled scene and UI`，带基础帧号和 SDK 帧号；这条日志确认路径，不证明该帧含半透明 UI 或显示器已扫描。

### 早期运行库接入（非 .32 数据）

Windows / RTX 3060 Laptop / Series S、BVH 关闭的两次隔离 `play` 均到达宿舍。手选 FSR 超分及 FSR 插帧时，游戏实际请求 1280×720 → 1920×1080，PC provider 3.1.6 在游戏命令列表执行；各周期日志合计 **364** 次成功的 FSR 生成回调与对应代理 Present。相同设置改为两个后端自动，且 NVIDIA 组件在场时，实际是 **DLSS 质量超分 + FSR 插帧**，相同的内外分辨率；合计 **474** 次确认。两轮均有界结束。计数不代表显示器实际扫描输出次数、原生渲染帧率翻倍或画质等价，未覆盖 Series X、AMD 显卡或全流程稳定性。

另见[渲染精简阶段的实测](renderer-cleanup.md#验证边界)。不同构建和统计窗口的次数不合计。

### DLSS 显存预算告警与 FSR 插帧连续性（.28 后的历史样本）

在 .28 的 BVH 开启样本中，`slEvaluateFeature` 先成功，随后 600 次返回 39。固定版本 [v2.14.16 的 sl.common](https://github.com/NVIDIA-RTX/Streamline/blob/625db07d4bca5abc67d781c42af7e7fb0761f1b6/source/plugins/sl.common/commonInterface.cpp#L549-L565) 只在派发成功**之后**，才可能把成功改报为“超出显存预算”。旧代码将其当失败，漏记输出、没有恢复宿主命令列表状态，也不再给 FSR 新一帧的深度和运动矢量。现在仅对这项调用区分“成功并告警”和真正错误。不会重做一次超分，不把 SDK 分配失败算作成功。

本机 RTX 3060 Laptop 6 GiB、XSS、BVH 开、自动质量超分实际选中 DLSS、显式 FSR 2× 的有界测试：首个预算告警后约 182 秒，随后报告的 152 个统计周期均有确认生成，合计 623 次（首个周期跨越告警时刻）。按下账户确认后约 +291 秒，左上角仍显示渲染 4.4 FPS、FSR 估算显示 8.8 FPS。窗口估算只加同一统计周期内成功回调并成功代理 Present 的额外帧；没有确认额外帧显示 `FSR: 0 EXTRA`，主动关闭显示 `FSR: OFF`（已有 FSR 交换链时）。不是物理显示刷新率、显存不足已解决或长时间运行保证。

## 三件 DLL 的授权依据

该提交的 [`docs/license.md`](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/7539ae8b6568ad29ed78a753404351daf3b5cca7/docs/license.md#L625-L635) 和 [`Kits/FidelityFX/docs/license.md`](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/docs/license.md#L649-L658) 开头对**未另列**文件给出附条件的二进制再分发许可。两份的例外清单都**逐名列出这三个 signedbin DLL**；它们适用[清单末尾的授权](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/docs/license.md#L983-L992)（MIT 式，允许分发，副本须保留 AMD 版权及许可声明）。不是用旧 SDK v1.1.4 的 MIT 文件代替，也不是把整个 v2.4.0 一律当作 MIT。

随三件原样二进制保留这两份完整原文（分别命名为 `AMD-FSR-SDK-LICENSE.md`、`AMD-FidelityFX-LICENSE.md`）、该提交的 [`3rdpartynotice.md`](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/7539ae8b6568ad29ed78a753404351daf3b5cca7/3rdpartynotice.md) 及生成的 `VERSION.txt`（标签、提交、各文件来源和 SHA-256）。第三方通知本身不是授权。仓库只保存准备脚本和说明，不提交 DLL、厂商许可或缓存；主项目的 GPL 声明不替代 AMD 原文。

## 准备或复验

使用 Windows 上的 PowerShell **7.4+**（`pwsh`），在仓库根目录运行。显式传入绝对本地路径；以下仅示例，请换成自己的隔离依赖缓存和构建目录。可以先于 EXE 放好此目录；准备期间不要同时启动程序。

```powershell
$cache = 'D:\build-deps\amd-fidelityfx-v2.4.0-cache'
$out   = 'D:\build\target-auto-integration\x86_64-pc-windows-msvc\release\fidelityfx'
# 默认离线。缓存为平铺的三件官方 DLL + 上述三个原文（保持原始字节，不转码）。
.\scripts\pack\stage-fidelityfx.ps1 -Cache $cache -Destination $out
# 若缺件且同意联网，才加此选项：已有文件仍须通过校验，不会替换坏缓存。
.\scripts\pack\stage-fidelityfx.ps1 -Cache $cache -Destination $out -DownloadMissing
```

脚本只向上述固定提交的 GPUOpen 官方仓库请求缺件，不接收任意 URL。所有输入与落盘副本都检查固定 SHA-256；DLL 另验 Windows Authenticode 和 AMD 签名证书指纹。证书验证只用本机信任数据，不作在线吊销状态声明。不能建立信任、组件/许可缺失或不匹配即报错。优先复用已验证的 SDK 下载，不从游戏目录、系统搜索路径或第三方镜像取 DLL。

只用新隔离目标，不向源码或现有发行目录安装。仓库约定的忽略目录 `依赖/` 可放缓存和隔离构建，不能指向其中其他工作树的源码。对已有 `fidelityfx/` 重跑只复验；含额外文件、未完成或哈希错误均不覆盖，改用新隔离目标。本步骤不执行 DLL、不测 GPU 提供程序、不改旧包或发布；没有对应授权和完整组件时，不得称为可随包分发。
