# VIctory beta.0.1.30 · Windows x64

只用 DLSS 超分、不开插帧时，VIctory 现在默认通过 Streamline 的交换链代理呈现画面。此前 SDK 可能报告 `presentCommon() was not observed`，无法执行依赖呈现通知的逐帧清理。此修复不生成额外帧，不重复包装已有的插帧交换链；代理创建失败时保留原生显示。呈现检查只把 `Present == S_OK` 计为成功，不把窗口被遮挡计为显示成功。

## 使用

将 ZIP 完整解压到新目录，保留 `victory.exe` 同级的 `fidelityfx\` 目录。在命令行运行（替换为自己合法持有的游戏入口）：

```cmd
victory.exe play "D:\你的游戏目录\game_scarlett_master.exe"
```

默认仍为 Series S、BVH 开、自动质量超分、插帧关。已有 F1 偏好继续生效，不必清存档或缓存。无需设置呈现开关。包内不含游戏、存档或 NVIDIA DLL。

## 验证边界

本版修的是呈现通知，不是 BVH 剧情稳定性。高压力场景仍可能内存不足或因资源屏障访问异常退出，过场黑帧、局部材质和伸长几何仍是已知问题。没有证据表明本版能提高真实渲染 FPS 或净省特定容量的内存；实验性的 CPU 槽提交与窗口销毁诊断未纳入玩家包。
