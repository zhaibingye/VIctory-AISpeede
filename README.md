# VIctory：Xbox Series S 模式

本项目只做 Xbox Series S（XSS）模式。**当前验收目标：在本机 Windows PC（16 GB RAM + 6 GB 独立显存）上，成功进入画面正确、实际可操作的 3D 场景，并在同一场景实测能转动镜头、移动角色。** 这套硬件是本阶段的验收条件。启动、菜单、过场或仅渲染出 3D 画面都不算通过。**目前尚未验收。**

在达成前，用按 A 开始到进程自行崩溃或退出的数据做对照，记录到达阶段、退出原因和资源趋势；不以多撑几秒代替可操作。具体流程见[实机对照](docs/development.md#实机对照)。架构和技术栈不限。

源码从 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的提交 [`6b3ce6ce54288df514585caa6880f91468c8bc54`](https://github.com/fxceless/victory-fork/commit/6b3ce6ce54288df514585caa6880f91468c8bc54) 起步，感谢 [VIctory](https://github.com/Marvisak/VIctory)、[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 和各分支的贡献者。[Xenia](https://github.com/xenia-project/xenia) 只作思路参考，不合用就不用，也不是项目依赖。

- [开发原则](docs/development.md)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
