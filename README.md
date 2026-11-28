# VIctory：Xbox Series S 模式

本项目只做 Xbox Series S（XSS）模式。**最终目标是整体优化这条运行路径，降低最低配置，让 Windows PC 在 16 GB RAM + 6 GB 独立显存上也能正常玩，同时不让更高配置在同等画面和工作量下更慢或更卡。** 这套硬件是验证配置下限的基准，不是唯一优化对象，也不为它单做一个低配版。优先消除通用的内存、显存和搬运浪费，不靠降画质、删渲染工作或给所有机器套固定资源上限达标。

**当前里程碑：** 在本机这套配置上进入画面正确的实际 3D 场景，并在同一场景实测输入分别改变镜头朝向和角色位置。启动、菜单、过场或仅渲染出 3D 画面均不算通过。**目前尚未达到这个里程碑。**

跑通一个场景只是第一步，不等于正常可玩。达标后，用游戏自然保存留下可复用的实机场景，比较同场景的性能和资源成本，并验证从正常启动能进入可玩的场景。达标前用按 A 到进程自行退出的数据判断瓶颈，不把多撑几秒当作进展。具体流程见[开发原则与实机对照](docs/development.md)。架构和技术栈不限。

源码从 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的提交 [`6b3ce6ce54288df514585caa6880f91468c8bc54`](https://github.com/fxceless/victory-fork/commit/6b3ce6ce54288df514585caa6880f91468c8bc54) 起步，感谢 [VIctory](https://github.com/Marvisak/VIctory)、[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 和各分支的贡献者。[Xenia](https://github.com/xenia-project/xenia) 只作思路参考，不合用就不用，也不是项目依赖。

- [开发原则](docs/development.md)
- [构建包版本命名](docs/development.md#构建包版本)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
