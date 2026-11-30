# VIctory：Xbox Series S 模式

本项目只做 Xbox Series S（XSS）模式。`beta.0.1.26` 在非 BVH 路线上默认按需分块上传，降低上传缓冲的内存占用，并修正支持设备的各向异性点 mip 过滤。已在 Windows、16 GB RAM、RTX 3060 Laptop（6 GB 独显）上用冷缓存的 `play` 进入宿舍并验证转镜头和移动。**仍有过场黑屏、局部材质异常和开启 BVH 后内存不足的问题；这是预发布，不代表全流程稳定。**

## 快速开始

1. 打开 [beta.0.1.26 预发布](https://github.com/zhaibingye/VIctory-AISpeede/releases/tag/v0.1.26-beta)，下载 Windows x64 的 ZIP 并解压。不要下载页面自动生成的 `Source code` 来当启动器。
2. 准备自己合法持有的 Xbox Series 版游戏（本次测试的是 `v1.0.2.1`）。在解压目录打开 PowerShell，替换下面的游戏入口路径后运行：

   ```powershell
   .\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe" --dlss off --no-framegen-ready --set VICTORY_BVH_BUILDER=0
   ```

3. 出现账户提示后按画面提示确认。也可以把 `victory.exe` 和 `Play-VIctory.cmd` 放在游戏入口旁，双击 `Play-VIctory.cmd` 启动。

**没有旧设置时，DLSS、帧生成和 BVH 光追默认关闭。** 以前在 F1 保存过的设置仍会读取，启动后可按 **F1** 检查，必要时修改后重启。开启 BVH 后加载仍可能内存不足。包中不含游戏或存档；更新前建议备份 `%LOCALAPPDATA%\victory`，不必删除旧缓存或存档。

## 开发目标

在画面和操作正确的前提下，尽量降低 RAM 占用、显存占用和内存带宽消耗。靠反复搬运数据来省空间、反而造成卡顿，不算优化。架构和技术栈不限。

源码从 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的提交 [`6b3ce6ce54288df514585caa6880f91468c8bc54`](https://github.com/fxceless/victory-fork/commit/6b3ce6ce54288df514585caa6880f91468c8bc54) 起步，感谢 [VIctory](https://github.com/Marvisak/VIctory)、[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 和各分支的贡献者。[Xenia](https://github.com/xenia-project/xenia) 只作思路参考，不合用就不用，也不是项目依赖。

- [开发原则](docs/development.md)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
