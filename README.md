# VIctory：Xbox Series S 模式

本项目只做 Xbox Series S（XSS）模式。**最终目标是整体优化这条运行路径，降低最低配置，让 Windows PC 在 16 GB RAM + 6 GB 独立显存上也能正常玩，同时不让更高配置在同等画面和工作量下更慢或更卡。** 这套硬件是验证配置下限的基准，不是唯一优化对象，也不为它单做一个低配版。优先消除通用的内存、显存和搬运浪费，不靠降画质、删渲染工作或给所有机器套固定资源上限达标。

**已验证首次可控：** 本机在 `3845c25` 的 `run --execute --console series-s` 路径进入监狱宿舍，同一场景内已独立验证左右转镜头、走动改变角色位置并推进教学。启动、菜单、过场或仅渲染出 3D 画面均不算通过。这条基线在宿舍约 4–5 FPS；后续画面仍有瑕疵，`play` 尚未跑通，不能称为正常可玩。

下一步用游戏自然保存留下可复用的实机场景，在同等画面下比较性能和资源成本，并让正常入口 `play`（含双击）也能启动到可操作场景。对未跑通的入口仍记录从按 A 到进程自行退出的数据，但不把多撑几秒当作进展。具体流程见[开发原则与实机对照](docs/development.md)。架构和技术栈不限。

源码从 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的提交 [`6b3ce6ce54288df514585caa6880f91468c8bc54`](https://github.com/fxceless/victory-fork/commit/6b3ce6ce54288df514585caa6880f91468c8bc54) 起步，感谢 [VIctory](https://github.com/Marvisak/VIctory)、[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 和各分支的贡献者。[Xenia](https://github.com/xenia-project/xenia) 只作思路参考，不合用就不用，也不是项目依赖。

- [开发原则](docs/development.md)
- [构建包版本命名](docs/development.md#构建包版本)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
