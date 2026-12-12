# 图形运行时阶段 2：描述符与绘制绑定（06–10）

`beta.0.1.42` 是本机阶段编号。起点为阶段 1 的 `eea70f4f`，已整合资源版本改动。未发布，未进行实机或 Xbox 画面对照。源码路径相对 `crates/victory-gpu/src/`。A＝源码可证缺陷，B＝可证明的冗余，C＝需动态确认，D＝理论机会；不从分支可达性推算实际命中、帧率或显存收益。

## 06 描述符与各类视图生命周期

- **调用链与所有者**：`descriptor.rs::create_* → record/words_for → mirror → Heap::host → HostHeap::mirror_record`。对象视图通过索引和代际解析，`forget` 作废；内联常量、放置视图的记录可以不变。`descriptor/host.rs` 的 `Made` 保护槽发布，`kept` 持有实际纹理或缓冲绑定；缓冲读写跟随 `bound_buffer` 的原始后备及范围，不能重查地址后改用另一份。采样器没有资源后备，RTV/DSV 见 10。
- **A**：另一视图经 `resource::want_level` 请求更大 mip，可替换同一放置纹理的宿主分配。旧 `texture_slot_made_from` 把“同键且持有任一资源”当成已在卡上，`publish_uploaded_slot` 又在同键时直接返回。反例：从 mip 2 开始的槽仍指向旧小图，mip 0 已触发新分配。现只查已存在的副本；同步烘焙持有准备的 `HostTexture`，延后翻转带 `serial`，发布时复核槽键、分配和实际持有者，直接用核对过的副本建 SRV。旧收据不能发布新分配；必要时重新入队。宿主堆销毁时纹理与暂存 CBV 也走既有延迟退役，而不只退役缓冲绑定。
- **B／边界**：完成后的视图跟踪不再通过 `note_buffer` 把刚服务完的槽当新写入。未改变 GPU 完成判据或激进回收旧槽。**C**：要验证待提交列表跨堆销毁、同键连续扩展、资源压力下延迟退役的峰值及最终像素，不能把保活等同于数据已就绪。

## 07 换堆、动态槽与延后发布

- **调用链与所有者**：`list::state::heaps → State::set_heaps → bind → SetDescriptorHeaps`；根 SRV/UAV 和新制表经 `HostHeap::dynamic` 取槽，`State::tables_done/Drop → release_dynamic → HostHeap::release` 用堆实例号归还。原生表归录制所有，不能原地覆盖早先绘制仍要读的槽。
- **A**：原生堆与根单槽缓存只比来宾堆对象地址，地址复用可跳过重绑或命中别的堆的槽；已改用 `HostHeap::id`，换堆后两类根签名都失效。线程私有 CPU 视图跨堆复制时，已通知标识也带堆号。原全局翻转表以宿主对象地址区分堆，烘焙取走条目期间若原列表提交或销毁，随后归还可能失去回调。现 `HostHeap` 独占 `Flips`，回调仅持弱引用；烘焙读取快照，未成功准备不移走原预约。提交和取消在同一锁下取走预约，已提交项仍等完成序号。
- **A**：原增长通知由第一个扫描的堆全局取走，第二个跟踪同一起点的堆收不到。现在由 `upload_from` 提供实际分配编号，按已登记的 `Spans` 分发，每堆按起点保留各次增长的分配编号和提交序号，完成后同时核对显示的起点与当前分配再重建。**C**：新一代已录未提交与旧一代恰好完成的多线程交错仍需实测；不能把录制通知当成 GPU 完成。另需验证未重置列表重复执行时动态槽的既有归还策略。

## 08 表、Root、动态索引和 Bindless

- **调用链与所有者**：`pipeline::translate → TablePlan::new → State::tables`；图形和计算独立取根实参。普通表镜像原槽；含 CBV 或越过宿主镜像范围的表在动态区建快照，常量经 `scratch_held → defer_constants` 提交时填充。任意堆索引仍由 `heap_buffers/heap_textures`、步长表与每堆纹理队列处理。
- **A**：原 `TablePlan` 只从静态声明收集表，且只在新制表求动态索引。仅根常量选中的表可能完全不准备。现合并可求值的表槽，按活动根计算、去重，在原槽准备实际选中的 SRV/UAV；选中常量或超出原生镜像才要求快照。不据此缩小未知索引的覆盖。
- **A**：相同记录哈希和列表 epoch 不证明宿主纹理仍在原分配。`make_listed` 的 CPU 模板及 `FreshTable` 精确命中、长表前缀现在只为可增长 mip 后缀记录分配依赖；失配重建 CPU 模板并另取动态槽。例：四槽表第 2 槽换代，三槽前缀和整表必须换槽，仅首槽仍可复用。**A**：全局烘焙完成计数还能把堆甲的写号当成堆乙的，或覆盖扫描后到达的写入；改为 `TextureQueue` 自有的帧号与取任务时的写号。延后发布检查对应分配的上传覆盖或宿主写入/别名路径，不能只凭未报告分配失败。
- **C**：需测多录制线程、同表多阶段、紧张动态槽、无静态声明的索引及真实跨堆切换；核对 GPU 读取、旧表不变及额外查验开销。表哈希和全堆任意索引推断仍有边界。**D**：只有实测依赖核对占用关键路径后，再考虑资源侧精确失效通知。

## 09 直接与间接绘制绑定、失效

- **调用链与所有者**：`draw/draw_indexed → prepare_for → bind`；`list::execute_indirect → State::execute_indirect → batched/open_batch` 或 `indirect::bound`，再经 `prepare/prepare_for/bind → ExecuteIndirect`。`indirect/batch.rs::Table` 按源副本号、偏移、参数种类记作业。钳制改写 PSO 和计算根签名，调用端已有失效处理；复制、调度和可写绘制会结束可复用批次。
- **A**：`list::external` 成功后在同一原生列表 `replay`，只清绑定而没有结束已有参数批次或撤销表就绪判断；新列表的 `first_use` 保护不能覆盖同列表插入。现显式丢弃批次并更新 epoch，保留快照槽和资源所有权。**B**：单条无计数的批钳制失败回退时，对同一参数区间调用两次 `refresh`，现移到分支前一次；底层已有区间去重，不宣称少了一份上传。未改钳制、屏障、计数或参数上限。
- **C**：外部工作实际是否改写参数须跟踪真实写者；待验证批内复用、回退、跨外部工作和切单时的绘制次序与参数内容。

## 10 MRT、深度模板、混合、视口裁剪与重置

- **调用链与所有者**：`list::state::targets → State::set_targets → bind_outputs → Host::rtv/dsv → OMSetRenderTargets`。基线中 CPU 视图环在 `host.rs`，没有单独的 `host/output_views.rs`。`prepare_for` 仍按当前目标和只读深度、着色器读取、深度双生资源准备状态；混合与深度模板固定部分由管线负责，动态因子、模板引用、深度界限、视口和裁剪由 `State` 记录。`State::reset` 丢弃整份状态。
- **A**：设置目标后可复用 CPU 描述符槽。原 `cut/external → replay` 重读来宾句柄，若槽已改写，后半段会改绑新视图。现缓存绑定时的原生资源及描述，重放重建 CPU 视图而不重读句柄；显式重新设置才改变目标。区分未设置与明确设置空视口、空裁剪、空混合因子。保留有类型空 MRT 槽和完整目标键。
- **C**：需在原生验证层检查交替 MRT、只读深度及模板、切单前后覆盖输出和并发 CPU 视图环回绕。缺失描述或格式的空目标、整纹理而非逐平面的状态策略没有改变；合成空视图不能证明实际颜色和遮挡。

## 定向验证交接

Windows MSVC 下 `victory-gpu` 串行定向回归 19 项通过（含阶段 1 的 7 项）。重放用例曾在显式空混合因子时出现原生访问冲突，单独进程可复现；只将空指针改为显式传入四个默认值 1 后该用例通过。覆盖 `descriptor::host::bake_flip_tests::`、`descriptor::tests::staged_table_and_its_prefix_follow_native_mip_growth`、`indexed_only_`、`draw::tests::replay_keeps_recorded_output_views_until_an_explicit_rebind`、`indirect::tests::batch_tables`。也运行了 `made_buffer_slots_keep_their_owner_when_a_lookup_reselects`，检查缓冲选择未被纹理失效逻辑误伤。无宿主设备或关闭按 mip 持有时部分原生夹具会提前返回；须单独确认实际覆盖，不能把跳过算作验收。
