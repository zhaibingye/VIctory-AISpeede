# 发布记录

普通发布包和诊断包分开。公开附件与构建目录不是同一回事：发布只用指定版本的普通构建，不从包含存档、缓存和日志的运行目录打包。未经用户授权不发布、替换或下架。

源码、构建与真游戏验收的区别见[主线状态](main-status.md)。本地交付另记，不作为公开下载入口。

## 归档预发布：beta.0.1.46

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.46-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.46-beta/Victory-AISpeed-XSS-beta.0.1.46-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.46-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.46-beta` → `4a4ace3ccdde8ed468e558bf629275138ed32c4b`。普通 EXE 构建于 `9938dc4425f22925f11195f2a3a3cba4255e23fd`，至标签只有文档变更。已从公开链接匿名下载两件附件，核对全部 17 个 ZIP 成员和原封存 EXE。
- **ZIP SHA-256** `2a1741c0873597809688ce8e5a54d5693d6fd52cd2a1512e815a0d09ccbd6bea`；**EXE SHA-256** `0a0a77af847808039d0e203c15a27db3054875080e0b21f6c6b4da26051e7e51`。
- 分发已封存的普通版，未重新构建。**仍有突发强闪、材质异常和内存压力。** 运行前请阅读[发行说明及验证范围](release-0.1.46.md)。

## 上一预发布：beta.0.1.39

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.39-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.39-beta/Victory-AISpeed-XSS-beta.0.1.39-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.39-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.39-beta` → `f6ad5624b4d5d64136b8c40326dfb02345ebdb68`。随包普通 EXE 构建于 `06b6f9854c693855d5412d2390567a6a1d0b305f`；至标签只添发行说明。匿名回下载核对两件附件、17 个 ZIP 成员和实测 EXE。
- **ZIP SHA-256** `6f621906a558cba4dee0028d700174ba81783d767b69a467fb784481e34a9a20`；**EXE SHA-256** `2493d4c7f0f98f365290e79f283d7fb48ed8c5376c69ddcfd91c1a36ce164d51`。
- 改进游戏入口错误提示，修复恢复焦点或关闭 F1 时的鼠标输入交接，不改渲染或默认配置。实机验证范围见[本版说明](release-0.1.39.md#验证范围)。

## 已撤下：beta.0.1.40

GitHub 发布及附件已删除，不再提供该版本的公开下载。源码标签 `v0.1.40-beta` 和[历史发行说明](release-0.1.40.md)保留，主线中的修复未回退。

## 上一预发布：beta.0.1.38

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.38-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.38-beta/Victory-AISpeed-XSS-beta.0.1.38-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.38-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.38-beta` → `92557e90a6b0ecf604987cf02ab1c225b6a39939`。随包 EXE 构建于 `2e604b154fa13828646c9e3120a06ead65e924ed`，至标签只有发行文档改动。匿名回下载两件附件，确认 17 个 ZIP 成员和包内实测 EXE 一致。
- **ZIP SHA-256** `b08fa64949c0fcd5491fb9b7b7d41d6e685158d59960f46e618a9bb45b798f6a`；**EXE SHA-256** `f7443fa77d0370ce7e18369385006cdf87b753e4061ffb994a903f91589c5139`。
- 修复正常窗口关闭及窗口过程的生命周期，不改变渲染和默认配置。和公开 .35 的本机同窗暖对照未测到基础帧回退，不作为提速或所有场景通过的证明。见[本版验证范围](release-0.1.38.md#验证范围)。

## 上一预发布：beta.0.1.35

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.35-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.35-beta/Victory-AISpeed-XSS-beta.0.1.35-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.35-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.35-beta` → `eedfb7c01584b8a3561a93bd0ffce9ce1cfb7f67`。随包 EXE 构建于 `4b4ecc5ff6dfd71f3c8ea225c7ef605cf9f676ae`；至标签只有文档改动。打包校验 17 项白名单，并从公开链接下载两件附件，确认与本地包完全一致。
- **ZIP SHA-256** `dcca0856959ee16125261607d4fd10088fbbfad54460bb67eb6ef3deaaa0d632`；**EXE SHA-256** `25565b224e97b014bbd883e12c90533cd3bdab6f6e10c138a2467e1388473efb`。
- 修复宿舍蓝门的几何拉伸，沿用已实机验收的普通 EXE，发布时未重跑游戏。默认不变，保留旧版附件。见[使用及验证范围](release-0.1.35.md)。

## 上一预发布：beta.0.1.34

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.34-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.34-beta/Victory-AISpeed-XSS-beta.0.1.34-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.34-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.34-beta` → `62b530094147d519a83a2f61c3c1dca59d358c7d`。从公开链接回下载两件附件，确认 ZIP、17 项白名单和包内实测 EXE 一致。
- **ZIP SHA-256** `3df4b32a702a10b6b0dd2e826eaef6949bd753cff66573e7fe78a8c7c8dd9103`；**EXE SHA-256** `be1961a4f22217605604342b815b83459cceb7783bcc4d2235b36f1023671cda`。
- 随包部署 Agility SDK 1.620.2，DLSS 下载显示进度；不含 NVIDIA DLL 或游戏资料。仅验证 D3D12 加载、离线下载和控制台进度，未用本版运行游戏。见[本版验证范围](release-0.1.34.md#验证范围)。

## 上一预发布：beta.0.1.32

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.32-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.32-beta/Victory-AISpeed-XSS-beta.0.1.32-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.32-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.32-beta` → `7a3e5b8268d2cd89d96b34a966b0da0b938622e4`。发布时从公开地址回下载 ZIP，核对了 13 项文件清单、包内校验值及 `build-info.txt`。
- **ZIP SHA-256** `6430b914dab7947c849c1c60622e855aeefb08a1a377ca07b40866d733dbc902`；**EXE SHA-256** `ebbc5bc493ba9b12698fc70cefab5c3eb0a82a9b10a34da3340db2ce9c844c88`。
- 默认不开插帧。修正 FSR 双平面 UI、呈现时的资源状态、单平面副本的提交顺序，以及普通 DXGI 后缓冲的退役。不含基础帧性能实验。见[本版验证范围](release-0.1.32.md#验证范围)。

## 本地交付与校验

[`beta.0.1.33`](release-0.1.33.md) 是仅本地的 Windows x64 release，构建提交 `8d252b00a91ad804781bc0b506d1effae75bb529`，未公开发布。按包内 `build-info.txt` 核对原构建，不拿当前源码重建的 EXE 代替。校验了 17 项白名单，运行验证只覆盖 D3D12 设备及 DLL 加载。

- **ZIP SHA-256** `3a358b7a4ba2f5e35567401c20eabe42d694e22d118b50f803741a5b5630c855`。
- **EXE SHA-256** `ae426daf6888bcfbdb9b446d16635f849c13a02fac7bebe6802a543ce6ec240a`。

## 上一预发布：beta.0.1.31

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.31-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.31-beta/Victory-AISpeed-XSS-beta.0.1.31-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.31-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.31-beta` → `51d0c109f74b33d90ed444dc5c8429dea0177e21`。**ZIP SHA-256** `e03ae2dec8c0413cd0cf1b3f20914bfe855f575c5a42b3878bda66db5485ba5d`；**EXE SHA-256** `32ee792bc8f7db5c1f7b02d9113552e5fd12dfed6fe86bcaa2381ad8aaebdfb2`。
- 默认关 BVH，水体光照修复常开，包含纹理别名、描述符、存档恢复和 F1 进程交接修正。见[本版说明及限制](release-0.1.31.md)。

## 上一预发布：beta.0.1.30

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.30-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.30-beta/Victory-AISpeed-XSS-beta.0.1.30-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.30-beta/SHA256SUMS.txt)。
- **源码标签** `v0.1.30-beta` → `e58315eaa483f2e1cd243a5b6e24ededc49f7307`。**ZIP SHA-256** `fa476a3bb657147004e2f34a50af0a2626ff90e33713dc437c3b38763be56f24`；**EXE SHA-256** `275799455b5146199a1ad3bce062ab1bfa95ec900b9ce30d9f2ad6cf57f2b22c`。发布时从公开地址回下载，核对 13 项包内白名单与校验清单。
- 只用 DLSS 超分时默认将呈现通知送达 Streamline，不改变插帧默认，不包含实验性的 BVH 退役策略或后来恢复的水体光照默认。见[本版说明及限制](release-0.1.30.md)。

## 上一预发布：beta.0.1.29

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.29-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.29-beta/Victory-AISpeed-XSS-beta.0.1.29-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.29-beta/SHA256SUMS.txt)。
- 修复 DLSS 预算警告中断 FSR 插帧；状态条按同一统计周期的已确认呈现估算帧率。另修正 wave32 着色器缓存键。玩家默认 BVH 开、自动质量超分、插帧关。见[使用说明和限制](release-0.1.29.md)。

## 上一预发布：beta.0.1.28

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.28-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.28-beta/Victory-AISpeed-XSS-beta.0.1.28-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.28-beta/SHA256SUMS.txt)。
- 默认开启原 Xbox BVH 构建与配套缓冲改进；保持质量档自动超分、帧生成默认关闭。保留显式覆盖和已保存的 F1 偏好。见[本版使用说明及限制](release-0.1.28.md)。标签和包内 `build-info.txt` 对应相同的主线提交，不替换旧包。

## 上一预发布：beta.0.1.27

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.27-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.27-beta/Victory-AISpeed-XSS-beta.0.1.27-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.27-beta/SHA256SUMS.txt)。
- 构建来源为合并后的主线，按 `v0.1.27-beta` 与包内 `build-info.txt` 追溯精确提交。普通 Windows x64 release；不覆盖旧版或设为 Latest。见[本版改动与限制](release-0.1.27.md)。
- ZIP 只含启动器、文档、校验清单和 EXE 旁已核验的 AMD DX12 运行库及许可证，不含游戏、NVIDIA DLL、存档或本机测试文件。

## 上一预发布：beta.0.1.26

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.26-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.26-beta/Victory-AISpeed-XSS-beta.0.1.26-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.26-beta/SHA256SUMS.txt)。未设为 Latest；旧发布保留。
- **源码标签** `v0.1.26-beta` → `021f32b32c875a2dc126fd9fcd5faaef4168c81e`（`arch/xss-buffer-sync`）。普通 Release：`cargo build --locked --offline --target x86_64-pc-windows-msvc --release -p victory --features blake3/pure`。公开 `main@dee46e34` 只更新下载教程，本地开发主线未推送。
- **ZIP SHA-256** `302dc9446b5b87a85dd90acf578837c337311a979840947f2d14229644778508`；**EXE SHA-256** `a10306c8e61e8f417e6cb4bbc708db16488913302344bd919ccbadb0547184fa`。从公开地址下载两项附件，校验 ZIP、包内六项与实际测试构建一致，并核对源码标签及 `.25` 仍公开。包中没有游戏、存档、缓存或日志。
- **改动与限制**：非 BVH 路线默认[按需分块不可变上传](stream-upload-study.md)，`--set VICTORY_STREAM_SEND=0` 可回退；支持的显卡保留各向异性点 mip。发布 EXE 冷缓存 `play` 已验证宿舍镜头和移动；过场黑屏、局部紫色材质及 BVH 高压失败未修，不宣称降低实际带宽、全流程稳定或 8 GB+ 无回退。

## 上一预发布：beta.0.1.25

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.25-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.25-beta/Victory-AISpeed-XSS-beta.0.1.25-windows-x64.zip) · [ZIP 校验文件](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.25-beta/SHA256SUMS.txt)。未设为 Latest，旧发布保留。
- **源码标签** `v0.1.25-beta` → `1c0a4d74c9d7567e6bb99d6f3f02087e18c1ea52`（`arch/xss-buffer-sync`）。普通 Release：`cargo build --locked --offline --target x86_64-pc-windows-msvc --release -p victory --features blake3/pure`。
- **ZIP SHA-256** `2ff391e5445a4c9491c67bec6f838c64499a2e11e588cf1ca810911aa1948799`；**EXE SHA-256** `9baba682747856460007b6ca9595e3a47365e0bf4dabf5a3a589ce8f43f8674a`。已从公开地址下载，并核对同一实测 EXE、ZIP 校验和六项白名单。没有打包游戏资料、存档、缓存或测试记录。
- **改动与限制**：小型可写缓冲显存放置默认开启；纹理暂存提前回收保持关闭，不包含冻结回读。确认冷缓存 `play` 到宿舍且可操控，过场黑屏、材质异常及 BVH 路线的宿主内存不足仍未解决。未验证 8 GB+ 是否无回退。见[画面验收](xss-render-correctness.md)与[实测取舍](writable-placement-study.md)。

## 上一预发布：beta.0.1.24

- [GitHub 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.24-beta) · [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.24-beta/Victory-AISpeed-XSS-beta.0.1.24-windows-x64.zip)。未设为 Latest；不要用 GitHub 自动生成的 Source code 压缩包当启动器。
- **源码标签** `v0.1.24-beta` → `6e62335a529a312d9cd2f1ea38f3e3dfe4060afe`（`arch/xss-buffer-sync`）。公开默认分支的中文下载教程更新于 `58db8471`；不是构建来源，本地开发主线没有推送。
- **构建** `cargo build --locked --offline --target x86_64-pc-windows-msvc --release -p victory --features blake3/pure`。
- **ZIP SHA-256** `c3ebdcf1fbef24008984394f3e7e80ed2b5f0ff4864e37d4c586b4561d8342a4`。
- **EXE SHA-256** `cd94f3797f86f1b11a0ad403bfd07ec4da05848e2e148e600e88a5afb9cbfe77`。
- 从公开下载复核了两层校验、源码标签和 ZIP 内六项：`victory.exe`、`Play-VIctory.cmd`、中文 `README.md`、`LICENSE`、`build-info.txt`、`SHA256SUMS.txt`。外附的 `SHA256SUMS.txt` 校验 ZIP，包内同名文件校验 EXE。
- **行为**：`play`、双击和普通 `run --execute` 共用旧 `run` 的渲染默认与 F1 保存项；不再强制加载 `.23` 的快速预设或开发探针。`--engine-defaults` 是跳过 F1、直接继承调用环境的排查入口。
- **验收范围**：本机宿舍转镜头和移动已确认；冷启动过场仍可能黑屏，局部材质仍可能异常。开启 BVH 的高压路线未通过，未证明等画质领先或 8 GB 及以上显卡无回退。见[过场黑屏与回退实测](launch-render-history.md#过场黑屏与回退实测beta0124)。

## 历史版本

- **beta.0.1.21**：按用户要求，在 `.24` 公开下载与 README 链接确认后移除了旧 GitHub Release 和下载附件；保留[源码标签](https://github.com/zhaibingye/VIctory-AISpeede/tree/v0.1.21-beta)、本地包和存档。源码 `ffe0bb27c2eec1f376dfb8f532eefac2dda0a72e`，历史 ZIP SHA-256 `2600e2d690cb8fb35d8a5779cc5f91a8ced82e0246d6d37a6fd995344fb3f2ba`。当时公开包仍为旧 `play` 行为；兼容性证据见[宿舍可控与脸部修复](launch-render-history.md#宿舍可控与脸部修复)。
- **beta.0.1.23**：只在本机测试，把旧 `play` 快速预设应用到两个正常入口；因过场反馈和画面差异，`.24` 只保留入口统一。`.23` 未发布。
- 更早的 [v0.1.0-xss-preview.43321ee](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.0-xss-preview.43321ee) 是独立的历史预览，此次替换未动。
