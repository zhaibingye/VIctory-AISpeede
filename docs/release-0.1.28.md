# VIctory beta.0.1.28 · Windows x64

与 .27 相比，新配置不再需要额外的 BVH 参数。**正常启动默认开启原 Xbox BVH 构建和配套缓冲改进，超分自动选质量档，帧生成默认关闭。** Series S（默认）与 Series X 共用这套设置，不按场景切换。已有的 F1 偏好不会被改写；例如旧配置已保存“关闭光追”，升级后仍会关闭，可在 F1 打开、保存并重启。

## 开始游戏

将 ZIP 完整解压到新目录，保留 EXE 旁的 `fidelityfx\`。在解压目录运行以下命令，替换为自己合法持有的 Xbox Series 游戏入口：

```cmd
.\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
```

也可以设置 `VICTORY_GAME_DIR` 后双击 `Play-VIctory.cmd`。包内没有游戏、存档和 NVIDIA 组件。包外的 `SHA256SUMS.txt` 校验 ZIP，包内的同名文件校验解压内容。

## 改变设置

- **手动开插帧**：在上面的命令末尾加 `--framegen 2 --fg-type auto`，或在 F1 选 2× 并保存后重启。帧生成和超分独立选择：RTX 3060 Laptop 可使用 DLSS 超分加 FSR 插帧。生成帧不算游戏实际渲染帧。
- **自动超分**：优先选择实际渲染显卡支持的 DLSS，不可用时尝试随包 FSR。缺少所需 NVIDIA 组件时先询问，同意后才下载；官方源失败会经代理重试一次，两处均校验。拒绝、无交互或两次失败会尝试对应的 FSR，不影响另一项已可用的功能。
- **关光追**：在 F1 关闭并保存后重启，或本次传 `--set VICTORY_BVH_BUILDER=0`。如需保留光追但关闭宿主超分，使用 `--upscaler off`。可用 `--console series-x` 选择 Series X。

## 验证范围

已在 Windows、16 GB RAM、RTX 3060 Laptop 6 GiB 上以 Series S 验证新默认路线：不传图形选项，53 个 BVH 构建管线就绪，自动选中 DLSS 质量超分（1280×720 → 1920×1080），不插帧，可以在宿舍教学转镜头和走动。所有场景采用相同启动设置，不代表所有场景均已实测。过场仍可能黑屏，局部材质和光照可能异常，高压力场景可能卡顿、内存不足或退出。没有全流程稳定或实渲染帧率提升的结论。
