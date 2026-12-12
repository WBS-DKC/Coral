# Coral 编译器

Coral 是一门面向高性能计算、人工智能训练与推理、游戏引擎与游戏开发的系统级编程语言。本仓库是 Coral 的初代编译器工程。

规范与路线图位于 [`工程规范.md`](工程规范.md) 与 [`开发路线图.md`](开发路线图.md)；语言规范位于本仓库根目录：[`Coral_草案.md`](Coral_草案.md)（总草案）、[`Coral_语法.md`](Coral_语法.md)、[`Coral_类型系统规格.md`](Coral_类型系统规格.md)、[`Coral_标签系统规格.md`](Coral_标签系统规格.md)、[`Coral_示例.md`](Coral_示例.md)、[`Coral_编译器设计.md`](Coral_编译器设计.md) 与 [`Coral_后续功能.md`](Coral_后续功能.md)。构建/目标环境优先级汇总见 [`环境支持矩阵.md`](环境支持矩阵.md)（v0.5.1，已与用户讨论确认）。

## 当前阶段

D9：GPU 异构编译进行中（2026-12-11 启动）——切片 1 起步（`coralc_device`：逻辑设备、能力集合、内核需求与确定性匹配，源码不感知后端家族；`coralc_typeck`：DeviceSafe 空间类型与边界检查、`#[kernel]`/`#[device]` 家族校验，E-TY-023/E-TY-024 为待评审勘误提案）；切片 2 完成 `coralc_codegen_gpu`（LLVM NVPTX → PTX，确定性输出与结构断言）；切片 3a 完成 `coralrt_gpu`（CUDA Driver API 动态加载、缓冲区/流/事件/模块 RAII、launch 参数编组与几何校验，真实驱动手写 PTX 冒烟计算 42，7 项测试）；切片 3b 补齐错误槽（8 字节 ABI、首错保留）、trap 映射（独立进程测试）、统一/锁页内存与异步拷贝（真实驱动验证，crate 11 项测试）；切片 4a 完成执行模型降级（`thread::global_id/local_id/block_id/block_dim/grid_dim`、`thread::sync()`、`thread::fence(scope, order)` 与静态发散拒绝，新诊断 `ty.device_builtin` E-TY-025，PTX 输出 `bar.sync`/`membar`）。切片 5 完成自研 SPIR-V 1.6 二进制发射器（纯 Rust、无 LLVM 依赖，`DeviceFormat::Spirv`/`SpirvBackend` 对 Vulkan 家族：状态机结构化控制流、内核标量参数 → push constant、`&gpu::DeviceSlice<T>` → StorageBuffer 运行时数组（DescriptorSet 0/Binding 按参数序）、Input 索引内置、`thread::sync()` → `OpControlBarrier`、`thread::fence` → `OpMemoryBarrier`、设备切片元素读写，8 项结构断言测试与字节级确定性；切片 6 完成 `coralrt_gpu` Vulkan 计算运行时（动态加载 Vulkan loader、计算队列、主机可见存储缓冲、DescriptorSet 0 按参数序、push constant、栅栏同步提交与回读；SPIR-V 发射器结构化控制流修复——MIR `switchInt` 各分支写入后继状态并汇入独立 merge，消除 NVIDIA 驱动编译器崩溃；`tests/vulkan.rs` 5 项，本机 3 个 Vulkan 设备真实执行 SAXPY 并回读校验）。切片 7a 完成多家族设备注册表（`DeviceSet`：CUDA→Vulkan 统一发现、缺失家族跳过、稠密 `DeviceId` 与族内局部 id、`select`/`require_family` 不跨家族回退、`OpenedDevice` 分派打开；`gpu::raw` 原生句柄访问器）；切片 7b 完成跨家族互操作（CUDA VMM 可导出分配经 `VK_KHR_external_memory_win32` 导入 Vulkan 存储缓冲；Vulkan OPAQUE_WIN32 时间线信号量经 `cuImportExternalSemaphore` 导入并流序信号，Vulkan 等待提交，`tests/interop.rs` 含 NT 句柄生命周期；RTX 5060 上真实执行 CUDA 加倍 → Vulkan 加偏移并回读断言）。切片 8 完成 E-37 工作组共享内存归约（SPIR-V 屏障收敛修复：含 `thread::sync` 的函数改用 sweep 调度器——每趟按块序掩码执行、屏障槽位提升为全体扫掠 lane 收敛执行、`OpAtomicIAdd` 到达计数使整组同刻退出；`tests/vulkan.rs` 端到端在本机全部 Vulkan 设备通过，1024 个 1.0、grid 4、每组 256.0；经调用链传递 `thread::sync` 的辅助函数在调用点拒绝）。切片计划见 [`开发路线图.md`](开发路线图.md) §7 D9 记录。D8：CPU JIT（分层编译与热重载）已完成实现并通过 `Coral_编译器_D8_review_4.md` 关闭（流程性 Reject：项目已推送至 GitHub；Tip 明确无实质修改、可进入 D9），见 [`开发路线图.md`](开发路线图.md) §7 D8 记录。D6：Cranelift AOT 与最小运行时已通过评审（`Coral_编译器_D6_review_4.md`，Accept）。D7：LLVM AOT、AOT-only 与多目标已完成实现与双主机验证，已通过 `Coral_编译器_D7_review_3.md`（Accept）；第三轮 GPU 设计深化反馈（执行模型/内存模型/空间类型/后端映射策略/底层暴露/数学库/NPU-TPU）已按规范勘误落地（草案 v1.3、编译器设计 v1.3 等）；Windows 原生 LLVM 后端已解除（2026-12-10：自建 `/MD` 版 21.1.8 于 `C:\LLVM-21-md`，`--features llvm` 全量 410 项 CI 通过，见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发））。D5：标签系统已通过评审（`Coral_编译器_D5_review_2.md`，Accept）；D4：MIR、借用检查与单态化已通过评审（`Coral_编译器_D4_review_2.md`，Accept）；D3（类型检查与 trait 求解）亦已通过评审（`Coral_编译器_D3_review_2.md`，Accept）。阶段记录与验证结果见 [`开发路线图.md`](开发路线图.md) §7。D9 切片 9a 完成设备切片 `.len()` 全链路（typeck 定 `u32`、MIR `Rvalue::Len`、SPIR-V `OpArrayLength`）与 E-18/E-21 端到端执行（vec_add 全部 3.0、relu 输出 0 2 3，本机全部 Vulkan 设备）。D9 切片 9b 完成 E-19 内核 `Result` 错误槽（`Ok`/`Err` 聚合降级、`Result` 内核隐藏 8 字节错误槽描述符、`OpAtomicCompareExchange` 首错保留——修复：记忆语义需 Equal/Unequal 双操作数，初版缺参使 NVIDIA 管线创建 JIT 崩溃；`is_finite` 改用 `OpIsNan`/`OpIsInf`；E-19 在本机全部 Vulkan 设备真实执行：NaN 首错 code=1、payload<65536，有限输入槽清零且 `out` 复制输入）。D9 切片 9c 完成 E-39 家族限定内核与设备内联汇编（`asm!` 共享操作子解析——`in(reg)`/`out(reg)` v1 子集；E-TY-022 `ty.device_asm` 放置/形状检查——仅设备代码、必须家族限定、家族须声明内联汇编能力、必须 `unsafe`；MIR `asm::{out|none}::<hex>` 内在编码；NVPTX `LLVMGetInlineAsm` 发射，约束 f/d/r/l；`&gpu::DeviceSlice<T>` 参数展开为 (ptr, i64 len) ABI 与元素读写/`.len()`；CUDA 端到端 SAXPY 在本机 RTX 5060 真实执行 1024 元素全部 4.0 并输出 `saxpy ok`；E-37/E-38/E-39/E-40 语料入册；Windows 专属互操作面按平台门控（`cfg(windows)`），Linux 交叉 clippy/rustdoc 与 Linux 虚拟机全量 CI 87 套件 583 项 0 失败 `CI checks passed.`；D9 review_1（Reject，13 项）已修复：评审文件与内部报告改为本地保留、7 份语言规范入库（`Coral_草案.md` 等）、GitHub CI 的 `libPolly.a` 探测修复（Linux 无静态库时构建桩）、MyTest 场景并入驱动测试管线（`trust` 警告测试）、同名同体函数去重（`id_type!`/`len_accessors!`/`BodyLocals` trait 等）、长句拆分与 `sys::` 前缀/拼写整理、贡献者统一为 `DKC`；修复可导出 VMM 分配（`cuMemCreate`）的间歇崩溃（CUDA 13 `win32HandleMetaData` 须为 48 字节 `POBJECT_ATTRIBUTES`，旧实现传 24 字节 `SECURITY_ATTRIBUTES` 致驱动越界读取未初始化栈；interop 连续 5 次通过；本机全量 CI 87 套件 588 项、Linux 虚拟机 87 套件 585 项 0 失败 `CI checks passed.`；GitHub Actions（ubuntu-latest + windows-latest）两作业 success——run `48967077178`，其首轮失败的 ubuntu 根因为 runner 有 Vulkan loader 无 ICD，已以 `VkLoadError::NoDriver` 缺失语义修复，windows 首轮 exit 1 未复现且 CI 脚本已增 `::error` 注解诊断通道）。等待 review_2）。当前二十二个编译器 crate、三个 workspace 内运行时 crate（`runtime/coralrt_jit`、`runtime/coralrt_profile`、`runtime/coralrt_gpu`）与一个独立运行时包（`runtime/coralrt_core`）：

- `coralc_span`：`SourceMap`、`Span`、UTF-8 解码与行列映射。
- `coralc_diag`：结构化诊断、诊断目录、语言包渲染、JSON 输出。
- `coralc_lexer`：词法分析、字面量、宏 token 树。
- `coralc_ast`：项/类型/模式/语句/表达式 AST；稳定构造顺序的 `NodeId`；`dump`。
- `coralc_parser`：递归下降 + Pratt 解析、错误恢复、AST 测试语料。
- `coralc_hir`：条件编译裁剪、声明宏展开、AST→HIR 降级与确定性 dump。
- `coralc_resolve`：模块图、命名空间、`use` 导入、可见性与 NFC 名称解析。
- `coralc_const`：编译期常量求值（全基数整数、运算符、溢出/除零检查），数组长度检查（E-TY-011）。
- `coralc_trait`：结构化 `TypeShape` trait 环境；impl 一致性（E-TY-005）、对象安全（E-TY-008）与义务求解（E-TY-004）。
- `coralc_typeck`：类型表示、HIR 项表、签名降级、生命周期省略、函数体双向检查与 E-TY 诊断；初始化器（E-TY-011）、深拷贝（E-TY-015）、device（E-TY-013）与 FFI（E-TY-014）约束；`proc` 调用图递归检查（E-TY-021）；设备内联汇编放置/形状检查（E-TY-022 `ty.device_asm`）；设备空间类型与边界检查（`gpu::Shared`/`Constant`/`DeviceSlice`/`Buffer`、`#[kernel]`/`#[device]` 家族校验，E-TY-023/E-TY-024，勘误提案待评审）；类型语料回归与诊断快照。
- `coralc_mir`：MIR 数据模型、HIR→MIR 降级（place/操作数、移动/深拷贝、结构化控制流、`match` 模式测试链与枚举判别值/下投影、`for` 区间计数循环、drop 标志与带守卫 `Drop` 清理路径、闭包降级——整体变量捕获、`move` 按值捕获与非 `move` 共享/可变引用捕获、匿名体 `{closure#N}`、`proc` 强制内联——调用点克隆/重命名、参数存储与 drop 标志重建、省略标注与泛型实参的调用点类型代入、async 状态机骨架——`Body.is_async`、`Await(state)` 挂起标记与 `await #N` dump）、结构验证与语义验证（CFG 支配树、`StorageLive` 支配、确定初始化）与确定性 dump；`opt` 归一化（清理 Nop 与跳板块）与保守效果摘要；`--emit=mir` 覆盖已验证的 MIR。
- `coralc_borrowck`：基于 MIR 的所有权与借用检查——移动/部分移动失效、借用冲突（非词法、按引用载体活跃性判定）、返回局部引用（E-TY-009）与未被参数捕获的返回生命周期（E-TY-009）；`--check` 与 `--emit=mir` 均覆盖借用检查。
- `coralc_mono`：单态化收集器——以“定义 + 生命周期擦除后的类型实参”为实例键去重，代入 MonoMIR 并擦除生命周期，实例深度上限报 E-TY-010（含实例链），按模块划分代码生成单元；`--check` 运行单态化，`--emit=mir` 追加 MonoMIR 与单元划分。
- `coralc_tags`：编译期标签系统——标签声明/并交差/冲突与文件标签、三值（保障原子 +/−/?、污染原子、H 事实）数据流不动点、构造器推断与深拷贝/移动语义、`fragile`/`infectious`、`assert` 确定性检查、跨过程契约（`ensures`/`preserves`/`break`）、白名单库函数效果、E-TAG-001–014 与 W-TAG 诊断（含状态来源 provenance JSON）；`--check` 覆盖标签检查，`--emit=tag-state` 输出逐块状态报告。
- `coralc_device`：逻辑设备与能力模型——后端家族（部署维度，源码不可见）、布尔能力集合与工作组/网格上限、内核需求集、确定性设备匹配与 `NoSuitableDevice`（不静默降级）；D9 切片 1。
- `coralc_metadata`：`.coralmeta` 骨架、规范签名渲染、SHA-256 校验与往返验证。
- `coralc_codegen`：后端无关的代码生成接口——`Backend` trait、目标表（三元组/数据模型/指针宽度）、对象格式、标量与记录布局、调用约定（设计 §13.1/§13.2）。
- `coralc_codegen_cranelift`：Cranelift AOT 后端——MonoMIR 实例降级、确定性对象输出、`coral_main` 入口包装、`print!`/`println!` 字面量经 `coral_write` 写标准输出（标签检查与 `trust` 不生成机器码）、`extern "C"` 标量调用回退为导入符号。
- `coralc_codegen_llvm`：LLVM AOT 后端（feature `llvm` 门控，默认编译为桩）——`llvm-sys` 211 静态链接 LLVM 21.1.x、三目标（Windows x86-64 / Linux x86-64 / macOS AArch64）、`default<O2>` 优化管线、标量函数体降级与 Cranelift 同覆盖面、调试信息 basis；Windows 主机因 CRT 混用已知限制不启用该 feature，见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发）。
- `coralc_codegen_gpu`：GPU 设备代码生成——按 `#[kernel]`/`#[device]` 属性与部署家族筛选 `MonoOutput` 实例。PTX 路径（feature `llvm` 门控，默认桩）：LLVM NVPTX 生成确定性 PTX（`sm_80` 默认，`PTX_Kernel`/`PTX_Device` 调用约定），标量内核/设备函数与调用、控制流、执行模型内置（`thread::*` 索引/屏障/栅栏 → sreg/`bar.sync`/`membar`）。SPIR-V 路径（纯 Rust 发射器，始终可用）：SPIR-V 1.6 二进制（Vulkan 1.3 基线），状态机结构化控制流（含 `thread::sync` 的函数走 sweep 调度器保证屏障收敛）、push constant 标量参数、`DeviceSlice` 存储缓冲描述符、Input 内置与带接口闭包的入口点；D9 切片 2/4a/5/6/8/9a/9b/9c（含 `Rvalue::Len` → `OpArrayLength`、比较结果槽 `bool` 修正、内核 `Result` 错误槽 ABI、`&gpu::DeviceSlice<T>` 参数 ptr+i64 len 展开 ABI 与切片元素读写，以及设备内联汇编——`asm::` 内在经 `LLVMGetInlineAsm` 发射，约束 f/d/r/l、输出 `$0`）。
- `coralrt_core`（`runtime/`，独立包）：最小 `no_std` 运行时——CRT 入口、`coral_main` 调用、标准流写入、panic 边界（退出码 101）与进程退出；已支持/尚未支持的功能清单见路线图 §7 D6 记录。
- `coralrt_jit`（`runtime/`，workspace 内）：CPU JIT 运行时——多页 W^X 可执行内存（代码页 RX、数据页 RO）、稳定入口 trampoline、注册表原子换绑热重载、对象文件加载与重定位（COFF/ELF）、`CacheKeyBuilder`（§12.7 缓存键）；`unsafe` 使用按工程规范 §5.2 登记。
- `coralrt_profile`（`runtime/`，workspace 内）：剖析计数 hub——每符号调用/侧出口原子计数、确定性 tier 决策与热阈值。
- `coralrt_gpu`（`runtime/`，workspace 内）：GPU 运行时——运行时动态加载 CUDA 驱动（无头文件/链接依赖，缺失时结构化 `LoadError`）、主上下文保留与线程亲和、设备缓冲区、FIFO 流与事件计时、PTX 模块装载与内核 launch（参数按 8 字节小端编组、几何越限报 `NoSuitable`）；错误槽（8 字节 ABI、设备侧首错保留）、trap 映射、统一/锁页内存与异步拷贝；Vulkan 路径（切片 6）：动态加载 `vulkan-1.dll`（Unix `libvulkan.so.1`/`libvulkan.so`）、实例/设备/计算队列、主机可见存储缓冲、DescriptorSet 0 按参数序、≤128 字节 push constant、栅栏同步提交与回读，本机 3 个 Vulkan 设备真实执行 SAXPY；多家族注册表（切片 7a：`DeviceSet` 统一发现与显式选择、`OpenedDevice` 分派、`gpu::raw` 原生句柄）与跨家族外部内存/外部事件互操作（切片 7b，Windows NT 句柄路径：CUDA VMM 可导出分配 → Vulkan 导入存储缓冲；Vulkan 时间线信号量导出 → CUDA 导入流序信号 → Vulkan `launch_waiting` 等待提交，RTX 5060 端到端验证）；工作组共享内存与屏障归约端到端（切片 8，E-37：`gpu::shared` 分块求和 4×256，每组 256.0）；E-18 `vec_add`（1<<20 元素全 3.0）与 E-21 `#[device] proc` ReLU（输出 0 2 3）端到端（切片 9a，本机全部 Vulkan 设备真实执行）；E-19 内核错误槽（NaN 报告 `NonFinite` code=1 且 payload<65536、有限输入槽清零且 `out` 复制输入；切片 9b，本机全部 Vulkan 设备真实执行）；E-39 SAXPY 端到端（切片 9c：PTX 内联 `fma.rn.f32`，本机 RTX 5060 真实执行 1024 元素全部 4.0）；`unsafe` 使用按工程规范 §5.2 登记。
- `coralc_workflow`：确定性构建计划与本地顺序执行器。
- `coralc_driver`：`coralc` 命令行入口。

## 构建与测试

要求 Rust 1.97.0（由 `rust-toolchain.toml` 固定）。

```bash
cargo build --workspace --locked
cargo test --workspace --all-targets --locked
# 独立运行时包（供 --emit=exe 链接）：
cargo build --manifest-path runtime/coralrt_core/Cargo.toml --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

完整 CI（格式、clippy、测试、文档测试、文档、构建）：

```bash
bash scripts/ci.sh
```

Windows 使用 `scripts/ci.ps1`。

`coralc_codegen_llvm` 与 `coralc_codegen_gpu` 的 PTX 真实 LLVM 降级位于各自的 `llvm` feature 之后，默认关闭（编译为桩）；`coralc_codegen_gpu` 的 SPIR-V/Vulkan 发射器为纯 Rust，任何构建均可用。启用该 feature 需要本机安装 LLVM 21.1.x 并设置 `LLVM_SYS_211_PREFIX`；`scripts/ci.sh`/`ci.ps1` 会自动探测（`LLVM_SYS_211_PREFIX`，或 Linux 的 `/usr/lib/llvm-21` 等、Windows 的 `C:\Program Files\LLVM`/`C:\LLVM`），未探测到时构建桩并跳过特性阶段。Windows 主机的 LLVM 部署方案与已知 CRT 限制见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发）。

## 命令行

```bash
coralc [OPTIONS] <FILE>
```

| 选项 | 说明 |
| --- | --- |
| `--check` | 词法 + 语法 + 类型检查（含数组长度常量求值与 trait 一致性/对象安全/义务检查）+ 借用检查 + 单态化检查 + 标签检查，不生成代码 |
| `--emit tokens` | 将 token 流打印到 stdout（调试格式，不稳定） |
| `--emit ast` | 将 AST 以调试格式打印到 stdout（不稳定，同一输入字节一致） |
| `--emit hir` | 将 HIR 以调试格式打印到 stdout（含条件编译、宏展开与降级；不稳定，同一输入字节一致） |
| `--emit mir` | 将已验证的 MIR 及 MonoMIR（单态化实例与代码生成单元）以调试格式打印到 stdout（不稳定，同一输入字节一致） |
| `--emit tag-state` | 将标签数据流的逐块状态报告打印到 stdout（调试格式，不稳定，同一输入字节一致） |
| `--emit obj` | 为所选目标写对象文件（默认与输入同名、按目标格式取扩展名） |
| `--emit exe` | 写对象文件并链接为主机可执行文件（需要预构建的 `coralrt_core` 与 MSVC 链接器） |
| `-o, --output <PATH>` | 对象/可执行文件输出路径（仅 `--emit obj|exe`）；链接器可用 `CORAL_LINKER`、运行时库可用 `CORAL_RT_PATH` 覆盖 |
| `--emit workflow` | 将确定性 Workflow 计划以 JSON 打印到 stdout |
| `--emit run` | 经 CPU JIT 直接运行程序（进程内编译、加载并执行，程序退出码即 `coralc` 退出码） |
| `--error-format human\|json` | 诊断格式，默认 `human` |
| `--locale <LOCALE>` | 人类可读诊断的语言，例如 `zh-CN` |
| `--target <TRIPLE>` | 记录目标三元组并写入 Workflow 计划 |
| `--backend <cranelift\|llvm>` | `--emit=obj`/`--emit=exe` 使用的代码生成器，默认 `cranelift`；选择 `llvm` 需要以 `--features llvm` 构建的 `coralc`（见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发）） |
| `--aot-only` | 拒绝 `#[jit]`/`#[hot_reload]` 项（E-AOT-001），确保产物不含 JIT 运行时符号 |
| `--jit-tier <0\|1\|auto>` | `--emit=run` 的分层策略：`0` 快速最小优化（默认），`1` 同源 MonoMIR 优化编译，`auto` 以插桩 JIT-0 运行并把热函数提升到 JIT-1 |
| `--jit-hot-threshold <COUNT>` | `--jit-tier=auto` 的提升阈值（调用次数，默认 1000） |
| `--watch` | 源文件变化时热重载正在运行的程序（`--emit=run`；需固定 tier） |
| `--jit-cache-dir <PATH>` | 将固定 tier 的 JIT 对象镜像持久化到该目录，输入完全一致时后续运行直接复用（§12.7） |
| `--link-object <PATH>` | 链接一个额外的预编译对象到可执行文件（可重复），例如由另一个 Coral 后端发射的对象；仅 `--emit=exe` |

输出通道（遵循 `工程规范.md`）：

- 人类可读诊断写 stderr；`--error-format=json` 的语言中立 NDJSON 诊断写 stdout。
- `--emit` 产物写 stdout，因此不能与 `--error-format=json` 或 `--check` 组合。
- 日志写 stderr，默认关闭；设置 `CORAL_LOG=info`（或 `debug` 等）开启。
- 语言选择优先级：`--locale` > `CORAL_LANG` > `LC_ALL` > `LANG` > `en-US`；未知语言回退 `en-US`。

退出码：

| 码 | 含义 |
| --- | --- |
| 0 | 成功 |
| 1 | 存在错误诊断 |
| 2 | 用法或输入/输出错误 |
| 3 | 内部编译器错误 |

## 目录

```text
Coral/
├── Cargo.toml / Cargo.lock           # workspace 与锁定依赖
├── diagnostics/catalog.json          # message_id 的唯一事实来源
├── share/coral/locales/              # en-US / zh-CN 语言包
├── DEPENDENCIES.md                   # 依赖版本、许可证与可获取性记录
├── 工程规范.md                        # 工程规范（命名、诊断、CI 门槛等）
├── 开发路线图.md                      # 阶段任务、状态与阶段记录（§6/§7）
├── Coral_*.md                        # 语言规范（草案/语法/类型系统/标签系统/示例/编译器设计/后续功能）
├── 环境支持矩阵.md                    # 构建/目标环境优先级（v0.5.1，已确认）
├── crates/                           # 编译器各阶段 crate
├── runtime/coralrt_core/             # 独立 no_std 运行时包（不在 workspace 内）
├── runtime/coralrt_jit/              # W^X 可执行内存、热重载、对象加载与缓存键（workspace 内）
├── runtime/coralrt_profile/          # 剖析计数与 tier 决策（workspace 内）
├── runtime/coralrt_gpu/              # CUDA/Vulkan 运行时：驱动动态加载、缓冲区/流/事件/launch（workspace 内）
├── tests/bench/                      # 性能基线内核（scripts/bench.sh）
├── scripts/ci.sh / ci.ps1 / bench.sh # 本地 CI 与性能基线入口
└── .github/workflows/ci.yml          # 远端 CI
```

各阶段 crate 按 `开发路线图.md` 逐步创建，不提前建立空 crate。
