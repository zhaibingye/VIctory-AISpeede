# 整合构建的 AMD runtime（Windows x64 / DX12）

宿主按 `<victory.exe 所在目录>/fidelityfx` 找 PC 运行库；这里不放游戏自己的 Xbox DLL。固定使用 AMD GPUOpen 的 [FSR SDK v2.4.0](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/releases/tag/v2.4.0)（仓库名 FidelityFX-SDK），与整合代码的 ABI 和哈希一致。只取该标签所指提交 [`7539ae8b6568ad29ed78a753404351daf3b5cca7` 的 signedbin](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/signedbin) 中的 DX12 loader、framegeneration、upscaler；不取 Vulkan、其他效果、样例或驱动。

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
