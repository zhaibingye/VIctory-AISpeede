# VIctory beta.0.1.40 · Windows x64

**历史说明：本版的 GitHub 发布及附件已撤下。** 当前可下载版本见[发布记录](releases.md)。

本版修复了 **32 个有独立反例和回归测试的 Xbox GFX10 → DXIL 转译问题**，涉及纹理采样和尺寸查询、标量条件位、浮点舍入、跨 lane 数据读取，以及缓冲区读写。部分问题以前能通过 DXIL 校验但会算错，另一些会拒绝合法着色器。修复不依赖关闭效果、降低画质或跳过绘制。

原有 Series S／质量档自动超分／插帧关／原 Xbox BVH 关的默认设置不变。更新后，受转译器身份变更影响，初次使用的着色器会按需重新编译；不用删除已有缓存、存档或 F1 设置。**此版本没有验证首次白屏或贴图闪烁已修复，也不作 FPS 提升承诺。**

## 安装

下载 `Victory-AISpeed-XSS-beta.0.1.40-windows-x64.zip`，完整解压到新目录，保留 `victory.exe` 同级的 `D3D12/` 和 `fidelityfx/`。用 `victory.exe play "自己的 Xbox Series 版游戏入口路径"` 启动，或使用随包 `Play-VIctory.cmd`。安装包不含游戏、存档或 NVIDIA DLL。

## 验证范围

- 与本项目修前结果及 AMD ISA／CPU 参考对照，定向回归 61 项通过。按用例分别使用 Windows SDK DXIL 校验、RTX 和 WARP 数值回读；本机 WARP 无物理 Wave32、测试设备无物理 Wave64，不把这些路径的跳过当作回读通过。
- 需要真正跨半波传递数据的 `V_READFIRSTLANE_B32` 保留精确交换可用的路径。同址只读纹理和已证明同值的逐 lane 运算不需要交换。对不能安全会合的复杂旧程序，保留原有的最后一级宿主波兼容路径，不把它计作完整的 Wave64 等价模拟。
- 实际发布的普通 EXE 构建于 `a40a677e7c37ea0e477fe8761d3d70664b35dcd5`，SHA-256 `adc11ced242940d86238fa5efa7a8363580d9098a880be1e3ec3aa0fc267bd9e`；至发行标签只增加说明。RTX 3060 Laptop、隔离存档和配置、Series S、实际 DLSS Quality 1280×720 → 1920×1080、FG／BVH 关：普通 `play` 进入宿舍教程，镜头和移动响应，正常关闭原进程，退出码 0。本轮无着色器转译拒绝；不代表所有游戏着色器、其他硬件或全流程通过。
