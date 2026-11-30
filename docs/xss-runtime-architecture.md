# Xbox Series S 游戏如何在 Windows 上运行

核对的是公开 `v0.1.26-beta` 的实际构建源码 `021f32b32c875a2dc126fd9fcd5faaef4168c81e`（`arch/xss-buffer-sync`），不是旧 VNME，也不是未修改的性能对照。下面的源码路径相对于该标签；本机实作树在 `依赖/xss-buffer-sync`。没有分析或保存游戏原始内容。

**这是同进程兼容层，不是把整款游戏重编译成 PC 版本，也不是启动一个 Xbox 虚拟机。** CPU 执行原来的 x86-64 游戏代码；平台调用由高层兼容实现或 Windows API 接手；Xbox 图形命令重建为宿主 D3D12 命令，Xbox GPU 着色器在运行期转译成 PC 驱动能接收的 DXIL。

```text
用户提供的 Xbox EXE、DLL、资源
    ├─ PE 装载 → 原始 x86-64 游戏代码在 Windows 进程内执行
    │             ├─ 平台调用 → HLE / 允许的 Windows API / 游戏自带 DLL
    │             └─ D3D12.X  → 来宾对象、命令列表、队列和资源同步
    │                              ├─ Xbox GFX10 着色器 → DXIL → 宿主 PSO
    │                              └─ 宿主 D3D12 执行 → DXGI 送显
    └─ 流式读文件、解压 → 来宾内存 → 必要时解铺排 / 上传到 GPU
```

## 1. CPU：加载、绑定、运行，不做整段指令转译

1. [`apps/victory/src/main.rs`](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.26-beta/apps/victory/src/main.rs#L201) 把裸 EXE 和 `play` 引到 `play::prepare`；普通 `run --execute` 也走它。`--engine-defaults` 绕开 F1 启动设置，`run` 不带 `--execute` 只映射和绑定，不调用游戏入口。三条执行路线最终都进 `run::run`。
2. [`victory-pe`](https://github.com/zhaibingye/VIctory-AISpeede/tree/v0.1.26-beta/crates/victory-pe) 读原 PE32+ 的节、导入、入口和 TLS。`victory-loader::prepare` 生成本地缓存副本：让 Windows 把它当 DLL 映射，但不让 Windows 提前跑游戏入口、TLS 回调或导入解析。`windows.rs::load` 通过 Windows 装载器完成映射、重定位与静态 TLS 分配；原 EXE 不被改写。
3. `LoadedImage::bind_imports` 填写原导入地址表（普通和延迟导入均处理）。通常按 **项目实现的 HLE → `HostPolicy` 允许的宿主函数 → 游戏自带 DLL 的导出 → 未实现 stub** 查找。缺失默认在实际调用时报告并中止，`--unimplemented zero` 是诊断策略，不等于已实现。动态 `LoadLibrary` / `GetProcAddress` 也经过兼容层。
4. [`LoadedImage::spawn_main`](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.26-beta/crates/victory-loader/src/windows.rs#L386) 在线程中依次初始化游戏 DLL、运行主映像的 TLS 回调，再跳到原始入口。映像从 EXE 变成 DLL 后硬编码的 TLS 槽有兼容修正；`console_insn.rs` 也处理少数宿主缺少的 CPU 指令。这些是局部适配，不是 CPU JIT 或跨架构转译。

## 2. 平台：游戏看到的是 Xbox 接口

`victory-hle` 提供来宾可调用的 `extern "system"` 方法及接口对象，而不是运行 Xbox 系统固件。入口 [`apps/victory/src/run.rs`](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.26-beta/apps/victory/src/run.rs#L44) 选 Series S 并建立游戏文件、临时区与本地存档的映射。例如：

| 调用类别 | 宿主侧做什么 |
|---|---|
| `XGameRuntime`、用户、存档、文件 | 提供项目实现的接口；按已实现范围呈现本地／离线行为，把来宾驱动器路径映射到用户游戏目录或隔离的数据目录。见 HLE 的 `modules/xgameruntime.rs`、`files.rs`、`xgamesave.rs`。 |
| `XMem` | 通过 Windows 虚拟内存和 section 实现来宾分配、地址限制、页映射和物理页别名；把分配／映射／写入信息通知 GPU 侧。代码给 Series S 标题报告 7,776 MiB，这不是 Windows 进程 RAM 上限。见 `modules/xmem.rs`、GPU `console.rs`。 |
| GameInput、音频、DirectStorage | 输入取自 PC（包括 XInput），音频通过宿主 WASAPI；流式读文件和解压通过兼容层工人线程写进来宾地址／页，并维护请求完成顺序。见 HLE 的 `gameinput.rs`、`audio.rs`、`dstorage.rs`。 |
| `d3d12_xs.dll` | `modules/d3d12x.rs::create_device` 给 `victory-gpu` 接入 XMem 分配和映射，再返回实现 Xbox 接口的设备对象。不是把同名调用原样交给 PC 的 D3D12。 |

## 3. 图形：命令转换与 Shader 转译是两条不同的工作

**命令和绑定。** 游戏可在 Xbox 的命令列表内联写包。兼容层的 `list.rs` 把这条快路径的限位保持为零，让游戏转到方法调用；`device.rs`、`resource.rs`、`descriptor/host.rs`、`draw.rs` 保留游戏看到的状态，并在真正的 draw/dispatch 前建立宿主 PSO、绑定宿主描述符和后备资源、安排状态切换。例如 `draw.rs::State::prepare_for` 先拿到宿主管线，再把来宾顶点／索引地址定位到宿主 buffer 及其偏移，最后才记录宿主 `DrawInstanced` 等命令。

**着色器和 PSO。** 游戏创建管线时传入 shader container，不要求事先把游戏文件全部转好。[`victory-shader::emit::translate`](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.26-beta/crates/victory-shader/src/emit/mod.rs#L468) 从 DXBC 容器取 `DXIL/ACCC` 部分所携的 Xbox GFX10 原生程序；译码后构成 IR/SSA，重建控制流，追踪寄存器里的资源地址／描述符来源和输入输出，再生成 PC DXIL 及所需绑定信息。原容器叫 DXIL 不代表其中内容可直接交给 PC。64-lane Xbox 程序遇到 32-lane PC 设备也需专门处理跨 lane 行为，有拒绝或近似路径，不假定所有 shader 等价。`shader_cache.rs` 按内容、翻译器和设置缓存这个结果；`pipeline/host.rs` 用结果生成宿主 root signature 与图形/计算 PSO，`pipeline/make.rs` 管异步创建和等待预算。管线迟到、翻译拒绝、宿主拒绝和主动排除是不同原因，都可导致某条命令没有画。`victory translate` / `shaders` 的文件扫描只是预热，游戏运行仍以内存里真正交来的 shader 为准。

## 4. 显存、同步和送显：同一帧怎样从录制跑到屏幕

Xbox 统一内存下，游戏可把 CPU 地址交给 GPU；在独显 PC 上，这个地址**不是宿主 GPU 地址**。当前发布树的桥梁主要是 [`shadow.rs`](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.26-beta/crates/victory-gpu/src/shadow.rs)：普通缓冲用 `Shadow` 持有可绑定的宿主后备；跟踪已知读取、写入范围与脏数据，必要时刷新、上传或把 GPU 写回合并到游戏内存。显存放置受预算，不是每个缓冲都上显存。`.25` 的小型可写缓冲准入改的是**放置**，`.26` 的按需分块改的是**不可变上传包的分配及退役**，没有删除同步语义。

- **纹理**是另一条路径：`texture.rs` 把 Xbox 平铺布局按需解铺排到 staging，再上传到宿主纹理；`victory-formats` 提供布局、BCPack、XMA 等纯格式处理。`victory-pipeline` 是内容寻址缓存/转换框架，不是 GPU PSO 调度器；`victory-game` 留游戏专属格式和兼容线索，核心 GPU/HLE 并不等于支持所有 Xbox 游戏。
- **裸 GPU 地址**有 `memory.rs` 的 64 KiB 页目录和 arena（例如 BVH）。这是现行 Shadow 路径的专用地址映射，不是统一稀疏 GPU 缓冲。`tiles.rs` 还另有 `VICTORY_LEVELS_ON_DEMAND=1` 的实验性纹理 mip 驻留（默认关）。两者都不等于本地 `main` 的 `SparseBacking` 硬件夹具，更不等于未采用的 VNME。
- **提交和落地**：`queue.rs::execute` 接收来宾提交与等待；[`host.rs::submit`](https://github.com/zhaibingye/VIctory-AISpeede/blob/v0.1.26-beta/crates/victory-gpu/src/host.rs#L5840) 处理刷新、必要的前导命令和资源状态，再提交宿主队列。允许异步时把提交记为在途 flight；relay 按真实 Fence 判断完成，取回需要的字节、合并并按序向来宾发布结果，最后复用相应资源。CPU 录制完命令、GPU 执行完、CPU 已看到正确数据是三件事；设备移除不能当作完成。
- **呈现**：`queue.rs::present` 接受 `PresentX`；`host.rs::present_planes` 获取宿主纹理。Series S 有效的场景和 UI 双平面由 `compose.rs` 缩放、合成到 DXGI 后台缓冲，再送显；支持的单平面可复制。应用层请求过 Present 不代表 GPU 已画出正确内容，甚至 DXGI 成功也不能证明上游像素正确。

## 证据与下一步

本次只读代码并跑合成验证，**未修改运行时代码，未启动游戏**。普通系统临时目录下，Loader 46 项、HLE 175 项通过（另有两项忽略）；Loader 的 `hle-probe` 真实映射了合成 PE、绑定 HLE／宿主／自带 DLL 并执行回调。两项 Shader 定向用例和实际 D3D12 双平面合成像素夹具通过。另一次用包含非 ASCII 路径的临时目录，HLE 测试末尾原样传给宿主的窄字符 `fopen` 断言失败；不把正常临时目录的通过外推成任意路径均可用。

接下来适合挑一个真实宿舍帧，逐个对齐两个具体对象：**一份热可写缓冲**，追从游戏地址、描述符到宿主 Fence 和下一个消费者；**一处可见材质**，追从着色器、资源写入到合成。这样才能判断哪些页适合稀疏后备、哪笔上传或回读真的能删除、紫色第一次出现在哪个 pass。现有实机证据见[缓冲同步审计](buffer-sync.md)、[画面验收](xss-render-correctness.md)和[最新 fork 对照](victory-fork-run.md)。
