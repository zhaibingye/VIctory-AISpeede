# 图形运行时阶段 1：资源、映射和数据版本

本机基线 `beta.0.1.41`，起点 `bfe8f64e`。未发布，未运行游戏或测量性能。除特别说明外，文件均在 `crates/victory-gpu/src/`。A 为源码可证缺陷，B 为可证明冗余，C 为待动态确认，D 为理论机会。提交准备时的内容记录不是 GPU Fence 完成证明。

## 01 资源身份与生命周期：纹理、缓冲、RT、深度

- **链路与所有者**：`resource.rs` 的 `create_committed/create_placed/create_at_address → hand_out_resource` 建立 `Resource`。`Backing` 分别持有内存、堆引用和偏移、或借用来宾地址。缓冲以 `(起址, 对象)` 在 `shadow::register_resource/unregister` 进出表；纹理由 `Hosted.made` 持有原生 `HostTexture` 和可选深度 `Twin`，列表通过 `transition_copy` 等保留使用的副本。`Resource::drop` 摘表并交给 `host::retire`，不是立即释放列表仍引用的对象。
- **A**：`texture_at` 的地址和去填充描述键标识放置视图，不代表某一代原生纹理。录制者甲先拿到窄 mip 副本，乙经 `want_level` 换成宽副本并缓存 staging，甲再进入 `staging`。原先虽按 `serial` 拒绝复用错误副本，却无条件把旧条目写回，覆盖乙的缓存。现先关闭旧副本的缓存发布，再在同一换代过程中 `unstage`；旧列表仍可独立取得旧源。`grown` 通知也改由提交回调消费，丢弃未提交的录制不再提前耗掉通知。
- **A**：`placed_inside_target` 曾把 `TARGETS_AT` 中未加引用的 RT 指针带出锁，再取描述；并发最终释放可先完成。现在锁内复制值描述，锁外不再解引用该指针。真正复制的生产者仍走 `alias_source → try_add_live_ref → host_copy`，未改变深度、RT 的格式和状态选择。
- **B / C**：上述旧条目覆盖会迫使新代下次再分配 staging；消除的是这一条重复分配路径，不是所有重复上传。需用多录制线程交错换代、销毁、丢弃和重录列表，复核槽位切换、RT 释放与深度双面同步；合成顺序不能证明所有并发时序。

## 02 映射与物理别名

- **链路与所有者**：`victory-hle/src/modules/xmem.rs` 在 `title_memory_remapping` 下执行 `unmap/map`，经 `watch::title_memory_unmapping/remapped → title_memory_changed → inplace::views_gone` 移除旧视图，新映射走 `title_memory_view → views_mapped`。`Views` 同时维护虚址区间和 `(section, 64 KiB 物理页偏移) → 虚页集合`；`alias_dependencies_in` 把另一视图的读取交集投回写入方。`watch` 的 guard 和 `title_memory_reading` 分别负责写入观测和防止映射在原地读取中变动。
- **A / B**：空视图通知原可把同址区间改成零长而不删反向索引；空撤销在非空树上还可能构造反向范围。现在两者均不改表。`Section::drop → title_memory_section_gone` 过去只移除旁路整段映射，遗留 `sections` 条目，直到句柄号复用；现在同时删除元数据，不再把已关闭段算作存活段。未更改实际物理页映射或 guard 上限。
- **C**：空通知的生产频率未知。需复验真实映射拆分、同页多视图并发写和句柄复用。超过 `MANY_VIEWS` 的保护例外、无视图记录的内存仍按既有路线处理，不能据此取消保守同步。

## 03 纹理上传：mip、平面、数组和失败

- **链路与所有者**：`draw::readable_texture → texture::upload_from → staging → record_upload`。`read_from` 对多切片从 0 开始；`Staging::part` 按 mip 快变、切片慢变拆分。3D 深度由 footprint 的 `Depth` 表示。常规路径只上传平面 0；线性单通道影片走列表独占 `plane_upload`，深度/模板与 `Twin` 不由这个 staging 填充。列表的 `UploadCoverage` 只说明录制了哪些后缀的检查或复制。
- **A**：原先部分映射的读缓冲若全零，先记零摘要再跳过 detile，旧的非零 texel 仍在，随后全零内容又会命中该摘要。改用 `host::read_there` 辨别没有可读字节和确实读到零；后者正常解平铺。`compare_held` 不再把请求起点抬到原生 `base` 来证明缺失的较大 mip 已覆盖。
- **A**：先更新摘要/写观察游标再解平铺，任何中途失败都可能被下次当作已成功。现在所有部件完成才认领摘要；失败清除检查记录、游标及部分读取节流，未重新成功前不能跳过复制。写观察分支不沿用旧映射摘要。上传和 `texback::record` 均在分配前拒绝空或失败的 footprint 总量，避免拿 `UINT64_MAX` 做池对齐或分配。
- **边界 / C**：这不撤回已经录制的 GPU 命令，也不保证失败当次画面完整。仍需驱动失败注入、压缩格式尾行、体纹理和多平面验证；合成双层三 mip 用例只检查每个部件的首字节。零页与空洞的读取成本需分开量。

## 04 数据版本与 CPU/GPU 更新一致性

- **链路与所有者**：`Host::submit` 在提交锁内递增序号，`HostList::run_deferred` 依次处理 `Step::Host/Texture`，`Batch::texture_due` 可去重，宽刷新可推迟至 `Batch::flush`。`Holds` 属于单个原生副本；`Last` 属于一份 staging。列表既可能只查新，也可能真正录制 `CopyTextureRegion`。
- **A**：原 `note_held` 是刷新后的普通回调，但宽刷新时回调先于实际刷新，能拿到上一次的摘要。另一个反例是 CPU 上传稳定后，GPU 通过 `texture::alias` 覆盖同一目标，旧逻辑只清本列表覆盖，下一列表仍可能相信旧摘要、跳过 CPU 复制。现在由 `Contents` 记录最后提交的 staging 身份和提交号，只有匹配的成功检查才能发布摘要；迟到的刷新不能覆盖后写者。GPU 别名复制在提交顺序中清除目标记录。单纯查新不发布新摘要；连续变化仍安排下一次复制。
- **A**：`texback::Target::new → record → host 回写 → land` 用票据约束地址和所有者。原先已监视资源释放、替换及视图重映射，但普通 `title_virtual_free → title_memory_freed` 没撤票，且无 guard 时直接返回。同址复用后旧结果可能落入新分配。现在先在票据锁下取消相交项，再走 guard 快路；零长度整段释放在系统真正释放前按分配基址确认内部目标。空重映射不是整段释放。
- **边界 / C**：不回溯修改已录制但尚未提交的其他列表，不解决任意 CPU 并发写与回写的逐字节合并，也不把录制、提交或设备移除当作 GPU 完成。需分别验证串行/并行刷新、跨列表重排、延迟回写与同址重分配；普通 copy/resolve 的 `HOST_WRITTEN` 既有策略未改。

## 05 驻留、回收与并发持有

- **链路与所有者**：`host::sweep → residency::refresh → pool::room → texture::let_go_idle/resource::let_go_idle`。staging 池切片由 `StagingPiece::drop` 归还，列表 `Arc` 存活时不能返池；纹理池通过 `SetPrivateDataInterface` 绑定 `Reclaim`，最后引用释放后进入 `Pool::give/reclaim`。原生闲置回收还检查用途、`Arc`、COM 引用与最近使用；换代副本走 `REPLACED → host::retire`。时间门槛不是 Fence。
- **A / B**：01、04 的缓存发布和最后写者记录分别限制谁能占用当前缓存、谁能证明无需再复制。内容记录只存标量，不反向持有 staging 或池块；没有为了避免换代重建而提前回收旧列表的源。未改池增长、上传准入、压力阈值或驻留策略。
- **C / D**：并发录制、显存压力下的复用率及额外锁开销待测。按实际后继消费者推迟搬运仅是理论机会；需先对齐真实帧中的写入范围、别名下一读者、真实 Fence 与同步成本，再比较同场景帧时间、搬运量、显存及提交余量，不能从池容量外推收益。

## 定向验证交接

新增 7 个 `gfx_stage1_` 合成用例，覆盖退役副本迟到、替代写者与刷新顺序、未成功的部件和写观察、稀疏零数据数组、跨列表 GPU 别名、无保护页释放票据、空范围及段回收。Windows MSVC 的 `victory-gpu` 定向测试：以上 7 项及相邻的别名、缺页、回写用例共 11 项通过；要求独立进程的共享 scratch 增长与乱序用例另跑通过。提交别名测试在宽刷新强制开、关的两个进程中各通过一次。这是合成资源和原生列表验证，不证明所有并发时序；普通游戏、高压路线和其他硬件均未验。
