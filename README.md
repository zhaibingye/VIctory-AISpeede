# VIctory：Xbox Series S 模式

本项目只做 Xbox Series S（XSS）模式。**最低准入配置是 Windows PC、16 GB RAM + 6 GB 独立显存。目标是在同等正确画面、同一可操作场景下，相对最新版 `fxceless/victory-fork` 明显提高实际渲染帧率，并降低内存、显存与带宽开销。** 每轮固定并记录上游默认分支和本分支的完整提交；分叉点不是性能基准。优化的是通用路径，不为本机单做低配版，也不能让更高配置更慢或更卡。优先消除通用的内存、显存和搬运浪费，不靠降画质、删渲染工作或给所有机器套固定资源上限达标。

**已验证首次可控：** 本机在 `3845c25` 的 `run --execute --console series-s` 路径进入监狱宿舍，同一场景内已独立验证左右转镜头、走动改变角色位置并推进教学。启动、菜单、过场或仅渲染出 3D 画面均不算通过。这条历史基线在宿舍约 4–5 FPS；后续画面仍有瑕疵，`play` 尚未跑通。首次可控是准入证据，不是已超越上游或正常可玩的结论。

下一步用游戏自然保存留下可复用的实机场景，在同等画面下比较性能和资源成本，并让正常入口 `play`（含双击）也能启动到可操作场景。对未跑通的入口仍记录从按 A 到进程自行退出的数据，但不把多撑几秒当作进展。具体流程见[开发原则与实机对照](docs/development.md)。架构和技术栈不限。

源码从 [fxceless/victory-fork](https://github.com/fxceless/victory-fork) 的提交 [`6b3ce6ce54288df514585caa6880f91468c8bc54`](https://github.com/fxceless/victory-fork/commit/6b3ce6ce54288df514585caa6880f91468c8bc54) 起步，感谢 [VIctory](https://github.com/Marvisak/VIctory)、[VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) 和各分支的贡献者。[Xenia](https://github.com/xenia-project/xenia) 只作思路参考，不合用就不用，也不是项目依赖。

- [开发原则](docs/development.md)
- [构建包版本命名](docs/development.md#构建包版本)
- [游戏资料管理规则](docs/asset-policy.md)

项目采用 GPL-3.0-or-later，见 [LICENSE](LICENSE)；例外见[资料管理规则](docs/asset-policy.md)。
