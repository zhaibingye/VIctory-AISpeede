# 着色器预编译与管线预热

普通 `play`、双击和普通 `run --execute` **不会先扫描全游戏**。运行时按需转译 Xbox 着色器并缓存结果，下一次命中时直接复用。D3D12 管线状态对象（PSO）另有缓存：已用过的管线可在后续加载阶段提早创建或从管线库读取，新遇到的管线仍可能在运行中编译。

## 提前转译着色器（不启动游戏）

在解压后的 Windows x64 启动器目录打开 PowerShell，用自己的游戏目录替换示例：

```powershell
.\victory.exe shaders "D:\你的游戏目录" --jobs 4
```

[`shaders`](../apps/victory/src/translate.rs) 扫描指定文件或目录，把能转译的容器提前写成宿主 DXIL 和绑定信息。它会探测本机 D3D12 设备以选择正确的转译路径，但不会执行游戏或替游戏创建完整 PSO。不指定 `--jobs` 时默认使用可用的逻辑核。

- 默认写入 `%LOCALAPPDATA%\victory\cache\shaders`。如果游玩时指定了 `VICTORY_CACHE_DIR`、`VICTORY_CONFIG` 或 `victory.toml`，预编译与游玩要使用同一缓存目录。`shaders` 不套用 F1 设置；转译器版本、生效的转译设置和宿主能力参与缓存键，目录相同不等于一定命中。
- 扫描支持可直接识别的 DXBC 容器和 SGD5 记录，跳过大于 2 GiB 的文件。未能扫描、解包或转译的内容不在预热结果里；不能据扫描量推算全游戏覆盖率。命令报告的 `shaders in the cache` 包含已命中的旧条目，不全是本次新转译。
- 按日志中的容器哈希预热时可用 `victory translate <路径> --warm <哈希列表文件>`；普通 `translate` 是分析／验证入口，不写游玩用的着色器缓存。

## 预热已记录的 D3D12 管线（可选）

```powershell
.\victory.exe play "D:\你的游戏目录\game_scarlett_master.exe" --set VICTORY_PIPELINE_BOOK=1
# 进入要预热的场景并退出后，用同一套缓存配置执行：
.\victory.exe warm --jobs 2 --limit 200
```

第一条在缓存的 `pipelines\` 目录记录这次运行创建的管线。第二条只为**已有记录**建立宿主 PSO，目的是预热当前适配器和驱动的缓存，不是离线扫描全游戏。示例限制为最多 200 条；默认会处理符合条件的记录，已完成或已标记失败的条目会跳过。驱动或转译配置变化后，不应假定旧缓存仍可复用。

着色器和管线预热都只可能减少对应的首次编译工作，不能保证消除新场景的卡顿。缓存与管线记录含游戏派生数据，留在本机，不提交或随包分发。实现分工见[运行架构](xss-runtime-architecture.md#2-从来宾命令到宿主-gpu)。
