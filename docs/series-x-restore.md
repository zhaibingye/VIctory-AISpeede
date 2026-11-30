# 恢复 Xbox Series X：单轮冷启动对照

本文记录当时曾将 XSX 设为默认的单轮测试。当前默认已改回 Series S，仍可通过 `--console series-x` 或 F1 使用 Series X；这次恢复默认未重测。

当时，现有 `arch/xss-buffer-sync` 在 `.26` 上恢复 Series X（XSX）作为干净配置下的默认模式；`main` 同步入口改动，不更换基座。`play`、裸 EXE、CMD、普通 `run --execute` 共用此默认，F1 可保存其他模式。`--console series-s`（或 `--series-s`）选择 Series S；指定 `--console series-x` 可覆盖旧 F1。`run --engine-defaults` 不读 F1。Series X 默认走游戏原生输出，不强制 1440p 或 DLSS；既有 1440p 补丁可显式选择。BVH、DLSS、帧生成的默认开关不变。已发布的 `.26` 仍是当时的 Series S 包，不回填。

| 对象 | 源码 SHA | EXE SHA-256 |
|---|---|---|
| 本项目候选 | `f1233529e0a6617133c0dfcbe28cbf57554c97d3` | `0e93955d143246e1e054e4f613b588cd6381bac985d255d18323e0ed74231a90` |
| NVIDIA 官方 [`v2026.11.30.03`](https://github.com/trustno1-coder/VIctory-NVIDIA/releases/tag/v2026.11.30.03) | `e1251c3199465565147711887351d80359162bb0` | `d178c927334740e0b49fdd81f0c12a332c29fe41c938ac5f6dd8412fcfea3711` |

## 实测：双方各运行一次

Windows、16 GB RAM、RTX 3060 Laptop 6 GB。相同隔离存档种子、各自空应用缓存，系统驱动缓存未清。两边走 `run --execute`；本项目带 `--engine-defaults` 且省略 `--console` 来验证引擎默认，NVIDIA 显式 `--console series-x`。两份日志均确认 **Xbox Series X、3840×2160 宿主交换链**。共同指定 `VICTORY_BVH_BUILDER=0`、1 MiB 缓冲门槛和 33.333 ms 目标间隔，不启用 DLSS、帧生成或替代输出分辨率。NVIDIA 二进制仍按其原版逻辑处理着色器和升频选择。先核验账户提示，按 A 为零点。

| 对象 | 到达阶段 | 实测结果 |
|---|---|---|
| 本项目 | +180 s 可见宿舍窗前，+275 s 可见移动／镜头教学提示 | +213～262 s 宿舍镜头 9 份周期报告中位 **2.4 FPS / 415.9 ms**；全轮私有提交峰值 **20,826 MiB**。宿舍仍有明显画面异常。没有发送移动／镜头指令，未验证实际操控；+279 s 主动结束。 |
| NVIDIA | 可见过场的一部分，到退出未确认同一宿舍 | 约 **+226.5 s** 自行退出；报错点为 D3D12 主机命令列表 `Close` 返回 **`0x8007000E`（`E_OUTOFMEMORY`）**，退出码是 `0x887A0005`，不据此另判设备挂起。全轮私有提交峰值 **22,143 MiB**。 |

未形成同阶段、同画质的配对样本，不能用这两次帧率或不同阶段峰值判性能或内存优势。只覆盖这一次冷 `run`，未测裸 EXE／CMD 的实机画面、暖缓存、开启 BVH 或更高配置。入口用例 10 项通过；未新增公开包。和早期 [Series S 对照](nvidia-release-baseline.md) 分开记录，原始日志、截图、存档仅留本机。
