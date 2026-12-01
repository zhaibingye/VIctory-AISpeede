# VIctory beta.0.1.27 · Windows x64

**首次启动默认 Xbox Series S（XSS）、自动超分（质量档），帧生成和 BVH 光追默认关闭。** 已保存的 F1 设置会沿用；Series X 可在 F1 或用 `--console series-x` 选择。本包不含游戏、存档、显卡驱动或 NVIDIA 组件。

## 开始游戏

1. 准备自己合法持有的 Xbox Series 版游戏。将 ZIP 完整解压到新文件夹，不覆盖旧版。包外的 `SHA256SUMS.txt` 校验 ZIP，包内同名文件校验各个文件；`build-info.txt` 记录本版对应的源码提交和 EXE 校验值。
2. 在解压目录打开命令提示符，替换下面引号内的路径再运行。**无需安装 PowerShell 7。**

   ```cmd
   .\victory.exe play "..\我的游戏\game_scarlett_master.exe"
   ```

   如已设置 `VICTORY_GAME_DIR` 指向游戏目录，也可直接双击 `Play-VIctory.cmd`。保留 EXE 旁的整个 `fidelityfx\` 文件夹；不要去游戏或系统目录找同名 DLL。
3. 出现账户提示时按画面确认。运行中按 F1 可分别选择主机档位、超分、帧生成和菜单语言；默认简体中文。选择保存后下次启动仍然有效。更新不需要删除旧缓存或存档。

## 这一版改了什么

- **游戏内超分。** DLSS 或 PC FSR 接管游戏原本从内部渲染分辨率重建到输出分辨率的那次调用，不是把已经合成的最终画面再放大一遍。`--upscaler auto|dlss|fsr|off` 只选超分后端；自动模式优先实际渲染卡支持的 DLSS，不可用时尝试 FSR。
- **超分与插帧可以混用。** 帧生成使用提交的颜色、深度和运动信息，没有对应的新输入就不插帧。`--fg-type` 只选后端，并不会启动插帧。下面显式请求 DLSS 质量超分搭配 FSR 2× 插帧；后者每个真实帧最多补一帧，不是游戏本身的渲染速度翻倍。要让两项分别自动选择，把 `dlss` 和 `fsr` 两个后端名换成 `auto`。

  ```cmd
  .\victory.exe play "..\我的游戏\game_scarlett_master.exe" --console series-s --upscaler dlss --dlss quality --framegen 2 --fg-type fsr --set VICTORY_BVH_BUILDER=0
  ```

- **运行库按需使用。** `fidelityfx\` 带有已核验的 AMD FSR SDK v2.4.0 DX12 loader、超分和帧生成 DLL、三份原始许可／通知和 `VERSION.txt`。支持的 NVIDIA 功能缺组件时会询问，只在同意后下载并校验；拒绝或无法取得时尝试对应的 FSR 功能。若要只用随包组件，可手选 FSR 超分和 FSR 帧生成后端；不想插帧则在 F1 将帧生成设为关。

## BVH 实验：与默认路线分开

保留游戏原 BVH 构建时，实验路径让页目录和对应数据在同一时点冻结进分块上传包；CPU 最新数据可保存在私有内存，不再为这份只由 CPU 读取的来源长期维持 GPU 映射。比较命令列表另起一次 Direct 提交，仍按原 Fence 同步。CPU 字节和真正的 GPU 后备仍在，不能据此推断等量的 RAM 或显存净节省。

如要单独试这条高压力路线，从命令提示符运行下面**整行**。它明确选择 Series S，关闭宿主超分和帧生成，并同时启用 BVH 构建、合并 arena、分块上传、比较列表独立提交和 CPU 私有图像。只在 F1 打开“光线追踪”不等于启用了这个组合。

```cmd
.\victory.exe play "..\我的游戏\game_scarlett_master.exe" --console series-s --dlss off --no-framegen-ready --set VICTORY_BVH_BUILDER=1 --set VICTORY_BVH_JOINED_ARENA=1 --set VICTORY_STREAM_SEND=1 --set VICTORY_COMPARE_OWN_EXECUTE=1 --set VICTORY_BVH_CPU_IMAGE=1
```

这些 `--set` 仅对本次启动有效，不会改写默认值。回到常规路线时去掉整组实验参数；若 F1 曾保存开启 BVH，可显式传 `--set VICTORY_BVH_BUILDER=0`。

## 发布构建实测

Windows、16 GB RAM、RTX 3060 Laptop 6 GiB、Series S，使用独立存档和缓存。显式 BVH 组合冷、暖启动均确认到达宿舍移动教学；暖启动复测在输入前再次确认教程，实际验证转镜头和走动。另一次关闭 BVH、启用自动 2× 插帧并备齐 NVIDIA 组件，实际选中 **DLSS 质量超分 + FSR 插帧**，到达宿舍；周期统计累计 563 次生成回调与对应代理 Present 成功。不是显示器扫描次数，也不是游戏实渲染 FPS 翻倍。这两条路径分开验收，没有据此宣称 BVH 和插帧同时开启也通过。

## 已知局限

过场仍可能黑屏、冷编译可能漏画，局部材质和光照仍可能异常。BVH 路线可能帧率很低、内存不足或崩溃，不建议作为首次启动设置。这些有限时长的宿舍测试不代表全流程稳定、所有显卡无回退或等画质性能领先。
