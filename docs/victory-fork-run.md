# Series S：与最新版 victory-fork 的 `run` 对照

历史对照：当时选 [`fxceless/victory-fork`](https://github.com/fxceless/victory-fork) 远端默认分支；当前基线已改为 [VIctory-NVIDIA 正式发布](nvidia-release-baseline.md)。2026-11-30 实查远端 `HEAD → refs/heads/main`，`main` 与 `raytracing` 都是 `368967f8fea2a982cea134c5a051b2afe7d9fc8f`，与早期记录的 fork 提交相同。这里重新跑当前产品，不沿用旧帧率，也不拿 fork README 所链接的 NVIDIA 二进制代替。

## 构建与方法

- **A：** 未修改 fork `368967f8fea2a982cea134c5a051b2afe7d9fc8f`，独立 detached worktree，Rust `1.98.1`，`cargo build --locked --offline --target x86_64-pc-windows-msvc --release -p victory --features blake3/pure`。EXE SHA-256 `c238648467b0b67f5b4f48394e0e6a37d38fbb78413bec884570240cda110a43`。
- **B：** 公共 `.26` ZIP 对应的普通 EXE，标签 `v0.1.26-beta`，源码 `021f32b32c875a2dc126fd9fcd5faaef4168c81e`，EXE SHA-256 `a10306c8e61e8f417e6cb4bbc708db16488913302344bd919ccbadb0547184fa`。保留产品默认优化。
- A 用原生 `run <入口> --execute --console series-s`，B 同入口加 `--engine-defaults` 绕开 F1；使用独立的配置、存档副本和缓存目录。同设 `VICTORY_CARD_BUFFERS_MIN_MB=1`、`VICTORY_FRAME_INTERVAL_US=33333`、`VICTORY_BVH_BUILDER=0`，不加载 DLSS／帧生成，不强制快速渲染预设。冷应用缓存以 B/A/A/B 反序测试；暖缓存 A/B 各自只复制同版第二轮的 shader／PSO 缓存，系统驱动缓存不清。
- 六轮均确认账户提示后按 A、暖／冷均核对到同一宿舍窗前，采样结束才分别操作镜头和移动。确认四个静止取样时点后，取相同的 +213～262 秒窗口，覆盖 9～10 份周期报告。帧率和帧时间为周期报告中位数，不是逐帧分位。私有提交为窗口峰值，DXGI Local 是窗口内取样范围；不与共享显存相加。

## 结果

| 顺序 / 构建 | 实渲 FPS | ms/帧 | draw/帧 | 进程私有提交峰值 MiB | DXGI Local MiB | 显存缓冲上传／取回 MB/帧 |
|---|---:|---:|---:|---:|---:|---:|
| 冷 B1　本项目 | 9.1 | 109.90 | 4,432.5 | 16,159 | 4,640–4,652 | 54.85／66.95 |
| 冷 A1　fork | 7.8 | 128.55 | 4,453 | 16,560 | 4,750–4,768 | 55.65／60.70 |
| 冷 A2　fork | 7.8 | 128.20 | 4,452 | 16,596 | 4,729–4,759 | 56.00／60.80 |
| 冷 B2　本项目 | 9.1 | 109.40 | 4,449 | 16,192 | 4,664–4,692 | 55.10／67.70 |
| 暖 A　fork | 7.9 | 126.50 | 4,425 | 16,614 | 4,733–4,748 | 56.50／60.20 |
| 暖 B　本项目 | 9.3 | 107.40 | 4,479 | 16,402 | 4,699–4,707 | 56.90／67.90 |

- 这个采样场景里，B 的帧率冷两轮均高约 17%，暖单组高约 18%；私有提交少 401／404／212 MiB，DXGI Local 的采样范围也低。**回读反而多 6.25～7.70 MB/帧，上传大致不变；这是软件路径计数，未测 PCIe／DRAM 物理流量，不判带宽赢。**
- **画面不完全等价。** 冷 fork 两轮的同窗前画面均未显示角色正常的长马尾，暖 fork 样本中可见，不仅凭此推断具体缺失 pass。两版的右墙纸张仍有紫色，床位附近、阴影也有可见差异；部分差异随轮次变化。Draw 数接近不等于相同渲染工作，以上是场景匹配的实际体验对照，**不判等画质或全流程领先**。
- 本轮不覆盖开启 BVH、`play`、双击或 8 GB+。完整输出和截图只在本机隔离目录，未入仓、未发布新包。后续以新发布基线复核等画质与实际工作量。
