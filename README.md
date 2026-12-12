# VIctory：Xbox Series X / Series S

VIctory 是在 Windows 进程内运行 Xbox Series 游戏代码的兼容层：原生执行 x86-64 游戏代码，适配平台接口，将 Xbox 图形命令和着色器转换为宿主 D3D12 工作。它不是整机模拟器，安装包不含游戏。

**归档版本：[beta.0.1.46（Windows x64 预发布）](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.46-beta)。** 项目停止维护，保留源码和历史下载。感谢所有参与开发、测试和反馈的朋友。

**强闪警告：宿舍场景可能出现突发的红白强闪。对闪光敏感的用户请勿运行。** 本版仍有开场暗屏、人物材质异常和内存压力，未通过完整游戏与长期稳定性验收。请先阅读[发行说明](docs/release-0.1.46.md)。

## 快速开始

1. 下载 [Windows x64 ZIP](https://github.com/zhaibingye/VIctory-AISpeede/releases/download/v0.1.46-beta/Victory-AISpeed-XSS-beta.0.1.46-windows-x64.zip)，完整解压到新目录。GitHub 自动生成的 `Source code` 不是启动器。
2. 使用自己合法持有的 Xbox Series 版游戏，在解压目录打开 PowerShell，指定自己的游戏入口：

   ```powershell
   .\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
   ```

3. 等画面出现账户提示再确认。Xbox 手柄的 `A` 对应键盘 `Enter`。如需双击启动，将 `victory.exe`、`Play-VIctory.cmd`、`D3D12\` 和 `fidelityfx\` 一并放到游戏入口旁。

空 F1 时默认 **Series S、自动质量档超分、不开插帧、不开原 Xbox BVH**；已保存的设置仍生效。见[玩家手册](docs/usage.md)。

## 操作方法

**移动**用 `W A S D`，**转视角**用 `I J K L`，按 `F1` 打开设置。[完整按键、鼠标与 F1 操作](docs/usage.md#键盘操作)。

### 开启鼠标控制

在 F1 中启用 **捕获鼠标（Mouse Capture）** 并保存后重启。见[鼠标说明与单次启动参数](docs/usage.md#开启鼠标控制)。

## 开发目标

以 Windows、16 GB RAM + 6 GB 独显为开发目标配置，先保证对应 Xbox 档位应有的画面和可操作性，再减少实际帧开销、内存、显存与搬运。这个配置不是全游戏可以玩的保证。不用插帧、降画质或少绘制来证明基础帧提速。

## 文档入口

| 我想了解 | 去哪里看 |
|---|---|
| 安装、升级、操作、配置和故障排查 | [玩家手册](docs/usage.md) |
| 当前版确认过什么、还有哪些限制 | [主线状态与验证边界](docs/main-status.md) |
| 下载、版本来源、ZIP／EXE 校验 | [发布记录](docs/releases.md) |
| 架构、开发规范、验证方法和历史研究 | [文档导航](docs/README.md) |

早期代码来源与贡献者致谢见[历史版本记录](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.29-beta/README.md#当前证据与验收)。项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[游戏资料管理规则](docs/asset-policy.md)。
