# 图形运行时阶段 4：着色器翻译与 DXIL（beta.0.1.44）

本机未发布，承接 `0cd3e016`。本阶段验证合成程序，不判定实机画面和实际性能。下文路径默认相对 `crates/victory-shader/src/`；GPU 侧仅追踪消费者，不改绑定、缓存协议或 PSO。

**证据口径**：A 为源码可证偏差，B 为可证重复工作，C 需动态确认，D 为理论机会。**精确**仅指所列输入和局部变换；**近似**为存在已知差异的实现；**缺失**表示没有相应建模；**拒绝**指有明确失败路径。不是按助记符统计的全 ISA 覆盖率。`Lower::inst` 对无副作用的失败可先记 `Val::Missing`，实际读到它的存储、导出等才拒绝；因此能解码、能翻译、能创建管线、数值一致是不同结论。

## 16　指令与数值

- **链与边界**：`emit::translate → translate_plain → native_programs → host_form → spill::build → ir::build → gfx10::decode/Instruction::fields`；选首个可识别的 VS/PS/CS/MS，再经后述分析进入 `Lower::inst → valu → valu_op → valu16 → valu16_op → write_half`。IR 管每个 dword 的 SSA 版本；`emit/half_mode.rs::known_field` 在每次降低时沿 CFG 合并 MODE 位的可能值。入口未知、动态写入或不同路径相交未能证明唯一值时，不能假定最近偶数；`s_round_mode` 或确定的寄存器写可重新建立证明。
- **A，已改**：旧 `known_rounding` 和专用分支只照顾 `v_fma_f16` 与转换；同样的乘加若把加数放进目的半字（`v_fmac_f16`），就经过 FP32 FMad 和宿主 `legacyF32ToF16`。`1.5 × (1 + 3·2⁻¹⁰) ± 2⁻²⁴` 的两侧会落在同一个 FP32 中点，最近偶数的半精度结果却分别应为 `0x3e05`、`0x3e04`。现在两个形式共用已知模式的 `half_fma_intermediate`（保留舍入残差）、输出修饰和 `round_f16`，仍由 `write_half` 放置并保留另一半。删除已由 `valu16` 截获的重复 `v_cvt_f32_f16` 分支。收益限于已证明舍入模式的非打包半精度 FMAC，可能增加这些点的 DXIL 算术量。
- **覆盖**：精确范围包括上述有限半精度中点、显式方向舍入和半字位置的构造；未知 MODE、打包 FMA、混合精度与依赖驱动融合的 FP32 FMad 仍近似。缺失：完整浮点环境、每种舍入及非正规数模式的组合；不能由 OP_SEL 高半用例外推 SDWA。整数例：`v_dot4c_i32_i8` 按有符号字节点积加旧目的、32 位回绕；`v_dot2c_f32_f16` 有解码和 IR 依赖但缺少对应 lowering。拒绝例：`v_pk_fmac_f16` 的常量源。不要把转换 intrinsic 名中的 `legacy` 当成 legacy 乘法语义：本树 `gfx10/opcodes.rs` 的 `v_mac_legacy_f32`、`v_mad_legacy_f32` 走 `legacy_mul` 再加，零乘 Inf/NaN 与普通乘法不同，RDNA 简化允许零符号差异。普通 `fmad` 发出的是 `dx.op.tertiary.f32`（46），而 `half_fma_intermediate` 分开发出乘、加、回减和残差判断；`emit/bitcode.rs` 的 `Op::Bin` 记录不另加 fast-math 标志。这不足以证明宿主执行时融合或精确舍入，不能因此把 legacy 乘加改成普通 FMad。
- **C**：保留原中点和 RDNA 对照断言。新增显式/隐式 MODE 传播、正负残差、真中点、高半累加及另一半哨兵、legacy 零乘非有限值及非零乘 NaN 对照。需硬件和 WARP 回读，另核驱动收缩、负零与 NaN 载荷；静态审计不判定既有 FMA 用例是否通过。

## 17　Wave64/32、EXEC、LDS 与控制流

- **链与边界**：`ir::effects/build → structure::structure → emit::emit/emit_program → Lower::new/run`。`Structured` 管每个块的可达性、EXEC 和逐指令 guard；变换 CFG 后重建分析。Wave64 在最大 32 lane 的宿主按跨半依赖决定局部操作或交换；`lds_order/lds_meetings` 约束会合位置，来宾 LDS 与额外交换字只随线程组存活。`count_iteration` 默认按 PS 128、VS/MS 256、CS 4096 限制；`loop_trips` 可为无回绕、有界的标量归纳循环证明更大上界，不能拿 `LOOP_LIMIT` 哨兵当通常执行次数。
- **A，已改**：`build` 给所有 VGPR 写补旧值以保留禁用 lane，但 `operand_reads` 重查 `effects`，故此前漏掉活动 lane 的隐式累加器。现由 `Valu::sources_with_accumulator` 向 `effects` 和 `wave_local` 共同提供 MAC、FMAC、打包 FMAC 和累加点积的旧目的，不改变编码修饰位次。反例：Wave OR 的逐位循环在回边前把当前位写入 v6，循环后做 `v_mac_legacy_f32 v6, 0, v0`。两半最后的位可能分别是 29 和 30，不能各自求 OR；换成覆盖写 MUL 则没有这项依赖。`own_bits::find` 现在能通过 phi 活性区分二者，不改变原有重试顺序。
- **A，已改**：`wave_local` 独立取编码源，曾把目的旧值全部当作禁用 lane 的保留值。全 EXEC 下用 `v_mbcnt_lo/hi` 计算前缀再执行一个乘数为 0 的 DOT4C，lane 32 应写出 32，若把后半独立算就写成 0。现在拒绝把此程序判为可精确拆分的分配模式；改为不读旧值的 MUL 仍可通过。此处拒绝的是证明，不保证阻止最后的既有近似重试。
- **A，已改**：`lds_start` 从支配其他 LDS 访问的首写提取常量，原先把带负号、缩放或钳位的 `v_mov_b32` 当原始字，如 `-4.0` 被预填成 `+4.0`。现在地址或数据移动有修饰即不推断；仅影响拆波、64 线程组的预填，不改真实 LDS 写、原子或屏障。
- **覆盖与 C**：精确范围为已识别的半波内寻址（如 `ds_bpermute_b32` 的半波索引）及上述依赖判断。局部半波最终重试、LDS 初值推断仍是近似；缺失完整的越界 LDS 和任意发散会合模型；GDS、无可用 Wave32 形式、部分会合空间超限有拒绝路径。`s_barrier` 在部分线程可能不到达时可降为仅内存栅栏，不能视为全组已汇合。位段保留、DPP 跳过和部分 EXEC 写等不都由累加器规则覆盖。需在原生 Wave64 与仅 Wave32 设备对照部分活跃、跨半读、LDS 可见顺序和循环退出；不能由规则变严推断一定能建 PSO。

## 18　纹理、图像、LOD 与类型

- **链与边界**：`gfx10/fields.rs::image_addr_dwords/fields → ir::effects → resource::track → Lower::image → handle/sampler_phi_choice/sampler_arms`。地址列表属于单条 MIMG；资源来源按 SSA 和控制流追踪，立即采样器按四字内容与是否比较分槽，分支在使用点合并数值而非静态句柄。实际堆视图和采样器由宿主绑定，不是解码时的常量。
- **A，已改**：非连续地址（NSA）旧解码用缺字默认值 0，可能虚构 v0。2D `image_sample_d` 需要六个地址字；首寄存器加一个扩展字只有五个。现在只从实有扩展字顺序读字节，再按所需数目截取。缺末坐标且结果流入 LDS 时沿已有 `an image address` 路径拒绝；明确编码第六个寄存器为 v0、或 A16 三个打包字仍可用。不更改顺序地址、LOD 算法或纹理质量。
- **采样器边界**：`emit/sampler.rs::StaticSampler::from_words` 解析 4.8 的最小/最大 LOD 和带符号 bias，无 mip 过滤时固定基级；半边界地址模式取近似，自定义边框色缺少查表而代成透明黑，`filter_for_host` 在缺乏各向异性 point-mip 能力时用 linear-mip。均为基线行为，本次不新增替代。
- **覆盖与 C**：精确范围包括上述寄存器边界、1D 数组 RESINFO 层数归位、`calculateLOD` 只传空间坐标。非像素隐式采样按 0 级或 bias、立方体显式梯度取长轴、指定级 gather 的边缘钳位和普通 D16 图像按浮点转换均为近似；类型化缓冲的 `integer_view` 不等于纹理已按整数类型处理。缺失完整整数 D16、立方体数组及采样器边界组合；MSAA、TFE/LWE、指定 mip 的图像写等有拒绝路径。需用不同 mip、层、边界、比较值及整数视图的合成数据配合验证器和实际回读，不能以签名合法代替采样正确。

## 19　阶段签名、插值与绑定

- **链与边界**：`io::raise → emit_program` 解析 `ISG1/OSG1/PSG1` 并由 `vertex_output_interpolation` 匹配 PSV0；`Lower::interp/barycentric/export → Shader::finish → HostShader`。`victory-gpu/src/pipeline.rs::translate` 汇合 `UsedResource` 和 `root_indexed_views` 构建 `TablePlan`；`pipeline/host.rs::HostPipeline::new` 按阶段可见性生成根签名和 PSO，`draw.rs::bind/tables` 用当次根值和堆绑定。编译期槽位可重用，运行时表内容不能固化进 DXIL。
- **A，已改**：Mesh 的入口 v5 仅允许按首 lane 读组输入。原 `io::raise` 通过 `operand_reads` 区分读和覆盖，遗漏目的为 v5、源仅 v1/v2 的 MAC。沿用第 17 项的统一读集，MAC/FMAC 命中原有逐 lane 读取拒绝，MUL 覆盖和首 lane 读取仍允许。收益是阻止错误接受，不代表新增 Mesh 指令覆盖。
- **覆盖与 C**：精确范围为已匹配的行列、声明的常量插值、可识别的三角形中心/重心/采样模式和比较采样器分槽。半精度接口扩成 32 位、旧 Mesh 元数据的步距回退及首半重试有边界；缺失点线重心的等价证明，拉取式插值、其他流、部分精度或 64 位签名有拒绝路径。需串行做 VS/PS、MS/PS 链接、重心/逐样本和混合对比采样回读，并确认更严格的 v5 检查没有拦截实际必需管线。

## 20　DXIL 生成、无效工作与缓存

- **链与边界**：`Shader::finish → Module::optimise → usage → Module::write → container::build`。先按效果及控制流处理死代码、整数折叠、复用、分支事实和块内读，再收窄特性标志并写签名、PSV 与 DXIL。精确复用要求值支配使用点；普通内存读和 lane 操作不跨块复用，写、原子和屏障清掉块内读表。未扩大浮点恒等式、读复用域或放松副作用保护。
- **B，已改**：`emit/bitcode/opt.rs` 原每轮 `merge` 重算函数效果和支配树，`drop_dead` 再算效果。现效果表只在一次优化内计算一次，函数重编号后不再引用；同一 CFG 共用顺序、前驱和支配树，`prune` 改边即失效，下一轮重建。值替换和路径事实仍逐轮生成。四轮且图不变时至多少建三次树、含死代码删除时少扫四次函数表。仅限实际发射时的 CPU 工作，不等于 GPU 指令或帧时间减少。菱形反例：一臂的加法仅在另一臂被剪掉后才能复用于汇合块。
- **缓存所有者**：GPU `Shader::translated` 用对象内 `OnceLock` 记成功或失败；`shader_cache::host_shader/cached` 以容器内容和翻译摘要查磁盘，读不回则重试。`victory-gpu/build.rs` 指纹含翻译源码、构建输入和缓存编解码；摘要另含开关、宿主 wave、堆限、raw 视图起点、RDNA 选项和有效的 Wave32 循环选择。本次源码变更自然分隔旧条目。`pipeline/library.rs::name` 另按种类、根签名、宿主字节码和状态命名，静态采样器默认绕过管线库；库加载拒绝后仍需创建，不能把翻译命中当作 PSO 命中。
- **遗留**：优化轮数有界，不保证最小代码；不能靠缓存补足缺失的指令语义或覆盖拒绝。**B（未改）** GPU `translate` 取原生程序，冷失配进 `emit::translate` 又解析一次；前者还需全部程序的写入判定，不能直接删。**D** 可研究共享不可变解析结果，前提是分清宿主改写、缓存命中与并发所有权。**C** 需检查优化前后可见写、DXIL 验证、冷暖命中和相同输入的翻译时间/峰值，未测不报提速。

## 验证

Windows MSVC、锁定依赖，`victory-shader --lib` 串行执行。第一批 14 项报告成功，其中 RDNA 专项因无该设备内部跳过，不计覆盖；另 13 项含硬件和 WARP 的半精度及 legacy 数值回读。第二批 10 项通过，覆盖支配关系、路径事实、读后写失效、Wave64 两半寻址与首 lane、比较采样、数组层与 mip、动态纹理和采样器选择。无物理 Wave64 覆盖，未用合成结果替代实际管线统计。以下列第一批完整名称。

- 纯合成：`emit::lower::half_mode::tests::half_fma_and_fmac_share_the_same_mode_proof`、`ir::tests::accumulator_is_an_operand_not_just_an_inactive_lane_read`、`emit::own_bits::tests::a_last_bit_consumed_by_an_implicit_accumulator_escapes_the_loop`、`emit::lower::tests::a_wave_prefix_cannot_hide_in_an_implicit_addend`、`emit::lower::tests::lds_initial_words_require_unmodified_address_and_data`、`emit::lower::tests::nsa_gradient_sample_distinguishes_missing_coordinate_from_v0`、`io::tests::mesh_inputs_and_primitive_export`、`emit::bitcode::opt::tests::pruning_changes_which_values_dominate_a_join`。优化器另有 `emit::bitcode::opt::tests::every_pass_leaves_what_random_programs_store`。
- Windows 合成回读：`emit::valu_tests::legacy_zero_product_preserves_both_kinds_of_addend`、`emit::valu_tests::half_fmac_rounds_the_implicit_addend_and_keeps_the_other_half`；保留对照 `emit::valu_tests::half_fma_rounds_the_exact_sum_on_each_side_of_a_midpoint`、`emit::valu_tests::explicit_half_round_controls_float_conversion`、`emit::valu_tests::rdna_forms_give_what_the_spelled_out_ones_give`（仅 RDNA，未执行）。数值夹具在能加载 SDK 验证器时也检查 DXIL 和容器摘要；此条件检查不作逐个程序已验证的凭证。
