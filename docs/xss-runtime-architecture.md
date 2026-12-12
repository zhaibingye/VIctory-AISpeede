# Xbox Series 游戏如何在 Windows 上运行

这里解释模块边界和数据怎样流动，不证明某个版本已通过实机。启动、加载和缓冲部分主要依据 `93919bfe`，呈现说明主要依据 `v0.1.32-beta@7a3e5b82`；较新的发布行为、验证范围和限制见[主线状态](main-status.md)与[代码审计](main-code-audit.md)。

**VIctory 是同进程兼容层，不是整机 Xbox 虚拟机，也不把整款游戏重编译成 PC 版本。** CPU 原生执行游戏 x86-64 代码；平台调用由项目的高层兼容实现、获准的宿主 API 或游戏 DLL 接手；Xbox 的 D3D12.X 语义由宿主 D3D12 重建，GFX10 着色器转成 PC DXIL。

```text
启动与配置 → 准备／映射 PE → 绑定导入、运行 TLS 与入口 → 来宾 x86-64
                       ├─ HLE：XMem、文件、存档、输入、音频、流式 IO
                       └─ D3D12.X：来宾资源与命令 → 宿主描述符、DXIL 和 PSO
                                  → 准备 / Execute / Fence / 必要的落地
                                  → 游戏最终平面 → PresentX → DXGI
```

超分在游戏原有重建的位置插入宿主命令，不在整帧呈现后再放大。

## 1. 启动、映射和来宾平台

1. [`main.rs`](../apps/victory/src/main.rs) 将 Windows 裸 EXE 与 CMD（[调用 `play`](../Play-VIctory.cmd)）归到正常入口；普通 `run --execute` 共用 [`play::prepare`](../apps/victory/src/play.rs)。F1、CLI 和图形后端的启动选择集中于 [`play/graphics.rs`](../apps/victory/src/play/graphics.rs)；目录配置另由 [`Config::load`](../crates/victory-core/src/config.rs) 检查，不让持久数据落入可清理缓存。仅绑定的 `run` 不执行来宾或初始化图形 SDK；`--engine-defaults` 则可执行来宾但绕过启动器设置，并不是“清空环境”。
2. [`run::run`](../apps/victory/src/run.rs) 设定主机档位，执行路线才探测图形功能。[`victory-pe`](../crates/victory-pe/src/lib.rs) 解析 PE32+。[`prepare`](../crates/victory-loader/src/prepare.rs) 在内存中生成可交给 Windows Loader 的映像数据；[`load`](../crates/victory-loader/src/windows.rs) 把缓存副本当 DLL 装载，由 Windows 处理映射、重定位和静态 TLS，不让系统先跑原入口、原 TLS 回调或原导入解析。缓存副本通过[同目录原子替换](../crates/victory-core/src/atomic_file.rs)发布；游戏原 EXE 不改写，映射完成后释放原始与准备字节。
3. [`bind_imports`](../crates/victory-loader/src/windows.rs) 填写普通和延迟导入槽。一般查找顺序是 **HLE／允许的宿主函数 → 游戏 DLL 导出 → 未实现 stub**；严格模式限制宿主回退，动态加载与导出查询也经过兼容层。即使导入槽都有地址，也不表示所有实现都齐全；默认未实现行为是陷阱，不是静默成功。执行时 `spawn_main` 初始化所需来宾 DLL、执行 TLS 回调并进入游戏原入口；TLS 与少数 CPU 指令有局部兼容，不是 CPU JIT。

F1 只保存设置并提出请求；[`lifecycle`](../crates/victory-hle/src/modules/lifecycle.rs) 负责挂起与退出，[`relaunch`](../crates/victory-hle/src/modules/lifecycle/relaunch.rs) 负责传递真实进程句柄。新进程在 `main` 的配置处理之前确认旧进程退出；超时或失败不会放行。该流程与游戏自行重启共用，不是渲染线程直接强退。

| 来宾接口 | 主要源码与边界 |
|---|---|
| XGameRuntime、文件、本地存档 | [`victory-hle/src/modules`](../crates/victory-hle/src/modules) 提供兼容入口。游戏目录作为 `G:`，临时区作为 `T:`，存档落在配置的数据根，[完整版本选择](../crates/victory-hle/src/modules/xgamesave.rs)不删除恢复数据；不是宿主登录或完整 Xbox 系统服务。 |
| XMem、DirectStorage | [`xmem.rs`](../crates/victory-hle/src/modules/xmem.rs) 管虚拟内存、物理页映射与别名；[`dstorage.rs`](../crates/victory-hle/src/modules/dstorage.rs) 管流式读、解压并写来宾内存。GPU 同步必须考虑这些写入与别名；来宾档位报告的容量不是 PC 进程预算。 |
| GameInput、音频、D3D12.X | [`gameinput.rs`](../crates/victory-hle/src/modules/gameinput.rs) 接 PC 输入，[音频](../crates/victory-hle/src/modules/audio.rs) 用宿主 WASAPI；[`d3d12x.rs`](../crates/victory-hle/src/modules/d3d12x.rs) 注册 XMem 桥并返回 Xbox 接口对象，不直接转发二进制 ABI 到 Windows D3D12。 |

## 2. 从来宾命令到宿主 GPU

[图形运行时分阶段记录](gfx-stage-6.md)按生产者和消费者说明各条路径的验证范围。跨层追踪时，来宾地址只定位候选；要分别确认映射、写入版本、宿主分配、视图和堆、实际提交顺序及完成凭证。描述符键未变不表示后备仍相同，宿主已录制也不表示 GPU 已完成。

- **命令与绑定。** [`list.rs`](../crates/victory-gpu/src/list.rs) 限制来宾内联包写法，使游戏走兼容的方法调用；[`draw.rs`](../crates/victory-gpu/src/draw.rs) 的 `State::prepare_for` / `bind` 与 [`descriptor/host.rs`](../crates/victory-gpu/src/descriptor/host.rs) 选择宿主管线、资源、偏移及描述符。缓冲视图的 `BufferBinding` 保存实际 `Shadow` 与范围，不能事后只靠来宾地址重新猜 owner。
- **转译与 PSO。** [`emit::translate`](../crates/victory-shader/src/emit/mod.rs) 从来宾容器里取出 GFX10 原生程序，经解码、控制流、寄存器／资源跟踪和 DXIL 生成，保留宿主绑定需求。Xbox wave64 到 PC wave32 有专门的改写、近似或拒绝路径，不能假定所有程序等价。[`shader_cache.rs`](../crates/victory-gpu/src/shader_cache.rs) 缓存翻译结果；[`pipeline/host.rs`](../crates/victory-gpu/src/pipeline/host.rs) 生成宿主 root signature 和 PSO，[`pipeline/make.rs`](../crates/victory-gpu/src/pipeline/make.rs) 管创建和等待策略。管线迟到、翻译拒绝、宿主创建失败及主动排除是不同原因。普通启动按需建缓存；显式的 `shaders` 或 `translate --warm` 才提前写转译缓存，`warm` 则只预热已记录的 PSO。见[手动预热与覆盖边界](shader-cache.md)。
- **数据与格式。** 普通缓冲由 [`shadow.rs`](../crates/victory-gpu/src/shadow.rs) 持有宿主后备并跟踪范围，按用途与预算放置。[`texture.rs`](../crates/victory-gpu/src/texture.rs) 处理纹理解铺排、暂存、上传及按实际宿主代次确定的别名复制；共享中转的旧分配由在途列表保活。匿名放置视图只规范化已知填充，不归并有不同地址、mip、范围或计数器的描述符。[`victory-formats`](../crates/victory-formats/src/lib.rs) 是格式算法；[`victory-pipeline`](../crates/victory-pipeline/src/lib.rs) 是转换／内容缓存框架，不是 GPU PSO 调度器。[`victory-game`](../crates/victory-game/src/lib.rs) 维护游戏版本识别等数据；看见通用 HLE 接口不等于兼容所有 Xbox 游戏。

## 3. 缓冲可见性与寿命

- **来宾地址不等于 PC GPU 地址。** [`memory.rs`](../crates/victory-gpu/src/memory.rs) 用 64 KiB 页目录和宿主 arena 支持按地址访问（包括 BVH）。正常启动启用 joined arena 与私有 CPU 来源，但仍有运行时准入条件。主线 `CpuSide::Private` 使用整段 CPU 私有后备；按槽提交／撤提交是实验。普通缓冲、地址 arena、实验稀疏缓冲与纹理 mip 驻留互不是同一套分配器。
- **上传要冻结同一版本。** `PageJournal` 记页变化，`SendCut` 在同一切点固定页代次、目录及描述符可见性。`Host::card_before` 通过 [`send::take`](../crates/victory-gpu/src/host/send.rs) 将当前内容复制入拥有的上传包，再确认 cut；不能靠将来从会被覆写的 staging 读取。块包仅能交给能用真实 Direct flight Fence 退役的调用点；块申请不齐可尝试完整的连续不可变包。正常入口的 `STREAM_SEND=1` 与缺省环境下仅减少取整的策略有别。
- **执行顺序不等于 CPU 可见。** [`queue.rs`](../crates/victory-gpu/src/queue.rs) 兑现来宾提交及等待，由 [`host.rs`](../crates/victory-gpu/src/host.rs) 的 `Host::submit` 处理依赖、延后准备、刷新及状态前导，然后送宿主队列。配套的比较列表可在同一 Direct 队列另一次 `ExecuteCommandLists`；不是改到另一条队列。允许在途时 relay 按真实 Fence 落地，必要的 GPU 写回与并发 CPU 写合并后才发布相应来宾结果。同步路径须确认 Fence 真值，不能把事件唤醒或设备移除的 `u64::MAX` 当成完成。
- **退役要看真正持有者。** 描述符、CPU 缓存、已录制及在途对象都可能保留资源。主线 loose 清扫仅在额外 `Shadow` 持有、空闲门槛与宿主资源引用检查均允许时移出目录，再交既有退役路径。移出目录不是销毁，销毁也不是立即归还系统驻留；不能从一次计数推断可安全清槽。历史消费者和等待实测另见[缓冲同步阶段记录](buffer-sync.md)。

## 4. 超分、合成与显示

- [`fidelityfx.rs::ffxDispatch`](../crates/victory-hle/src/modules/fidelityfx.rs) 区分游戏原有超分与其他效果。DLSS 或 PC FSR 在原派发点接管同一帧的颜色、深度和运动矢量，走不通时按能力和尺寸条件回退，不对不支持的宿主尺寸盲调游戏 DLL。选择和初始化是两步：[`play/adapter.rs`](../apps/victory/src/play/adapter.rs) 用默认 D3D12 设备 LUID 提供下载前提示；运行时还要确认实际设备的 SDK 功能。
- **排队的是哪张图？** [`queue::present`](../crates/victory-gpu/src/queue.rs) 收到 `PresentX` 时用 [`Queued::pin`](../crates/victory-gpu/src/display_plane.rs) 固定资源代次，不提前保存 `StateBefore`。消费时 `at_present` 读该代次的状态，`record_entry` 把入口交给原提交前导处理迟到的写者。单平面无 HUD 副本由[录下该复制的宿主列表](../crates/victory-gpu/src/host.rs)携带；实际提交或重发时才按执行顺序发布。对象还活着，不等于其内容没有被改写。
- **UI 混到哪一帧？** 双平面 FSR 路径只有在新输入就绪、格式和 SDK 输出等满足条件时才启用。[基础合成](../crates/victory-gpu/src/compose.rs)同时写完整基础帧、场景和预乘 UI。[生成回调](../crates/victory-gpu/src/streamline/fsr/display.rs)按同一 SDK 帧 ID 和输出资源核对，生成中间场景后在原命令列表混入 UI，再恢复输出状态。基础帧不等回调补 UI；采样不准入时保留原合成路径。
- **何时能释放？** `Present == S_OK` 不是 GPU 完成通知。普通 DXGI 交换链销毁或调整尺寸前，`Host::native_present_retired` 在最后一次 `Present` **之后**发出并核对同队列 Fence；不能用呈现之前的提交 Fence 代替。此等待不在逐帧路径。FSR 代理继续走自己的退役流程。
- [`streamline.rs`](../crates/victory-gpu/src/streamline.rs) 自 `.30` 起，在 DLSS SR 已就绪且走原生显示链时默认建立代理以传递呈现通知，失败仍保留原生显示，不重复包裹插帧链。只把 `Present == S_OK` 当成功；成功不证明画面正确，也不等于显示器物理扫描。原版间接光／反射与 [`ambient.rs`](../crates/victory-gpu/src/ambient.rs) 的关 BVH 补偿、以及单独的水体体积光照，不是同一个功能开关。

[旧 `.26` 架构审计与合成验证](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.30-beta/docs/xss-runtime-architecture.md#证据与下一步)保留在发布标签快照中。当前已知实机结论见[主线状态](main-status.md)及[画面验收](xss-render-correctness.md)；捕获或回放按[诊断工具文档](replay.md)单独进行，不把插桩负载算入正常帧率。
