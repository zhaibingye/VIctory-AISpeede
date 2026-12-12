# VIctory beta.0.1.46 · Windows x64 归档预发布

**强闪警告：宿舍场景可能出现突发的红白强闪。对闪光敏感的用户请勿运行。** 本版保留项目归档前的图形运行时成果，不是稳定版，未通过完整画面、性能和长期稳定性验收。

## 本版内容

相较上一个可下载的 `.39`，本版包含 GFX10 到 DXIL 的着色器语义修正，以及纹理上传、描述符绑定、跨队列同步、半精度运算和管线缓存的六阶段整合工作。相对本地 `.45`，`.46` 只调整诊断计时和文档，普通渲染逻辑不变。未包含后续实验分支。不承诺帧率提升。

## 安装与启动

1. 下载 `Victory-AISpeed-XSS-beta.0.1.46-windows-x64.zip`，按同页 `SHA256SUMS.txt` 校验，完整解压到新目录。GitHub 的 Source code 不是运行包。请保留旧版本并备份存档。
2. 保留 `victory.exe` 同级的 `D3D12/` 和 `fidelityfx/`。使用自己合法持有的 Xbox Series 版游戏，在解压目录打开 PowerShell，将下列路径换成实际入口：

   ```powershell
   .\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
   ```

3. 出现账户提示后按手柄 A 或键盘 Enter 确认。F1 打开设置。没有已保存设置时默认 Series S、自动质量档超分、插帧关、原 Xbox BVH 关。首次启动可能重新编译着色器，无需删除存档、缓存或设置。

本包不含游戏、存档、着色器缓存或 NVIDIA DLL。项目许可和第三方运行库声明随包提供。

## 验证范围与已知问题

- 普通版在 RTX 3060 Laptop、Series S、DLSS Quality、插帧及原 Xbox BVH 关闭时到达宿舍教程，可转动镜头并正常关闭。不代表完整游戏可通关。
- 仍有开场长时间暗屏、餐馆人物面部发黑、贴图异常和宿舍强闪。部分启动在 16 GB 内存设备上因可用物理内存过低被测试监督程序提前终止。完整 BVH 路线未通过，不建议开启。
- 本次直接分发已封存的普通构建，未重新编译。EXE 构建提交：`9938dc4425f22925f11195f2a3a3cba4255e23fd`；发行标签仅另含文档变更。
- `victory.exe` SHA-256：`0a0a77af847808039d0e203c15a27db3054875080e0b21f6c6b4da26051e7e51`。

[玩家手册](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.46-beta/docs/usage.md) · [六阶段验证记录](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.46-beta/docs/gfx-stage-6.md)
