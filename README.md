# Coral 编译器

Coral 是一门面向高性能计算、人工智能训练与推理、游戏引擎与游戏开发的系统级编程语言。本仓库是 Coral 的初代编译器工程。

规范与路线图位于 [`工程规范.md`](工程规范.md) 与 [`开发路线图.md`](开发路线图.md)；语言规范位于本仓库根目录：[`Coral_草案.md`](Coral_草案.md)（总草案）、[`Coral_语法.md`](Coral_语法.md)、[`Coral_类型系统规格.md`](Coral_类型系统规格.md)、[`Coral_标签系统规格.md`](Coral_标签系统规格.md)、[`Coral_示例.md`](Coral_示例.md)、[`Coral_编译器设计.md`](Coral_编译器设计.md) 与 [`Coral_后续功能.md`](Coral_后续功能.md)。构建/目标环境优先级汇总见 [`环境支持矩阵.md`](环境支持矩阵.md)（v0.5.9，已与用户讨论确认）。

## 当前阶段

D9（GPU 异构编译）已关闭：`Coral_编译器_D9_review_1.md`（Reject，13 项）修复后经 `Coral_编译器_D9_review_2.md` 通过（**Accept**，2026-12-14）；macOS（Apple M5）实机原生全量 CI 已于 2026-12-14 全绿。D10（工具链、优化与 v1 验收）已启动：切片 1 `coral` 构建工具、切片 2a 配置标签接线（`coralc --tag`/`--release`、`[tags]` 声明表与 `--tag` 透传）、切片 2b 多文件模块加载（`mod name;` → `name.coral`/`name/mod.coral`，经同一前端并入同一 crate）、切片 2c 依赖解析与 `Coral.lock`（`coralc --extern NAME=PATH` 跨包接入、path 依赖传递展开与环检测、锁文件自动维护与 `--locked` 漂移报错）、切片 2d 按模块后端映射（`coralc --backend=mixed --backend-map MODULE=BACKEND`，逐代码生成单元发射对象并统一链接）与切片 2e `[workflow]`/`[device]` 清单表接线（`coral build --emit-workflow` 输出计划、`[device] families` 派生 `gpu_<family>` 标签）与切片 2f 内容寻址缓存与链接（`coral` 对可执行产物做内容寻址缓存，键含工具链 ID/清单/源指纹/标签/后端，命中直接还原产物、不再启动 `coralc`）与切片 3a `--emit=workflow` 计划展开（计划覆盖 11 个流水线阶段任务的 DAG）与切片 3b `--emit-workflow-events` 事件流（真实阶段 scheduled/started/finished/failed/blocked 的 NDJSON 事件）与切片 3c `--replay-workflow-events` 事件回放（离线校验事件日志、重建单链时间线并输出摘要/失败诊断/阻塞列表的确定性报告）与切片 3d JIT 缓存默认目录与 GC（`--emit=run` 固定档位默认 `.coral/jit-cache`，`--no-jit-cache` 禁用，写入后按条目/字节上限从旧到新驱逐）与切片 3e 查询系统核心与事件工件哈希（新增 `coralc_query`：§4.2 salsa 风格查询引擎骨架——内容哈希键、依赖边失效传播、Heavy/Pinned 驱逐与诊断缓存；事件流 `input_hash`/`output_hash` 落地为真实工件哈希；FNV-1a 内容哈希去重为共享实现）与切片 4a `coral doctor`（工具链、宿主目标与语言包完整性核对的确定性报告，全部通过退出 0、任一失败退出 1）与切片 4b `coral fmt`（token 级规范化源码格式化：保留行结构/注释/文件标签，歧义符号保源间距，输出重词法校验 token 流不变，`--check` 只报告不写盘）与切片 4c `coral doc`（`coralc --emit=doc` 渲染确定性 HTML——文档注释与源切片签名、成员嵌套；`coral doc` 写入 `.coral/doc/<包名>/index.html`，包名含路径分隔符或 `.`/`..` 时拒绝）与切片 4d `coral lsp`（stdio 语言服务器：LSP base protocol、initialize/shutdown/exit 生命周期、全量同步文档的 lexer/parser 诊断、`utf-32` 位置编码）与切片 5a 跨过程 MIR 优化与 `--emit=opt-report`（新增 `coralc_opt`：SCC 感知被调用者优先内联、效果摘要不动点、屏障/递归/no-MIR/清理/预算拒绝与确定性 JSON 报告；obj/exe/固定档位 run 在单态化后、后端分区前共用优化后的 MonoMIR，auto 档位与 watch 保留调用边界）与切片 5b AOT 镜像与 AOT/JIT 互调（`--emit=exe` 的程序含 `#[jit]`/`#[hot_reload]` 实例时编为混合可执行文件：JIT 实例成组编入一个 Baseline 镜像作 payload 嵌入、AOT 对象为每个 JIT 实例发射经函数指针槽 `call_indirect` 的导出桩，`coral_main` 包装先调 `coral_jit_boot`——`coralrt_jit` 新 `boot` 模块重定位装载镜像并回填桩槽；`coralrt_jit` 增 `staticlib` crate-type 与链接发现；`--emit=obj`/LLVM/mixed 保持整程序 AOT，opt 报告实例带 `image: aot|jit`）与切片 5c 性能门槛与 ARM64 Mach-O JIT 缓存镜像加载（`coralrt_jit` 装载器解码 AArch64 指令级重定位——BRANCH26、PAGE21/PAGEOFF12、GOT_LOAD 对与 `ADDEND` 配对，Mach-O 符号下划线还原与节基址归一，5 处 macOS-arm64 跳过移除；`scripts/bench.sh` 增设混合分层门槛——AOT/JIT 孪生内核交替采样、10% 中位回退预算；顺带修复 Windows LLVM 静态重定位 LNK2017 缺陷并新增回归测试）与切片 6 安全与供应链（密封 `.coralmeta` 元数据与 `--emit=metadata`、Windows `/Brepro` 与 `scripts/repro.sh` 可复现发布门槛、构建缓存 v2 SHA-256 摘要与投毒拒绝、`coral audit` 只读供应链报告、`scripts/audit.sh` 依赖审计门（`ci.sh` 调用、`ci.ps1` 原生等价）、宏对抗语料——语料暴露并修复 Windows 主线程栈溢出）与切片 7 全量验收（§17.4 十三项发布门槛逐项核对、42 个错误码全覆盖测试、可复现/性能/依赖审计门槛复审、v1 候选提交评审）已落地，本机全量 CI 95 套件 787 项 0 失败。逐切片的实现细节、验证命令与输出摘要见 [`开发路线图.md`](开发路线图.md) §7 D10/D9 记录，阶段状态总表见 §6。 D10 review_1（Reject，4 条）已全部处理：`git archive` 打包终树上传 Linux 与 macOS 两台测试机远端跑 `scripts/ci.sh`——`ci.sh` 补 Homebrew 版本化 keg 名 `llvm@21` 探测与 Darwin `RUSTFLAGS -L`（macOS 首次运行三个 LLVM 特性阶段），修复四处平台缺陷（混合链接重复的 panic 垫片改 `cc -nostdlib -Wl,-r` 预链接 + `-Wl,-unexported_symbols_list`、Unix 缓存还原补 0755 执行位、目标表与 `arch_aarch64` 标签接受 Apple `arm64` 拼写、两处测试按对象格式归一符号名与节名），76 条代码重复记录去重 56 条/保留 20 条（新增 `coralc_codegen/src/lower_helpers.rs` 共享 MIR 遍历脚手架），并修正 1 处拼写与 1 处冗余圆括号；三平台同提交 `bfdc652` 全量复验全绿（Windows 95 套件 787 项、macOS 95 套件 780 项、Linux 95 套件 784 项，0 失败），`scripts/repro.sh` 三项 PASS（哈希与切片 6/7 一致）、`scripts/bench.sh` 退出码 0；修复后状态待评审复核（review_2）。D10 另完成一轮全仓代码审计（Linux/macOS 设备未接入、评审未提供时的替代动作）：`Coral_编译器_D10_代码审计报告.md` 记录确认缺陷 F1–F83（F80/F81 编号作废）与 8 类不可复现条目，本轮新增修复 F78（诊断源行折叠：30 万字符源行语料 600,468 B → 720 B）、F82（同级运算符链脊柱预算 `MAX_SPINE = 512`：`1+1+…` n≥5000 栈溢出→退出码 1）、F83（方法摘要按裸名冲突→跨 impl 契约借用，改为歧义即不转移）；23 阶段全绿、101 个测试目标 924 项测试 0 失败 0 警告，36 条对抗性探针语料全部退出码 0/1。审计轮代码随后经 SSH 在 Ubuntu 虚拟机与 Mac 实机补做全量 CI（含跨平台缺陷修复提交 `ccfedf2`、`0e0bf23`），最终同一提交 `0e0bf23` 在 Windows 本机、Linux 虚拟机、macOS 实机三端 23 阶段全绿并推送 GitHub（详见「最新验证结果」）。

| 阶段 | 范围 | 状态 |
|---|---|---|
| D0-准备 / D0 | 工程基建、诊断与词法 | 已完成（Accept） |
| D1 | 语法分析与 AST | 已完成（Accept） |
| D2 | HIR、条件编译、宏、名称解析与元数据 | 已完成（Accept） |
| D3 | 类型检查与 trait 求解 | 已完成（Accept） |
| D4 | MIR、借用检查与单态化 | 已完成（Accept） |
| D5 | 标签系统 | 已完成（Accept） |
| D6 | Cranelift AOT 与最小运行时 | 已完成（Accept） |
| D7 | LLVM AOT、AOT-only 与多目标 | 已完成（Accept） |
| D8 | JIT、分层编译与热重载 | 已关闭（review_4 为流程性 Reject：项目已入库 GitHub） |
| D9 | GPU 异构编译 | 已完成（Accept） |
| D10 | 工具链、优化与 v1 验收 | 进行中：切片 1–7 已全部落地（切片 1 `coral` 构建工具；2a–2f 清单/profile、配置标签、多文件模块、依赖与 `Coral.lock`、mixed 后端映射、`[workflow]`/`[device]` 清单表、内容寻址缓存；3a–3e Workflow 计划/事件流/回放、JIT 缓存 GC 与 `coralc_query`；4a–4d `coral doctor`/`fmt`/`doc`/`lsp`；5a–5c 跨过程 MIR 优化、AOT 镜像与互调、性能门槛与 ARM64 Mach-O 缓存镜像；6 安全与供应链；7 全量验收），v1 候选已提交评审 |

D9 已交付的能力（按切片归并）：

- **切片 1**：`coralc_device` 逻辑设备与能力模型（后端家族是部署维度，源码不感知）；`coralc_typeck` DeviceSafe 空间类型与 `#[kernel]`/`#[device]` 家族校验（E-TY-023/E-TY-024 为待裁定勘误提案）。
- **切片 2 / 4a**：`coralc_codegen_gpu` 的 LLVM NVPTX → 确定性 PTX；执行模型降级（`thread::*` 索引、`thread::sync()`、`thread::fence(scope, order)` 与静态发散拒绝，E-TY-025）。
- **切片 3a / 3b**：`coralrt_gpu` CUDA Driver API 运行时（动态加载、缓冲区/流/事件/模块 RAII、launch 参数编组与几何校验）与错误槽（8 字节 ABI、设备侧首错保留）、trap 映射、统一/锁页内存与异步拷贝。
- **切片 5 / 6**：自研 SPIR-V 1.6 发射器（纯 Rust、无 LLVM 依赖、字节级确定性、状态机结构化控制流）与 Vulkan 计算运行时（loader 动态加载、计算队列、主机可见存储缓冲、DescriptorSet 0 按参数序、push constant、栅栏同步提交与回读）。
- **切片 7a / 7b**：多家族设备注册表（`DeviceSet` 统一发现、`OpenedDevice` 分派、`gpu::raw` 原生句柄）与跨家族互操作（CUDA VMM 可导出分配 → Vulkan 存储缓冲；Vulkan 时间线信号量 → CUDA 流序信号，Windows NT 句柄路径）。
- **切片 8 / 9a / 9b / 9c**：E-37 工作组共享内存归约（sweep 调度器保证屏障收敛）、E-18/E-21 端到端（设备切片 `.len()` → `OpArrayLength`）、E-19 内核 `Result` 错误槽（`OpAtomicCompareExchange` 首错保留）、E-39 家族限定内核与设备内联汇编（`asm!` → NVPTX `LLVMGetInlineAsm`）。

D10 已交付（切片 1、2a–2f、3a–3e、4a–4d、5a–5c、6、7）：

- `coral` 构建工具：`Coral.toml` 清单与 profile 解析（CLI > `[profile]` > `[build]` > 默认，`dev`/`release` 隐式，`opt-level` 0–3）、`build`/`run`/`doc`/`fmt`/`doctor`/`lsp` 子命令（`build`/`run` 调度 `coralc`：`--backend`/`--target`，`jit = false` 映射 `--aot-only`；`fmt` 为 token 级规范化格式化器；`doc` 生成 HTML API 文档；`lsp` 在 stdio 上服务语言协议；`doctor` 核对工具链、宿主目标与语言包完整性）、输出布局 `.coral/build/<profile>/<target|host>/<name>`、退出码约定（0 成功 / 1 诊断 / 2 用法，`run` 透传程序退出码）。
- 配置标签接线（切片 2a）：`coralc --tag`/`--release` 并入 `CfgSet`（`#[when]`/文件标签求值与 JIT 缓存键）；`coral` 解析 `[tags]` 声明表（键须为简单标识符）并把 `--tag` 透传、`release` profile 映射 `--release`。
- 多文件模块加载（切片 2b）：`mod name;` 从入口目录按模块路径加载 `name.coral` 或 `name/mod.coral`，加载单元经文件标签、`#[when]` 裁剪、宏展开与 HIR 降级后并入同一 crate；缺失文件与模块循环报 E-PAR-001（`resolve.missing_module_file`/`resolve.module_cycle`）；JIT 缓存键覆盖全部源文件；`--watch` 对多文件程序报用法错误。
- 依赖解析与 `Coral.lock`（切片 2c）：`coralc --extern NAME=PATH` 把依赖包以其自身目录为 `mod` 解析根接入同一 crate（crate 级模块；HIR 统一取号的跨包单 crate 编译）；`coral [dependencies]` path 依赖传递展开、环检测与 `-`→`_` 模块名拼写；`Coral.lock` v1（name/version/源拼写/FNV-1a 64 内容指纹）在 `coral build`/`run` 时自动维护，`--locked` 拒绝缺失或漂移（退出 2），`--offline` 接受。
- 按模块后端映射（切片 2d）：`coralc --backend=mixed --backend-map MODULE=BACKEND`（可重复，`default=BACKEND` 设兜底，缺省 LLVM）——按 `CodegenUnit` 逐模块选择 Cranelift/LLVM，每个单元独立发射对象（跨单元调用经同一 mangling 导入符号）并统一链接为单个可执行文件；`coral` 解析 `[build.backend-map]`（`backend = "mixed"` 时生效，键为 `::` 分隔模块路径，最长前缀匹配）并透传；单元对象在链接成功后清理。仅 `--emit=exe`；`--backend-map` 脱离 mixed 为用法错误。
- `[workflow]`/`[device]` 清单表接线（切片 2e）：`[workflow]`（`cache-dir`/`keep-going`/`distribute`/`max-parallel`；`distribute` 在分布式执行落地前仅接受 `off`）与 `[device] families`（`cuda`/`metal`/`rocm`/`vulkan`，派生 `gpu_<family>` 配置标签）严格解析校验；`coral build --emit-workflow[=json]` 输出 Workflow 计划 JSON，`coralc --keep-going`/`--max-parallel` 写入计划 `policies`，`--backend` 亦可用于 `--emit=workflow`。
- 内容寻址缓存与链接（切片 2f）：`coral build`/`run` 的可执行产物按内容寻址入库（`<cache-dir>/build/<key>/artifact`，`cache-dir` 取 `[workflow] cache-dir`，默认 `.coral/workflow`）——键为 FNV-1a 64 指纹，覆盖 `coralc --version` 工具链 ID、`Coral.toml` 原文、后端、`jit`/`release` 标志、目标、根包 `src/` 源指纹、配置标签、`[build.backend-map]` 与依赖校验和；命中直接还原产物、不再启动 `coralc`，未命中编译成功后入库（失败仅告警）；`CORAL_LOG` 置位时输出 `coral: cache: hit|miss|stored <key>`；`--emit-workflow` 不参与缓存。
- `--emit=workflow` 计划展开（切片 3a）：计划由单任务扩为 11 阶段 DAG——`parse_file` → `cfg_expand` → `expand_macros` → `lower_hir` → `typeck` → `build_mir` → `borrowck` → `tag_check` → `mono_instance` → `codegen_unit` → `link`，逐任务声明端口（SourceSet/Ast/Hir/Mir/MonoMir/Object/Binary/Diagnostics/CfgSet）与依赖链、全部 `content_addressed`；目标相关阶段按 `--target` 记 `exact`/`agnostic`；输出仍规范化按任务 ID 排序、无绝对路径。
- `--emit-workflow-events` 事件流（切片 3b）：`coralc_workflow::events` 定义 7 类任务事件（`scheduled`/`started`/`finished`/`cached`/`failed`/`pruned`/`blocked`，携带任务 ID、目标、耗时毫秒与结构化诊断——`code` + `message_id` + 标量 `args`，不含本地化文本，另含输入/输出工件哈希与关键路径标志），单行 NDJSON 流式输出；`coralc --emit-workflow-events` 限 `--check` 与 `--emit=exe`（与 `--error-format=json` 互斥）——按实际执行的计划子集先发 `scheduled` 脉冲，对真实流水线阶段配对 `started`/`finished`，诊断错误发 `failed`，构建提前终止时补发 `blocked`；任务 ID 与 `--emit=workflow` 计划一致。
- `--replay-workflow-events` 事件回放（切片 3c）：`coralc_workflow::replay` 逐行校验事件日志的生命周期（重复调度、未启动即终止、重复终止、同一任务混用两个目标等带行号的错误），按记录耗时重建单链时间线，输出摘要行、`target`/`wall`/关键路径、逐任务 `start -> end ms` 时间线、失败任务的结构化诊断与 `pruned`/`blocked` 列表；`coralc --replay-workflow-events <log>` 以退出码 0（回放构建无失败）/1（日志含 failed 或 blocked）/2（日志不可读、生命周期不一致或与编译/发射旗标组合）区分结果。
- JIT 缓存默认目录与 GC（切片 3d）：`coralc --emit=run` 的固定档位在未给 `--jit-cache-dir` 时默认使用入口文件旁的 `.coral/jit-cache`（设计 §12.7），`--no-jit-cache` 禁用默认目录（与 `--jit-cache-dir` 互斥、限 `--emit=run`）；`--watch` 与 `--jit-tier=auto` 自动不参与默认缓存。每次成功写入后自动 GC：按修改时间从旧到新驱逐直至条目数 ≤ 64 且总字节 ≤ 256 MiB，清扫失败不影响运行。
- 查询系统核心与事件工件哈希（切片 3e）：新增 `coralc_query`（设计 §4.2）——16 种查询键（与设计查询表同名）、`QueryContext`（工具链/目标/配置标签/profile/依赖摘要）内容哈希键、`QueryDb` 记忆表（输出哈希+诊断+依赖边+驱逐类）：失效沿依赖边传播至不动点，`Heavy` 条目按插入序最旧驱逐而 `Pinned` 常驻，诊断按稳定顺序缓存；`coralc_query::hash`（流式 FNV-1a 64 + 长度前缀分帧）接替 JIT 缓存、`coral` 构建缓存/`Coral.lock` 与测试的三份同体哈希。`--emit-workflow-events` 的 `input_hash`/`output_hash` 落地为真实内容哈希：parse_file 输入=入口源文本/输出=AST 转储、cfg_expand 输入=配置标签集、expand_macros 输出=展开 AST 转储、lower_hir 输出=HIR 转储、build_mir 输出=MIR 转储、mono_instance 输出=MonoMIR 转储、codegen_unit 输出=对象镜像集、link 输入=同一对象镜像集摘要/输出=链接产物字节；同输入跨运行确定、源码编辑联动变化。
- `coral doctor` 工具链与语言包核对（切片 4a）：`coral doctor` 不要求 `Coral.toml`，输出确定性文本报告——`coralc` 探测（与构建同一发现顺序，运行 `--version` 回显版本行）、宿主目标三元组（`target_lexicon::HOST`）与内嵌语言包完整性（`Localizer::builtin()` 解析校验后逐 locale 报告目录消息总数与缺失条目，缺失逐条列出；设计 §15.2 缺失翻译不阻断编译、doctor 报告缺失）；全部通过退出 0、任一检查失败退出 1。
- `coral fmt` 源码格式化（切片 4b）：token 级规范化——`SourceMap`+`coralc_lexer` 词法化后从 token 间隙重建行/块注释（嵌套块注释按深度配对），保留 `///`/`//!` 文档注释与 `#[...]`/`#![...]` 文件标签；保留源行结构（连续空行折叠为一个），按花括号深度以 4 空格缩进，行内空格按规范表收紧（调用/索引紧贴、分隔符前无空格）；歧义符号（泛型 `<>` 与比较、`<<`/`>>`、`&`/`&&`、`|`/`||`、一元/二元 `*`/`-`）保留源间距；输出重新词法校验（诊断为空且 token 种类序列逐项一致）通过后才写盘，行尾统一 LF。`coral fmt [--check] [PATH...] [--manifest-path PATH]`：无 PATH 时以清单为根递归 `src/**/*.coral`（无清单为用法错误）；`--check` 输出 `would reformat <path>` 不写盘、有差异退出 1；词法错误文件报告诊断数并保持原样。
- `coral doc` 文档生成（切片 4c）：`coralc --emit=doc` 在前端（词法/解析/CFG/HIR）通过后把 cfg 处理后的 crate 渲染为独立 HTML——`///`/`//!` 文档注释为正文，签名为源文本切片（保留可见性/限定符/泛型/where 的原始拼写，括号深度守卫类型内分号），`impl`/trait 成员嵌套、inline 模块递归、crate 级文档置顶；`& < > "` 转义；不运行类型检查/借用检查/代码生成（设计 §14.4「不执行代码」）。`--doc-title` 缺省为入口文件干名且仅限 `--emit=doc`（与 `--error-format=json` 互斥）。`coral doc [--output DIR] [--manifest-path PATH]`：写入 `<DIR>/<包名>/index.html`（DIR 默认 `.coral/doc`）并打印路径；包名含路径分隔符或 `.`/`..` 时拒绝。
- `coral lsp` 语言服务器（切片 4d）：`coral lsp` 无需清单，在 stdin/stdout 上服务 LSP base protocol（`Content-Length` 帧；坏 JSON 回 -32700、未知方法回 -32601）——生命周期 `initialize`（`textDocumentSync: 1` 全量同步、`positionEncoding: utf-32`、`serverInfo=coral-lsp`）/`shutdown`/`exit`（未 shutdown 的 exit 或 stdin EOF 退出 1）；文档全在内存（`didOpen`/`didChange` 全量覆盖/`didClose`），每次变更以 lexer/parser 纯前端产诊断并经 `textDocument/publishDiagnostics` 推送（severity 映射 1/2/3、稳定错误码、0 基行列按 Unicode 标量）；不运行类型检查/借用检查/代码生成。`coral` 增内部依赖 `coralc_parser` 与直接依赖 `serde_json`（无新增第三方包）。
- 跨过程 MIR 优化与 `--emit=opt-report`（切片 5a）：新增 `coralc_opt`（设计 §B/§7.5/§11.2/§12.11）——以实例调用图强连通分量按被调用者优先顺序，在每调用点分类为内联或拒绝：`no_mir`（缺失/歧义实例、`external`/`method`/`intrinsic`/空体）、`barrier`（调用者或 callee 侧 `#[jit]`/`#[hot_reload]`，附 `#[auto]`/`#[aot]` 建议）、`recursive`（同 SCC）、`cleanup`（unwind 清理边/async）、`budget`（callee ≤ 8 块/≤ 24 语句、增长 ≤ 64 语句）；通过者经 `coralc_mir::inline_call`（与 `proc` 内联同一拼接原语）拼接，效果摘要沿调用图不动点合并回写实例。报告为确定性 JSON（`schema: 1`，`--emit=opt-report` 写 stdout、与 `--error-format=json` 互斥）：`instances`（symbol/来源/blocks/statements/效果/屏障/镜像 `aot|jit`）、`decisions`（caller/callee/action/reason/detail/barrier/side/suggestion）、`opaque_hot_edges`（屏障拒绝的跨层调用边）。`coralc --emit=obj|exe` 与固定档位 `--emit=run` 在单态化后、后端分区前运行同一优化管线（JIT/AOT 共用优化后 MonoMIR；`--emit=mir` 仍为未优化调试视图）；`--jit-tier=auto`（插桩依赖调用边界）与 `--watch`（版本交换依赖稳定入口）跳过优化。
- AOT 镜像与 AOT/JIT 互调（切片 5b，设计 §12.4/§12.5）——混合可执行文件：`coralc --emit=exe`（Cranelift 后端、未 `--aot-only`）且程序含 `#[jit]`/`#[hot_reload]` 实例时，这些实例经 `compile_object_jit_selected` 成组编为一个 Cranelift Baseline 镜像作为 payload，AOT 对象容纳其余实例（程序入口恒 AOT）并为每个 JIT 实例发射同名导出桩——桩体从可写函数指针槽 `call_indirect`，槽初始指向 `coral_jit_unbound`；payload 与两张启动表（导入：AOT 符号→地址；桩：JIT 符号→槽）嵌入只读数据，`coral_main` 包装在调用主函数前执行 `coral_jit_boot`。`coralrt_jit` 新增 `boot` 模块：导入表优先、`host_symbols` 兜底地经既有重定位装载器装载镜像，把每个导出写回对应槽后令镜像常驻（缺镜像/坏名字/缺导出/缺槽一律确定性 abort）；`crate-type` 增 `staticlib` 供嵌入。链接侧新增 `jit_runtime_library` 发现（`CORAL_RT_JIT_PATH` 覆盖、工作区 `target/{debug,release}`）与混合系统库集合（MSVC advapi32/bcrypt/kernel32/ntdll/userenv/ws2_32；Unix `-ldl -lpthread -lm`），并按链接序放行两 Rust 静态库的固定符号垫片重复（`coralrt_core` 先入、panic 边界为 core 的确定性 abort）。`--emit=obj`、LLVM/mixed 后端与纯 AOT 程序保持整程序 AOT 镜像（v1 限定）；`--aot-only` 继续按 E-AOT-001 拒绝；`scripts/ci.sh` 在测试前构建 `coralrt_jit` 的 staticlib 工件。
- 性能门槛与 ARM64 Mach-O JIT 缓存镜像加载（切片 5c）：`coralrt_jit` 镜像加载器解码 AArch64 指令级重定位——`ARM64_RELOC_BRANCH26`、`PAGE21`/`PAGEOFF12` 与 `GOT_LOAD_PAGE21`/`GOT_LOAD_PAGEOFF12` 对（含 `ARM64_RELOC_ADDEND` 配对加数的显式/隐式区分、ADD-immediate 未缩放与 load/store imm12 按访问宽度缩放），GOT 对经合成槽位持绝对地址；同时修复 Mach-O 符号前导下划线还原与符号地址按节基址归一，5 处 macOS-arm64 `ignore` 移除、缓存命中用例恢复全平台运行（driver 以交叉发射的真实 arm64-Mach-O 对象过加载器验证，实机复验待下次 macOS 运行）。`scripts/bench.sh` 增设 §18.4 混合分层门槛：`tests/bench/hybrid/` 的 AOT/JIT 孪生内核对（`hot_calls` 逐调用桩路径、`loop_sum` 单入口启动路径）逐轮交替采样取中位数，混合 vs 全 AOT 回退预算 10%（M4 校准值），超预算退出 1（本机 hot_calls +1.6%、loop_sum −0.9%）。门槛顺带暴露并修复 LLVM 后端缺陷：Windows 静态重定位模型把全局地址降为 32 位立即数（`IMAGE_REL_AMD64_ADDR32`），link.exe 默认镜像标志以 LNK2017 拒绝，含字符串数据的 `--backend=llvm` 可执行文件此前无法在 Windows 链接；改为全平台 PIC 并新增 driver 回归测试。
- 安全与供应链（切片 6，设计 §16/§14.5/§17.4）：`coralc --emit=metadata` 发射密封 `.coralmeta`（format 1：宏清单/标签声明/config tags/`source_hash` 与覆盖其余字段的 SHA-256 `checksum`，无时间戳/路径/locale 依赖；读取重算校验）；Windows 链接 `/Brepro` 与新增发布门槛 `scripts/repro.sh`（异目录/异时区/异时刻两次编译的对象、可执行文件与元数据逐字节一致）；构建缓存升级 `coral-build-cache-v2`（每条目 SHA-256 摘要，篡改或缺摘要条目删除重建并告警）；新增 `coral audit` 只读供应链报告（依赖/锁钉住状态/宏清单/标签声明/能力面/元数据校验，锁漂移或元数据无效退出 1、绝不写锁）；`scripts/audit.sh` 依赖审计门（`cargo metadata --locked` 一致性、无 git 源、注册表包全带校验和、`[workspace.dependencies]` 仅精确钉住/path；137 个注册表包与 25 条钉住全过）由 `ci.sh` 直接调用、`ci.ps1` 原生等价实现；对抗语料覆盖递归宏/特权语法/跨包 cfg 劫持/缓存投毒/环境扰动，语料暴露并修复 Windows 主线程栈溢出（编译器改在专用 16 MiB 栈线程运行，ICE 退出码 3 不变）。
- 全量验收（切片 7，设计 §17.4）：新增 `coralc_tags` 集成套件 `error_codes.rs`——8 项测试逐一构造程序断言 E-TAG-002/005/006/007/009/010/011 与 W-TAG-002 的代码串，补齐后 42 个消息目录错误码全部有测试侧断言（其余由 corpus manifest 的 `semantic_code` 比对、常量断言与既有字面量断言覆盖）；删除从未发射、亦不在消息目录中的 `ICE_CODE` 常量（设计 C11：ICE 不作用户可见错误码；ICE 行为由退出码 3 集成测试覆盖）。§17.4 十三项发布门槛逐项核对并记录证据（路线图 §7 切片 7 记录）：规范示例/负例、AOT/JIT 差分、GPU CUDA+Vulkan 与多家族互操作、执行模型与 E-TY-021/022 负例、AOT-only 符号扫描、混合后端差分与 ABI、消息目录与 en-US/zh-CN 快照、JSON/LSP 非本地化数据均由既有测试覆盖；`scripts/repro.sh` 三项 PASS、`scripts/bench.sh`（含 LLVM 行与混合分层门槛）全表通过、依赖审计门在本轮 CI 内运行；多目标矩阵 Windows 本机全量复验（Linux 虚拟机与 macOS 实机的终树复跑原列为评审移交项，已在 review_1 处理中于两台测试机完成，见"测试与验证"）。

最新验证结果：

- 本机（Windows、RTX 5060 Laptop、LLVM 21.1.8 `/MD`）：95 套件 787 项 0 失败，`CI checks passed.`（2026-12-14，D10 切片 7 后全量复验；较 D9 终树 +190 项 = 切片 1 的 13 项 + 切片 2a 的 11 项 + 切片 2b 的 17 项 + 切片 2c 的 18 项 + 切片 2d 的 12 项 + 切片 2e 的 9 项 + 切片 2f 的 4 项 + 切片 3a 的 2 项 + 切片 3b 的 11 项（`coralc_workflow` 单元 3 + driver 集成 4 个新测试函数 × 双流水线） + 切片 3c 的 10 项（`coralc_workflow` 单元 4 + driver 集成 3 个新测试函数 × 双流水线） + 切片 3d 的 12 项（driver bin 单元 3 + driver 集成 3 个新测试函数 × 双流水线） + 切片 3e 的 15 项（`coralc_query` 单元 11 + driver 集成 2 个新测试函数 × 双流水线） + 切片 4a 的 3 项（`coralc_diag` 单元 1 + `coral` 端到端 2） + 切片 4b 的 9 项（`coral` bin 单元 6 + 端到端 3） + 切片 4c 的 5 项（driver 集成 2 个新测试函数 × 双流水线 + `coral` 端到端 1） + 切片 4d 的 6 项（`coral` bin 单元 5 + 端到端 1） + 切片 5a 的 4 项（driver 集成 2 个新测试函数 × 双流水线） + 切片 5b 的 9 项（`coralrt_jit` 单元 3 + driver 集成 3 个新测试函数 × 双流水线） + 切片 5c 的 6 项（`coralrt_jit` 单元 3 + driver 集成 1 个新测试函数 × 双流水线 + LLVM 字符串数据链接回归 1 个测试函数 × llvm 流水线） + 切片 6 的 15 项（driver 集成 4 个新测试函数 × 双流水线 8 + `coralc_query` 共享 SHA-256 单元 2 + `coral` 缓存完整性单元 2 + `coral` 供应链端到端新套件 4 − `coralc_metadata` 私有 hash 模块 1 项单元删除） + 切片 7 的 8 项（`coralc_tags` 错误码覆盖新套件 8）——driver 新测试函数在默认与 LLVM 两条流水线各执行一次）。最新同提交 `0e0bf23` 全量复验（2026-12-23，`LLVM_SYS_211_PREFIX=C:/LLVM-21-md`）：23 阶段全过、101 套件 ok、924 项通过 / 0 失败 / 2 忽略（2 项为既有手动计时 `#[ignore]`），`CI checks passed.`。
- Linux 虚拟机（Ubuntu 26.04.1、LLVM 21.1.8 于 `/usr/lib/llvm-21`、lavapipe，本轮按 `rust-toolchain.toml` 用 rustc/cargo 1.97.0；系统 cargo/rustc 为 1.100.1）：最新同提交 `0e0bf23` 经 SSH 远端全量 `bash scripts/ci.sh` 23 阶段全过、101 套件 ok、921 项通过 / 0 失败 / 2 忽略，`CI checks passed.`（2026-12-23，三个 LLVM 特性阶段全开）；此前 `bfdc652`（2026-12-14，rustc 1.100.1）为 95 套件 784 项 0 失败 0 忽略，较当时 Windows 本机少的 3 项为 `coralrt_gpu` 中 `#[cfg(windows)]` 门控的单元测试；D9 终树时点值为 87 套件 585 项。
- macOS 实机（Apple M5、macOS 27.2.1、rustc 1.97.0、Homebrew `llvm@21` 21.1.8 于 `/opt/homebrew/opt/llvm@21`）：最新同提交 `0e0bf23` 经 SSH 远端全量 `bash scripts/ci.sh` 23 阶段全过、101 套件 ok、917 项通过 / 0 失败 / 2 忽略，`CI checks passed.`（2026-12-23，三个 LLVM 特性阶段全开；2 项忽略为既有手动计时基准）。本轮跨平台 CI 顺带修复了审计轮引入的三处非 Windows 专属缺陷：`coralrt_core` `WriteError::Unavailable` 的 clippy `dead_code`（`ccfedf2`）、JIT `boot`/`image` 测试夹具在 Mach-O 下的符号双下划线前缀与段名被 `object` 归类为 `SectionKind::Unknown`（`0e0bf23`）；此前 `bfdc652`（2026-12-14）为 95 套件 780 项 0 失败 0 忽略（三个 LLVM 特性阶段首次在 macOS 上运行）。
- GitHub Actions（ubuntu-latest + windows-latest）：最新推送提交 `0c0eb21` 的 run `51271032447` 两作业均 success（2026-12-23；托管 runner 走既定桩后端路径）；此前 run `48967077178` 亦两作业 success。首轮 ubuntu 失败的根因是运行器装有 Vulkan loader 但无注册 ICD，已以 `VkLoadError::NoDriver` 缺失语义修复；首轮 windows exit 1 未复现，CI 脚本已增加 `::error` 注解诊断通道。

当前二十四个编译器 crate、一个构建工具 crate（`coral`）、三个 workspace 内运行时 crate（`runtime/coralrt_jit`、`runtime/coralrt_profile`、`runtime/coralrt_gpu`）与一个独立运行时包（`runtime/coralrt_core`）：

- `coralc_span`：`SourceMap`、`Span`、UTF-8 解码与行列映射。
- `coralc_diag`：结构化诊断、诊断目录、语言包渲染、JSON 输出。
- `coralc_query`：salsa 风格查询引擎骨架（§4.2 查询键、记忆表、依赖边失效传播、驱逐类）与共享内容哈希（FNV-1a 64）。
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
- `coralc_opt`：跨过程优化（设计 §B/§7.5/§12.11）——实例调用图 SCC（被调用者优先）上的每调用点内联/拒绝分类（no-MIR、屏障、递归、清理、预算；`#[jit]`/`#[hot_reload]` 屏障带 `#[auto]`/`#[aot]` 建议）、调用点拼接复用 `coralc_mir::inline_call`、效果摘要沿调用图不动点合并；确定性 JSON `OptReport`（instances/decisions/opaque_hot_edges）支撑 `coralc --emit=opt-report`；`--emit=obj|exe` 与固定档位 `--emit=run` 在单态化后、后端分区前应用。
- `coralc_tags`：编译期标签系统——标签声明/并交差/冲突与文件标签、三值（保障原子 +/−/?、污染原子、H 事实）数据流不动点、构造器推断与深拷贝/移动语义、`fragile`/`infectious`、`assert` 确定性检查、跨过程契约（`ensures`/`preserves`/`break`）、白名单库函数效果、E-TAG-001–014 与 W-TAG 诊断（含状态来源 provenance JSON）；`--check` 覆盖标签检查，`--emit=tag-state` 输出逐块状态报告。
- `coralc_device`：逻辑设备与能力模型——后端家族（部署维度，源码不可见）、布尔能力集合与工作组/网格上限、内核需求集、确定性设备匹配与 `NoSuitableDevice`（不静默降级）；D9 切片 1。
- `coralc_metadata`：`.coralmeta` 骨架、规范签名渲染、SHA-256 校验与往返验证。
- `coralc_codegen`：后端无关的代码生成接口——`Backend` trait、目标表（三元组/数据模型/指针宽度）、对象格式、标量与记录布局、调用约定（设计 §13.1/§13.2）。
- `coralc_codegen_cranelift`：Cranelift AOT 后端——MonoMIR 实例降级、确定性对象输出、`coral_main` 入口包装、`print!`/`println!` 字面量经 `coral_write` 写标准输出（标签检查与 `trust` 不生成机器码）、`extern "C"` 标量调用回退为导入符号；进程内 JIT（`compile_jit`，JIT-0/JIT-1 档位）与可重定位 JIT 镜像（`compile_object_jit[_selected]`）；混合可执行文件（切片 5b）——AOT 子集 + 每 JIT 实例的导出桩（函数指针槽 `call_indirect`）、payload 与启动表嵌入、`coral_jit_boot` 启动调用。
- `coralc_codegen_llvm`：LLVM AOT 后端（feature `llvm` 门控，默认编译为桩）——`llvm-sys` 211 静态链接 LLVM 21.1.x、三目标（Windows x86-64 / Linux x86-64 / macOS AArch64）、`default<O2>` 优化管线、标量函数体降级与 Cranelift 同覆盖面、调试信息 basis。三宿主均已完成 LLVM 阶段全量验证：Windows（自建 `/MD` 21.1.8）、Linux（`/usr/lib/llvm-21` 21.1.8）、macOS（Homebrew `llvm@21` 21.1.8，2026-12-14 首次启用）。Windows 主机的原生 LLVM 后端已可用（自建 `/MD` 版 21.1.8 安装于 `C:\LLVM-21-md`，2026-12-10 全量 CI 验证，原 CRT 混用限制解除），部署步骤见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发）。
- `coralc_codegen_gpu`：GPU 设备代码生成——按 `#[kernel]`/`#[device]` 属性与部署家族筛选 `MonoOutput` 实例。PTX 路径（feature `llvm` 门控，默认桩）：LLVM NVPTX 生成确定性 PTX（`sm_80` 默认，`PTX_Kernel`/`PTX_Device` 调用约定），标量内核/设备函数与调用、控制流、执行模型内置（`thread::*` 索引/屏障/栅栏 → sreg/`bar.sync`/`membar`）。SPIR-V 路径（纯 Rust 发射器，始终可用）：SPIR-V 1.6 二进制（Vulkan 1.3 基线），状态机结构化控制流（含 `thread::sync` 的函数走 sweep 调度器保证屏障收敛）、push constant 标量参数、`DeviceSlice` 存储缓冲描述符、Input 内置与带接口闭包的入口点；D9 切片 2/4a/5/6/8/9a/9b/9c（含 `Rvalue::Len` → `OpArrayLength`、比较结果槽 `bool` 修正、内核 `Result` 错误槽 ABI、`&gpu::DeviceSlice<T>` 参数 ptr+i64 len 展开 ABI 与切片元素读写，以及设备内联汇编——`asm::` 内在经 `LLVMGetInlineAsm` 发射，约束 f/d/r/l、输出 `$0`）。
- `coralrt_core`（`runtime/`，独立包）：最小 `no_std` 运行时——CRT 入口、`coral_main` 调用、标准流写入、panic 边界（退出码 101）与进程退出；已支持/尚未支持的功能清单见路线图 §7 D6 记录。
- `coralrt_jit`（`runtime/`，workspace 内）：CPU JIT 运行时——多页 W^X 可执行内存（代码页 RX、数据页 RO）、稳定入口 trampoline、注册表原子换绑热重载、对象文件加载与重定位（COFF/ELF）、`CacheKeyBuilder`（§12.7 缓存键）；混合可执行文件支持（切片 5b）——`boot` 模块（`coral_jit_boot` 以导入表/宿主符号解析嵌入镜像并回填桩槽、`coral_jit_unbound` 未绑定陷阱）与 `staticlib` crate-type；`unsafe` 使用按工程规范 §5.2 登记。
- `coralrt_profile`（`runtime/`，workspace 内）：剖析计数 hub——每符号调用/侧出口原子计数、确定性 tier 决策与热阈值。
- `coralrt_gpu`（`runtime/`，workspace 内）：GPU 运行时——运行时动态加载 CUDA 驱动（无头文件/链接依赖，缺失时结构化 `LoadError`）、主上下文保留与线程亲和、设备缓冲区、FIFO 流与事件计时、PTX 模块装载与内核 launch（参数按 8 字节小端编组、几何越限报 `NoSuitable`）；错误槽（8 字节 ABI、设备侧首错保留）、trap 映射、统一/锁页内存与异步拷贝；Vulkan 路径（切片 6）：动态加载 `vulkan-1.dll`（Unix `libvulkan.so.1`/`libvulkan.so`）、实例/设备/计算队列、主机可见存储缓冲、DescriptorSet 0 按参数序、≤128 字节 push constant、栅栏同步提交与回读，本机 3 个 Vulkan 设备真实执行 SAXPY；多家族注册表（切片 7a：`DeviceSet` 统一发现与显式选择、`OpenedDevice` 分派、`gpu::raw` 原生句柄）与跨家族外部内存/外部事件互操作（切片 7b，Windows NT 句柄路径：CUDA VMM 可导出分配 → Vulkan 导入存储缓冲；Vulkan 时间线信号量导出 → CUDA 导入流序信号 → Vulkan `launch_waiting` 等待提交，RTX 5060 端到端验证）；工作组共享内存与屏障归约端到端（切片 8，E-37：`gpu::shared` 分块求和 4×256，每组 256.0）；E-18 `vec_add`（1<<20 元素全 3.0）与 E-21 `#[device] proc` ReLU（输出 0 2 3）端到端（切片 9a，本机全部 Vulkan 设备真实执行）；E-19 内核错误槽（NaN 报告 `NonFinite` code=1 且 payload<65536、有限输入槽清零且 `out` 复制输入；切片 9b，本机全部 Vulkan 设备真实执行）；E-39 SAXPY 端到端（切片 9c：PTX 内联 `fma.rn.f32`，本机 RTX 5060 真实执行 1024 元素全部 4.0）；`unsafe` 使用按工程规范 §5.2 登记。
- `coralc_workflow`：确定性构建计划、任务事件（`events`：7 类生命周期事件与 NDJSON 序列化）、事件回放（`replay`：生命周期校验与单链时间线重建）与本地顺序执行器。
- `coral`：构建工具——`Coral.toml` 清单与 profile 解析、`build`/`run` 调度 `coralc`（`CORALC` 覆盖/同目录定位）、`.coral/build/` 输出布局与退出码约定、`[dependencies]` 解析与 `Coral.lock` 维护（`--locked`/`--offline`）、`[build.backend-map]` 校验与透传、`[workflow]`/`[device]` 表校验与 `build --emit-workflow` 计划输出、可执行产物的内容寻址缓存（`CORAL_LOG` 可观测）；`D10` 切片 1、2a–2f。
- `coralc_driver`：`coralc` 命令行入口；`mod name;` 外部模块加载（`name.coral`/`name/mod.coral`，经同一前端后并入同一 crate，缺失文件与模块循环报 E-PAR-001）；`--extern NAME=PATH` 跨包整程序接入（crate 级模块，HIR 统一取号）；`--backend=mixed` 按代码生成单元逐模块发射对象（Cranelift/LLVM 可混用）并统一链接；混合可执行文件（切片 5b）——`--emit=exe` 且程序含 `#[jit]`/`#[hot_reload]` 时选取 JIT 实例（`jit_scope`，程序入口恒 AOT）、编入嵌入镜像与启动表，链接 `coralrt_jit` staticlib（`jit_runtime_library` 发现）；`--emit=workflow` 计划策略开关（`--keep-going`/`--max-parallel`）与全阶段计划 DAG（11 个流水线阶段任务、端口与依赖链）；`--emit-workflow-events` 任务事件流（真实阶段 `started`/`finished`/`failed` 配对，提前终止补发 `blocked`）；`--emit=opt-report` 跨过程优化报告（屏障收集自配置后 HIR；obj/exe/固定档位 run 共用优化后 MonoMIR，auto 档位与 watch 保留调用边界）。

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

`coralc_codegen_llvm` 与 `coralc_codegen_gpu` 的 PTX 真实 LLVM 降级位于各自的 `llvm` feature 之后，默认关闭（编译为桩）；`coralc_codegen_gpu` 的 SPIR-V/Vulkan 发射器为纯 Rust，任何构建均可用。启用该 feature 需要本机安装 LLVM 21.1.x 并设置 `LLVM_SYS_211_PREFIX`；`scripts/ci.sh`/`ci.ps1` 会自动探测（`LLVM_SYS_211_PREFIX`，或 Linux 的 `/usr/lib/llvm-21` 等、Windows 的 `C:\Program Files\LLVM`/`C:\LLVM`、macOS 的 Homebrew keg `/opt/homebrew/opt/llvm@21`/`/usr/local/opt/llvm@21`），未探测到时构建桩并跳过特性阶段；Homebrew LLVM 需 `-lzstd` 而 Apple 的 `cc` 不搜索 Homebrew 库目录，故 `ci.sh` 在 Darwin 上把 Homebrew `lib` 与 `opt/zstd/lib` 追加进 `RUSTFLAGS -L`。Windows 主机的 LLVM 部署方案与已知 CRT 限制见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发）。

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
| `--emit opt-report` | 将跨过程优化报告打印到 stdout：内联/拒绝决策（含原因、屏障侧与 `#[auto]`/`#[aot]` 建议）、屏障跨层调用边、实例来源、尺寸与效果摘要（确定性 JSON，`schema: 1`；与 `--error-format=json` 互斥） |
| `--emit obj` | 为所选目标写对象文件（默认与输入同名、按目标格式取扩展名） |
| `--emit exe` | 写对象文件并链接为主机可执行文件（需要预构建的 `coralrt_core` 与 MSVC 链接器） |
| `-o, --output <PATH>` | 对象/可执行文件输出路径（仅 `--emit obj|exe`）；链接器可用 `CORAL_LINKER`、运行时库可用 `CORAL_RT_PATH` 覆盖 |
| `--emit workflow` | 将确定性 Workflow 计划以 JSON 打印到 stdout |
| `--emit run` | 经 CPU JIT 直接运行程序（进程内编译、加载并执行，程序退出码即 `coralc` 退出码） |
| `--error-format human\|json` | 诊断格式，默认 `human` |
| `--locale <LOCALE>` | 人类可读诊断的语言，例如 `zh-CN` |
| `--target <TRIPLE>` | 记录目标三元组并写入 Workflow 计划 |
| `--tag <TAG>` | 启用自定义配置标签（可重复）；参与 `#[when]` 与文件标签求值，并计入 JIT 缓存键 |
| `--release` | 启用内置 `profile_release` 配置标签 |
| `--backend <cranelift\|llvm\|mixed>` | `--emit=obj`/`--emit=exe` 使用的代码生成器，默认 `cranelift`；选择 `llvm` 需要以 `--features llvm` 构建的 `coralc`（见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发））；`mixed` 逐模块按 `--backend-map` 发射对象（仅 `--emit=exe`）；`--emit=workflow` 时记入计划 `params.backend`，`--emit=opt-report` 时记入报告 `backend` 字段 |
| `--backend-map <MODULE=BACKEND>` | `--backend=mixed` 的逐模块后端映射（可重复）；`MODULE` 为 `default` 或 `::` 分隔模块路径，`BACKEND` 为 `cranelift`/`llvm`；最长前缀匹配，未命中的单元用 `default`，缺省 LLVM；脱离 `--backend=mixed` 为用法错误 |
| `--keep-going` | `--emit=workflow` 计划策略：任务失败后继续独立分支，写入 `policies.keep_going`；其它 `--emit` 下为用法错误 |
| `--max-parallel <COUNT>` | `--emit=workflow` 计划策略：最大并行任务数（`0` ⇒ 自动），写入 `policies.max_parallel`；其它 `--emit` 下为用法错误 |
| `--aot-only` | 拒绝 `#[jit]`/`#[hot_reload]` 项（E-AOT-001），确保产物不含 JIT 运行时符号 |
| `--jit-tier <0\|1\|auto>` | `--emit=run` 的分层策略：`0` 快速最小优化（默认），`1` 同源 MonoMIR 优化编译，`auto` 以插桩 JIT-0 运行并把热函数提升到 JIT-1 |
| `--jit-hot-threshold <COUNT>` | `--jit-tier=auto` 的提升阈值（调用次数，默认 1000） |
| `--watch` | 源文件变化时热重载正在运行的程序（`--emit=run`；需固定 tier） |
| `--jit-cache-dir <PATH>` | 将固定 tier 的 JIT 对象镜像持久化到该目录，输入完全一致时后续运行直接复用（§12.7） |
| `--no-jit-cache` | 禁用默认 JIT 缓存目录（固定 tier 默认 `<入口目录>/.coral/jit-cache`；与 `--jit-cache-dir` 互斥） |
| `--link-object <PATH>` | 链接一个额外的预编译对象到可执行文件（可重复），例如由另一个 Coral 后端发射的对象；仅 `--emit=exe` |
| `--extern <NAME=PATH>` | 把一个依赖包的根文件接入为 crate 级模块 `NAME`（可重复；NAME 须为简单标识符、PATH 须存在）；依赖包内的 `mod` 以该包目录为解析根 |

多文件模块（草案 §9.1）：`mod name;` 从入口文件所在目录按模块路径加载 `name.coral` 或 `name/mod.coral`，加载单元经与入口相同的前端（文件标签、`#[when]` 裁剪、宏展开、HIR 降级）后并入同一 crate；模块文件缺失或被 `#[when]` 裁剪的声明不加载，重入入口文件按模块循环拒绝（均报 E-PAR-001）。跨包编译（草案 §9.2）：`--extern NAME=PATH` 将依赖包以 crate 级模块并入同一 crate（整程序单 crate，依赖包的 `mod` 以其自身目录为根，可见性按 `pub` 规则约束）。`--watch` 目前只支持单文件程序（多文件或含 `--extern` 的程序报用法错误，退出 2）；JIT 缓存键覆盖全部加载文件的内容。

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

### `coral` 构建工具

```bash
coral <build|run|doc|fmt|doctor|lsp> [OPTIONS] [ARGS...]
```

| 选项 | 说明 |
| --- | --- |
| `--profile <NAME>` | 构建 profile，默认 `dev`；`dev`/`release` 隐式，可在 `Coral.toml` 的 `[profile.*]` 声明更多 |
| `--target <TRIPLE>` | 目标三元组；默认取清单 `[build].targets[0]`，否则 host |
| `--backend <cranelift\|llvm\|mixed>` | 覆盖 `[profile]`/`[build]` 的后端选择（`mixed` 配合清单 `[build.backend-map]` 逐模块选择后端） |
| `--aot-only` | 生成 AOT-only 产物（映射到 `coralc --aot-only`，拒绝 `#[jit]`/`#[hot_reload]`） |
| `--tag <TAG>` | 启用自定义配置标签（可重复，透传 `coralc --tag`） |
| `--locked` | 要求 `Coral.lock` 与解析后的依赖图一致；缺失或不一致报用法错误（退出 2），绝不重写锁文件 |
| `--offline` | 依赖解析禁止网络访问（path 依赖不受影响；git 依赖报告禁用） |
| `--manifest-path <PATH>` | `Coral.toml` 路径，默认 `./Coral.toml` |
| `-o, --output <PATH>` | 覆盖产物路径；默认 `.coral/build/<profile>/<target\|host>/<name>[.exe]` |
| `--emit-workflow[=json]` | 输出 Workflow 计划 JSON 而不构建可执行文件（设计 §3.5.7）；`[workflow]` 表存在时透传 `--keep-going`/`--max-parallel`；`--emit-workflow` 即 `=json`，与 `run`、`--output` 互斥 |

`coralc` 定位顺序：`CORALC` 环境变量 > 与 `coral` 同目录/上级目录的 `coralc` > `PATH`。`release` profile 以 `coralc --release` 构建（启用内置 `profile_release` 标签）。退出码与 `coralc` 相同（0/1/2），`run` 透传被运行程序的退出码。`coral doctor` 无需清单：检查 `coralc` 可执行性（`--version`）、宿主目标三元组与内嵌语言包完整性（逐 locale 报告消息总数与缺失条目），全部通过退出 0、任一检查失败退出 1。`coral fmt` 无 PATH 时加载清单并对根包 `src/` 递归格式化（显式 PATH 可为文件或目录）；`--check` 只报告差异不写盘，有差异退出 1。`coral doc` 将包 API 渲染为 HTML 文档写入 `.coral/doc/<包名>/index.html`（`--output` 改写入根目录）。`coral lsp` 在 stdin/stdout 上启动语言服务器（无需清单）。

依赖（草案 §9.2、设计 §14.1–14.3）：`[dependencies]` 键为源码中引用的模块名（`-` 拼写为 `_`），条目支持 `path`（相对声明方包根；传递依赖深度优先展开、环报错）与 `git` + `rev`（解析但尚未实现，报用法错误）。解析结果写入包根的 `Coral.lock`（`version = 1`；`[[package]]` 记录 name、version、`path+` 源拼写与 FNV-1a 64 内容指纹，按名字排序）：`coral build`/`run` 在锁文件缺失或漂移时自动重写，`--locked` 改为报错；`--offline` 禁止网络。每个依赖包须有 `src/lib.coral`，并以 `coralc --extern <模块>=<路径>` 接入同一整程序编译。

混合后端（设计 §14.2）：`[build] backend = "mixed"` 时，`[build.backend-map]` 把模块（键为 `default` 或 `::` 分隔模块路径，最长前缀匹配）映射到 `cranelift`/`llvm`；未命中的代码生成单元用 `default`，缺省 LLVM。`coral` 校验映射值并透传 `coralc --backend=mixed --backend-map MODULE=BACKEND`；`[build.backend-map]` 在非 mixed 构建中是用法错误。

Workflow 与设备（设计 §14.2/§10.5）：`[workflow]` 表（`cache-dir`、`keep-going`、`distribute`、`max-parallel`，未知字段拒绝）驱动 `coral build --emit-workflow` 输出的计划策略；`distribute` 在分布式执行落地前仅接受 `off`。`[device] families`（`cuda`/`metal`/`rocm`/`vulkan`）是部署事实：每个家族启用内置配置标签 `gpu_<family>`（参与 `#[when]`/文件标签裁剪与 JIT 缓存键），不构成后端选择。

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
├── 环境支持矩阵.md                    # 构建/目标环境优先级（v0.5.9，已确认）
├── crates/                           # 编译器各阶段 crate
├── runtime/coralrt_core/             # 独立 no_std 运行时包（不在 workspace 内）
├── runtime/coralrt_jit/              # W^X 可执行内存、热重载、对象加载与缓存键（workspace 内）
├── runtime/coralrt_profile/          # 剖析计数与 tier 决策（workspace 内）
├── runtime/coralrt_gpu/              # CUDA/Vulkan 运行时：驱动动态加载、缓冲区/流/事件/launch（workspace 内）
├── tests/bench/                      # 性能基线内核与混合分层门槛（scripts/bench.sh；hybrid/ 为 AOT/JIT 孪生对）
├── scripts/ci.sh / ci.ps1 / bench.sh # 本地 CI 与性能基线入口
└── .github/workflows/ci.yml          # 远端 CI
```

各阶段 crate 按 `开发路线图.md` 逐步创建，不提前建立空 crate。
