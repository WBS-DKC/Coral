# Coral 编译器 D10 完整代码审计报告

- 日期：2026-12-17
- 触发：D10 review_1 之后，Linux 与 macOS 设备未接入、review_2 未提供，按 D6 审计先例补做一轮完整代码审计。
- 范围：workspace 全部 28 个成员 crate、独立运行时 `runtime/coralrt_core`、`runtime/coralrt_{jit,gpu,profile}`、构建工具 `crates/coral`、CI 与门限脚本（`scripts/{ci.sh,ci.ps1,audit.sh,repro.sh,bench.sh}`）。
- 方法：静态走查（unsafe/unwrap/panic/溢出/递归/资源边界）+ 对抗性探针复现 + 差分与规模测试。每个疑点先以最小语料复现，期望值人工推算，修复后以仓库内回归测试固化；不可修复或规格未定的差异记入 §5。

## 1. 审计纪律

1. 疑点必须可复现：探针语料与命令写入 `target/`，期望值先手算再运行，不以编译器自身输出为准。
2. 修复必须有对照：每个"应当拒绝"的探针配套"应当接受"的负向对照，防止修复引入过度拒绝。
3. 修复必须固化：所有确认修复均落入仓库内自动化测试，不依赖临时探针。
4. 退出码不得被管道吞没：统一 `cmd > log 2>&1; echo $?`，探针脚本记录退出码与 stderr 字节数。
5. 崩溃与无界输出按缺陷对待，不论是否"仅由畸形输入触发"：编译器对任意输入必须终止于 0/1/2/3 之一，且诊断量有界。
6. 安全属性以承诺为准：模块文档声明的 W^X、缓存条目不可信、原子发布等承诺若与代码不符，按缺陷处理。
7. 不通过缩小限制掩盖缺陷：栈大小上调、深度上限下调、跳过断言均不接受；须改为真正的守卫或迭代算法。
8. 规格冻结：本轮不改语言规格语义；需要语义裁定的项走勘误流程并记入 §5。
9. 引用必须核验：写入报告的 `file:line` 须先确认文件存在、符号存在、行数足够。本轮审计清单中确有失效引用（`coralc_typeck/src/const_eval.rs` 从未存在，`infer.rs` 仅 535 行而清单标至 2295 行），已按核验后的真实位置改写；结论以复现与测试为准，不以原始引用为准。

## 2. 覆盖矩阵

| crate / 组件 | 审计内容 | 结论 |
|---|---|---|
| `coralc_span` | BOM/CRLF/孤立 CR 归一化、字节 span 与行列换算、整段 span 取文本的调用点 | 原报「单诊断携带 116 MB 文本切片」**不可复现**（`SourceFile::ann` 不存在，`span_text` 的六个非测试调用点均不把整段文本写入诊断，见 §3.10）；同族的输出体量问题以 F78 修复（折叠窗口实测：单条诊断最长行 ≤135 字符） |
| `coralc_lexer` | token tree 构造递归、字面量后缀、未闭合构造的错误量 | **发现 F75**（定界符嵌套无上限 → 栈溢出）已修；诊断总量随前端批次的 `DiagnosticBudget` 收敛，`1f64` 后缀与未闭合构造的错误量由主控探针复核（见 §3.9） |
| `coralc_parser` | 表达式/地点/标签解析递归守卫、错误恢复预算、`MAX_DEPTH`/`MAX_SPINE` 生效范围 | **发现 F79**（`else if`/地点链迭代建树绕过 `MAX_DEPTH`）与 **F82**（同级运算符链完全不计入任何预算，`1+1+…` n≥5000 在展开阶段栈溢出）；两者已修，回归测试 `iteratively_built_chains_hit_the_nesting_limit` + `flat_operator_chains_charge_the_spine_budget`；标签表达式与错误恢复在 5000 token 畸形流上均 <0.7 s 以退出码 1 终止（见 §3.9） |
| `coralc_ast` | 节点模型、转储与哈希成本 | **发现 F70（左深链 `{:#?}` Θ(n²) 且自递归，≈1,000 项即栈溢出）**，已以预算序列化器修复 |
| `coralc_hir` | 降级递归、`continue` 改写、cfg/`#[when]` 裁剪与条件表达式解析、宏展开递归 | **发现 F74**（`#[when]` 无深度上限 → 栈溢出）已修；降级深度由前端批次的 `MAX_LOWER_DEPTH = 256` 封顶，其回归测试与两处代理遗漏由主控补齐（见 §3.9）；展开层深度经复核由解析 `MAX_DEPTH` 与宏 `MAX_DEPTH = 128` 双重约束，无需再加守卫；该结论由 **F82** 修正——同级运算符链不受任何一侧约束，溢出点在 `expand_expr`，修复置于解析器的 `MAX_SPINE` 而非展开层 |
| `coralc_resolve` | 可见性前缀、glob 再导出、按名查找复杂度 | **发现 F64（逐定义线性扫描，占全流程 110 s 中的 107 s）**，已以 `NameIndex` 修复（5000 定义泛型语料 resolve 11,854 ms → 13 ms）；正确性无新问题（D1 已 Accept） |
| `coralc_typeck` | 结构类型递归、借用降级、字面量范围与形态、常量折叠溢出 | **发现 F30–F34** |
| `coralc_borrowck` | drop 脚手架递归深度 | **发现 F31** |
| `coralc_mono` | 实例键完整性、深度守卫、按实例重复解析、未知类型尺寸、体缺失静默 | **发现 F35–F39** |
| `coralc_mir` | `proc` 内联的重映射、块定位、数组折叠、数组长度、调用槽位约定、间接调用 | **发现 F6/F40–F42/F73**；F73（闭包环境被静默丢弃）改为验证期响亮失败，遗留 F76 需规格裁决 |
| `coralc_diag` | 诊断模型、排序、NDJSON、目录与语言包一致性、诊断总量上限 | 原报「诊断总量无上限（36,321 条 → 1.4 GB stderr）」由前端批次的 `budget.rs`（`STAGE_DIAGNOSTIC_LIMIT = 64` + 折叠汇总）修复，词法/解析/降级/展开四阶段接入（见 §3.9）；目录 160 条 ↔ `ALL_MESSAGE_IDS` 160 条 ↔ 两语言包各 160 条逐条校验通过 |
| `coralc_metadata` | 外部项渲染、`source_hash` 覆盖面、宏定义哈希、`repr(C)` 判定、实现生命周期 | **发现 F43–F47** |
| `coralc_tags` | `assert` 确定性检查覆盖（含 `const`/`static` 初始化器）、未声明标签名、调用点摘要查找键 | **发现 F48/F49**；「回落到内建 arch」不可复现，真实缺陷 F77 列限制；原报 F50（`specialize.rs` 定向物化静默空体）引用文件不存在，其「静默产出空函数体」的说法经复核不成立（`Constructor::Opaque` 走保守路径），真实同族缺陷是方法摘要按裸名冲突，重立为 **F83** 并已修 |
| `coralc_codegen` 及后端 | 子面量解析、后端块定位、契约降级、矩阵算子 | **发现 F1–F3/F5**；四后端差分测试在位 |
| `coralc_workflow` | 回放时序、截断日志、事件预算 | **发现 F7/F8** |
| `coralc_driver` | 链接与响应文件、宿主三元组比较、`--emit` 组合、输出目录、JIT 缓存、阶段摘要、人读诊断渲染 | **发现 F65–F70**（F69 为测试 vacuous 断言）与 **F78**（源行引用无宽度上限 → 单条诊断输出与行长同量级），均已修；产物门与退出码契约在位；字面量/块定位/缓存清理见 F1–F5/F8 |
| `crates/coral`（构建工具） | 清单与缓存键、并发写入、输出路径消毒、LSP 帧、目录遍历、`audit`/`fmt`/`doc` | **发现 F12–F20**，已提交 `f559c07` |
| `runtime/coralrt_jit` | 镜像重定位与段跨度校验、算术溢出、W^X、热重载安全点与交换原子性、指令缓存一致性、死 API | **发现 F51–F56/F71/F72** |
| `runtime/coralrt_core` | `no_std` 写入循环、`EINTR`、Windows 截断、panic 边界残留指针 | **发现 F57/F58** |
| `runtime/coralrt_gpu` | 14 处 `unsafe` 块的 `SAFETY` 不变量 | **发现 F59** |
| `scripts/*` | 门限脚本可移植性、独立运行时构建、CI 阶段完整性 | **发现 F60–F63**（含新增 `scripts/lib/ns_clock.sh` 与 `ci.sh` 的 `bash -n` 门） |

## 3. 审计发现与修复

### 3.1 已提交（`ba6025c`）

| 编号 | 严重级 | 缺陷 | 位置 | 回归测试 |
|---|---|---|---|---|
| F1 | 高 | 十六进制常量以 `f16`/`f32`/`f64` 结尾时被当作浮点后缀截断（`0x1f64` → `1`），四后端一致静默错值 | `crates/coralc_codegen/src/literals.rs:233` | `hex_digits_that_spell_float_suffixes_are_literal_digits` |
| F2 | 高 | 有符号字面量量值先按 `i64` 解析，`i64::MIN` 被拒并触发 ICE | `crates/coralc_codegen/src/literals.rs:157` | `the_signed_minimum_literal_parses` |
| F3 | 高 | 未知后端块索引直接下标访问，越界即 panic 而非带诊断的 ICE | `crates/coralc_codegen/src/lower_helpers.rs:205` | 既有后端块定位测试 |
| F4 | 高 | JIT 缓存清理统计目录内任意文件并删除最旧者（含在途 `.tmp`），用户文件可被删 | `crates/coralc_driver/src/jit_cache.rs:110` | `prune_leaves_foreign_and_temporary_files_alone` |
| F5 | 中 | 损坏缓存条目读取后不删除，与模块文档承诺不符 | `crates/coralc_driver/src/jit_cache.rs:59` | `corrupt_entries_are_removed_when_read` |
| F6 | 高 | `proc` 内联不重映射 `Rvalue::DropFlag`，内联副本读调用方的 drop flag | `crates/coralc_mir/src/inline.rs:471` | 内联 drop flag 重映射测试 |
| F7 | 中 | 回放 `wall_ms` 无条件覆盖，乱序结束事件使墙钟时间倒退 | `crates/coralc_workflow/src/replay.rs:229` | `replay_wall_never_moves_backwards_on_out_of_order_finishes` |
| F8 | 高 | 回放接受未终止的截断日志并以退出码 0 报成功 | `crates/coralc_workflow/src/replay.rs:137` | `replay_rejects_malformed_or_inconsistent_logs` |

### 3.2 已提交（`f559c07`，构建工具 `crates/coral`）

| 编号 | 严重级 | 缺陷 | 位置 |
|---|---|---|---|
| F9 | 高 | 缓存键哈希 `root/Coral.toml` 而非实际清单，`--manifest-path pkg/Alt.toml` 直接失败 | `crates/coral/src/cache.rs:149` |
| F10 | 高 | 缓存键完整性：`"host"` 字面量而非 `target_lexicon::HOST`；`toolchain_id` 仅取版本首行，不同构建共用条目 | `crates/coral/src/cache.rs:153/188` |
| F11 | 严重 | 并发构建损坏缓存：工件与摘要非原子写、共用输出路径，`Poisoned` 分支 `remove_dir_all` 活条目（新增 `crates/coral/src/fsutil.rs` 原子写） | `crates/coral/src/cache.rs:112`、`pipeline.rs:96/132` |
| F12 | 严重 | 默认输出路径未消毒 `package.name`/profile/target，`"../../../tmp/pwn"` 与绝对路径写出工程外 | `crates/coral/src/manifest.rs:293/219/282/333` |
| F13 | 高 | `coral doc` 不做依赖规划、不传 `--extern`、不设 `--deny-warnings`，git 依赖不拒绝 | `crates/coral/src/main.rs:212`、`pipeline.rs:155` |
| F14 | 严重 | LSP 无界 `Content-Length` 直接 `vec![0; n]` 中止；畸形帧以退出码 2 终止整个会话 | `crates/coral/src/lsp.rs:83`、`main.rs:181` |
| F15 | 高 | 目录遍历跟随目录符号链接且无访问集，`ln -s .. src/loop` 导致溢出 | `crates/coral/src/deps.rs:307`、`fmt.rs:113` |
| F16 | 中 | `coral audit` 不转发 `--backend`/`--backend-map`，按错误后端校验元数据 | `crates/coral/src/audit.rs:187` |
| F17 | 高 | `fs::write` 原地截断源文件与锁文件，写入失败即毁文件 | `crates/coral/src/fmt.rs:92`、`deps.rs:201/44` |
| F18 | 中 | `[profile.*] opt-level` 解析并校验范围后既不存储也不传参、不进缓存键 | `crates/coral/src/manifest.rs:233`、`pipeline.rs:81` |
| F19 | 中 | 两依赖键指向同一规范化包时只有第一个得到 `--extern` | `crates/coral/src/deps.rs:136` |
| F20 | 高 | `--emit-workflow` 遇 `backend = "mixed"` 省略后端参数，静默降级 Cranelift | `crates/coral/src/pipeline.rs:83` |

### 3.3 分析器（已提交 `1a78db2`）

| 编号 | 严重级 | 缺陷 | 位置 | 回归测试 |
|---|---|---|---|---|
| F30 | 严重 | 结构类型递归无守卫，47 层嵌套结构体把 worker 栈打穿（退出码 3221225725） | `crates/coralc_typeck/src/infer.rs:21`（`TYPE_DEPTH_LIMIT = 128`，贯穿 `resolve_at:87`、`unify_at:187`、`occurs:324`、`collect_unresolved_general:369`；越界截断为 `Ty::Error` 并置粘性 `depth_breached`，上报 `body.rs:568/600/607`、`unify_or:3393`），诊断 `E-TY-026 ty.type_depth_limit` | `copy_struct_chain_of_forty_seven_is_accepted_without_overflow`、`proc_chain_past_the_depth_limit_reports_type_depth`、`resolve_truncates_chain_one_past_depth_limit` |
| F31 | 高 | 借用检查 drop 脚手架把类型深度当作栈深度，64 层嵌套元组溢出 | `crates/coralc_borrowck/src/body.rs:1156`（`ty_contains_reference` 改为显式栈迭代） | `nested_tuple_scan_accepts_depth_64_and_512`、`nested_tuple_let_is_bounded_not_overflowing` |
| F32 | 高 | 深度上限误用于不可能递归的声明：13 层非递归结构体（有限 DAG）被拒 | 同上——上限只约束"沿已实例化类型的结构性下降"，真递归仍由 occurs 检查与 `ty.proc_recursion` 拒绝；未下调既有上限、未放宽栈 | `nonrecursive_thirteen_level_type_dag_is_accepted` |
| F33 | 中 | 越界整型字面量静默回绕（`let a: i8 = 200;`、`400i8`） | `crates/coralc_typeck/src/body.rs:227/248/259/1632/2735`，`check_int_ranges` 于 `:603/622`；一元负号在 `:2735` 折叠，`-128i8` 仍合法。诊断复用 `E-TY-011`；`let x: i8 = 255 as i8;` 按规格附录（整型 `as` 取模 2^N）保持接受 | `int_literals_outside_their_type_are_diagnosed`、`representable_and_modular_int_literals_still_typecheck` |
| F34 | 中 | 折叠出的数组长度超出 `u64::MAX` 时静默通过 | `crates/coralc_typeck/src/lower.rs:178-186` → `E-TY-011`（`coralc_const` 的 `checked_*` 本已走 `ty.const_overflow`） | `array_length_fold_overflow_is_diagnosed` |

### 3.4 单态化（已提交 `1a78db2`）

| 编号 | 严重级 | 缺陷 | 位置 | 实测 |
|---|---|---|---|---|
| F35 | 严重 | 实例键只含类型实参，常量实参被丢弃：`pick::<16>()` 与 `pick::<8>()` 共用一体，标签分支两侧同值 | `crates/coralc_mono/src/lib.rs`（键构造与 `Emitted` 排序键） | `const_arguments_in_types_split_instances` |
| F36 | 高 | `enqueue`/`specialize` 无实例深度防护 | 同上，深度受限入队 + `E-TY-010` 链路径 | `deep_instantiation_chain_stays_bounded` |
| F37 | 严重 | 每实例线性扫描全 crate 定义、排序按比较重复渲染键 | 新增 `(module, name)` 签名索引与 `KeyIndex` 分桶（`Ty` 非 `Hash`，以键文本落桶仍以 `PartialEq` 定论） | 2000 定义 146 s/1.39 亿次分配 → 49 ms/3.9 万次；5000 定义 454 s → 76 ms/9.7 万次；5000 定义泛型对 10001 实例 → 323 ms/43 万次（约每实例 20 µs、19–43 次分配，随规模平坦） |
| F38 | 中 | 未解析的类型实参静默参与实例键 | `crates/coralc_mono/src/lib.rs:307` → 既有 `E-TY-001 ty.unknown_type`，该实例不发射 | `unresolved_type_argument_reports_e_ty_001` |
| F39 | 中 | 被调函数体缺失静默跳过，故障推迟到运行期 | `crates/coralc_mono/src/lib.rs:313` → 既有 `E-TY-001 ty.unknown_value` 并指名被调者（extern/方法豁免） | `missing_callee_body_names_the_callee` |

### 3.5 脚本与门限（已提交 `1a78db2`）

| 编号 | 严重级 | 缺陷 | 位置 |
|---|---|---|---|
| F60 | 高 | `bench.sh` 用 GNU 专属 `date +%s%N`，BSD/macOS 下 `date` 输出字面 `N`，`$((end - start))` 直接语法错误并被 `set -e` 杀死；空数组 `"${features[@]}"` 在 bash 3.2 `set -u` 下未绑定 | 探测式纳秒钟抽入新增 `scripts/lib/ns_clock.sh`（python3/python/perl/GNU date 四选，非全数字或整秒粒度即拒绝并报可执行提示），`bench.sh`/`jit_bench.sh`/`jit_bench_cpu.sh` 共用；数组展开改 `${arr[@]+"${arr[@]}"}`；`ci.sh:107` 新增 `bash -n` 语法门 |
| F61 | 高 | `repro.sh`、`bench.sh` 不构建独立工程 `coralrt_core`，新克隆上 `--emit=exe` 失败 | `scripts/bench.sh:53`、`scripts/repro.sh:28` |
| F62 | 高 | `ci.ps1` 缺 `coralrt_jit` 构建阶段，混合产物测试在 Windows 静默跳过；LLVM 探测目录不含 `C:\LLVM-21-md`，绿跑过度报告 | `scripts/ci.ps1:262-279`（无静态库即硬失败）、`:82-151` |
| F63 | 中 | git 依赖键的测试只断言配置键字符串未进子进程，未证明副作用 | 新增 `crates/coral/tests/cli.rs:80`（宿主依赖键 + 哨兵文件全树扫描，断言退出码 2 且哨兵不存在） |

### 3.6 元数据与标签 `crates/coralc_{metadata,tags}`（已提交 `1a78db2`）

| 编号 | 严重级 | 缺陷与修复 | 位置 / 回归测试 |
|---|---|---|---|
| F43 | 严重 | 外部模块项的元数据按入口文件渲染：属性退化为 `["#[attribute]"]`、`repr_c:false`、`abi:"C"`、参数签名退化。新增 `Sources::Single\|Map` 抽象，跨文件经 `SourceMap` 取 span 文本 | `crates/coralc_metadata/src/lib.rs:357/713`、`render.rs:715` |
| F44 | 严重 | `source_hash` 只哈希入口文件文本，改动模块内其他文件后摘要不变，陈旧元数据继续命中。改为按注册顺序对全部参与文件分帧摘要 | `crates/coralc_metadata/src/lib.rs:395`（`participating_files`） |
| F45 | 中 | 宏 `definition_hash` 取不到跨文件 span 文本，实际只哈希宏名，宏体改动不失效 | `crates/coralc_metadata/src/lib.rs:713` |
| F46 | 中 | `has_repr_c` 以子串匹配属性文本：`#[repr( C )]` 判 `false`，`#[doc = "repr(C)"]` 判 `true`。改走词法 token 结构（metadata 因此新增 `coralc_lexer` 依赖，属工作区内部边） | `crates/coralc_metadata/src/render.rs:57` |
| F47 | 中 | `push_trait_impl` 丢弃实现自身的生命周期参数，`impl<'a,'b>` 与 `impl<'a>` 生成同一条目 | `crates/coralc_metadata/src/lib.rs:770` |
| F48 | 严重 | `assert` 位于 `const`/`static` 初始化器时被静默跳过，标签断言根本不参与检查 | `coralc_tags/src/assert.rs:86` |
| F49 | 中 | 未声明标签名在字段标注、`const`/`static`/别名类型、参数与返回子句、嵌套子句等位置静默失效（这些位置无任何展开路径消费该名字）。新增 `check_clauses` 全项遍历并接入分析入口，逐位置报既有 `E-TAG-001` | `coralc_tags/src/index.rs:312`（`check_clauses`）、`:321`（`ClauseSweep`）、`analysis.rs:57`；测试 `crates/coralc_tags/tests/error_codes.rs` 中 6 项 `undefined_tag_in_*`（该 crate 15/15 绿） |

### 3.7 JIT 与核心运行时 `runtime/coralrt_{jit,core,gpu}`（已提交 `1a78db2`）

| 编号 | 严重级 | 缺陷与修复 | 位置 / 回归测试 |
|---|---|---|---|
| F51 | 严重 | 镜像重定位地址与段跨度不做边界校验，畸形 ELF 造成越界写（SIGSEGV）而非干净的缓存未命中 | `coralrt_jit/src/image.rs:382/441/480/535` |
| F52 | 严重 | 对齐与段跨度算术无溢出检查（`div_ceil * align`、巨大 `p_memsz`）可回绕为小分配 | `image.rs:226/238/317`、`mem.rs:142` |
| F53 | 严重 | `make_executable`/`seal` 取 `&self`，转换后仍可 `write`，与模块文档的 W^X 承诺矛盾（原以跳过测试掩盖）。现三者皆 `&mut self`，`CachedImage` 不暴露 `&mut`，`image.rs` 仅在 seal 前写 | `mem.rs:107/137/246`、`image.rs:734`；`runtime/` 内已无 `#[ignore]` |
| F54 | 严重 | 热重载安全点存在 TOCTOU：`enter()` 与 `commit`/`leave` 无序，可在帧仍在执行时释放被取代镜像 | `hot_reload.rs:125/182/223` |
| F55 | 高 | `apply` 不清 `pending` 且吞掉注册失败；`rollback` 既不清 `pending` 也不拒绝活动卫兵，导出交换非"全有或全无" | `hot_reload.rs:186/207/234/270` |
| F56 | 严重 | 镜像加载不校验 `format`/`architecture`/`endianness`，异构目标文件按宿主指令执行 → SIGILL | `image.rs:201` |
| F57 | 高 | `coral_write` 单次系统调用即返回、`-1`/`EINTR` 被当作已写入归零、Windows 上 `written as u32` 截断；`coral_panic` 同类 | `coralrt_core/src/sys.rs:31-57`（`deliver` 循环 + EINTR 重试 + `NoProgress` + `GetLastError`/errno）、`:74-124`（按 `u32::MAX` 分块）、`lib.rs:66-101`（错误以 `-1` 传播）；7 项测试 |
| F58 | 中 | unwind 之后线程栈绑定残留：`catch_unwind` 只止住 panic，`.data` 项内仍留悬垂栈地址。同族真实位置在 `registry.rs` 的 `unbind` 与 `loader.rs` 的 `Cleanup`，已补 unwind 后清除绑定 3 项测试 | `coralrt_jit/src/registry.rs:108-121`、`loader.rs:108-145`（审计给出的 `coralrt_core/src/corabimd.rs` 不存在） |
| F59 | 中 | GPU/JIT 侧 14 处 `unsafe` 缺 `SAFETY` 不变量注释 | `coralrt_gpu/src/{device,external,stream,vulkan/mod}.rs`、`coralrt_jit/src/{host,boot}.rs`；复核后全仓非测试代码 `unsafe {}` 280 处、`// SAFETY:` 285 条（§4.1） |
| F71 | 中 | 上一修复批在 `cache.rs` 引入 `SessionCache`/`Verdict`（含 `lib.rs` 再导出与 4 项测试）却全仓零调用方。核实确认不存在任何进程内镜像复用路径（`registry.rs:49`、`loader.rs:97` 按符号复用，`image.rs:245/265/288` 一律新建映射，`boot.rs:106` 只加载一次），驱动的复用是文件级的（`jit_cache.rs:59/90`） | 按"不留死 API"删除 155 行及其测试与再导出；`cargo test -p coralrt_jit --offline` 全绿 |
| F72 | 严重 | 全仓无指令缓存一致性屏障：JIT 写完代码即转执行，arm64 上可能取到陈旧指令（含跳板页）。新增 `flush_icache`，在两条唯一的可写→可执行转换成功后各执行一次；Windows `FlushInstructionCache`（本地 `unsafe extern "system"` 声明，避免改动根 `Cargo.toml` 的 windows-sys 特性集）、Apple `sys_icache_invalidate`、其他 unix aarch64 `__clear_cache`、非 aarch64 unix 为文档化空操作 | `coralrt_jit/src/mem.rs:465`（定义）、`:344`/`:415`（两处调用）、`trampoline.rs:79`、`image.rs:747`；测试 `every_executable_transition_runs_one_coherence_barrier`、`a_second_transition_barriers_again`、`a_transition_that_never_happens_runs_no_barrier`、`publishing_a_stub_barriers_its_page`、`loading_an_image_barriers_the_executable_region` |

### 3.8 本轮新增发现（F64–F70、F73–F83）

编号说明：F80/F81 曾出现在覆盖矩阵草稿中，对应两项未经主控复现的归因；核对后整条删除，编号**作废且不复用**，以免与本报告其余已核验条目混淆，故本表从 F79 直接跳到 F82。

| 编号 | 严重级 | 缺陷与修复 | 位置 / 回归测试 |
|---|---|---|---|
| F64 | 严重 | 按名查找对模块定义表线性扫描，且每次探测都重新归一化候选名；5000 定义 + 泛型对语料下占全流程 110 s 中的 107 s。新增 `NameIndex`（键为 `(ModuleId, Namespace)` + 每定义只归一化一次的名字），值为按插入序的 `DefId` 列表且取首个匹配，保持原"先到先得"胜出规则；`imports.rs` 的 `module_binding`/`name_candidates` 共用同一索引 | `crates/coralc_resolve/src/lib.rs:199`（`NameIndex`）、`:527`（`define` 唯一追加点）、`:266`（`find_definition`）、`:564`；实测 `stages_bench` release：`generic=true n=5000` resolve 11,854 ms → 13 ms，`n=2000` 1,927 ms → 4 ms；测试 `indexed_lookups_match_the_declaration_order_scan`、`name_lookup_scales_linearly_with_module_size`（2000→4000 定义耗时 2.3×）、`repeated_name_in_one_namespace_resolves_to_the_first_definition`、`canonically_equal_names_share_one_index_key` |
| F65 | 高 | macOS 预链接在输出目录残留 `*.coralrt_core.o`；`Command::output()` 失败时响应文件泄漏；静态库路径按输出名派生，不同输入共用同一临时名会互相覆盖。新增 `PrelinkTemp` RAII（`Drop` 清理）与每单元独立后缀 | `crates/coralc_driver/src/link.rs:54`（+`:58 Drop`）、`:155 private_lang_items`、`:229`（守卫上移到 `command.output()` 之前）、`main.rs:2355 unit_tag`；测试 `linking_leaves_no_intermediate_artifacts`（`tests/driver.rs:3951`） |
| F66 | 高 | 宿主三元组按原始字符串比较，Apple 芯片上 `--target arm64-apple-darwin` 被误判为交叉编译而拒绝；别名三元组还会作为伪目标进入代码生成。新增 `canonical_triple`（`arm64→aarch64`、`amd64→x86_64`、剥离 OS 版本后缀）与 `requested_target`（别名宿主三元组映射回宿主） | `crates/coralc_driver/src/main.rs:725/743`；测试 `an_aliased_host_triple_is_not_a_cross_compile`（`:3977`） |
| F67 | 中 | `--replay-workflow-events` 未拒绝 `--target/--locale/--tags/--release`（回放结果受被忽略旗标影响而误导）；`--jit-tier` 可脱离 `--emit=run` 使用；`--link-object` 不校验存在性，拼错路径以 ICE（退出码 3）而非 CLI 错误（2）结束 | `crates/coralc_driver/src/cli.rs:351-358`、`:225`、`:321`；测试 `replay_and_link_inputs_validate_their_flags`（`:4004`） |
| F68 | 中 | `--emit=metadata --output 新目录/x.coram` 不建父目录 → ICE（`--emit=obj` 同形） | `crates/coralc_driver/src/main.rs:395`（改 `write_bytes`，创建父目录）；测试 `emit_writers_create_the_output_directory`（`:4055`） |
| F69 | 中 | 测试有效性：Apple 芯片上两个拒绝交叉目标的测试直接 `return`，断言从未执行却计为通过，正好掩盖 F66。改为按 `foreign_triple()`/`aliased_host_triple()` 取与宿主确实不同的三元组，断言在每台机器上都生效 | `crates/coralc_driver/tests/driver.rs:48/61`（去守卫 `:1580/1969`） |
| F70 | 严重 | AST 转储为裸 `{:#?}`：每个载荷节点内嵌 `Vec<Node>`，n 项平算符链的转储规模 Θ(n²)，且逐节点 `format!("{:?}", self)` 自递归；驱动把转储哈希写进阶段摘要。实测 200 项 10,816,866 B / 6.03 s，约 1,000 项即栈溢出，5,000 项不返回 | `crates/coralc_ast/src/dump.rs`（新增预算序列化器：`MAX_DUMP_DEPTH = 64` 与解析器 `MAX_DEPTH` 对齐、折叠标记 `<collapsed`、预算经 `Formatter::precision` 传递故浅层树零额外字节；`Node` 不再 `derive(Debug)`）。实测 200 项 1,111,654 B / 164 ms；5,000 与 50,000 项均约 1.11 MB / <170 ms 且行数一致（3,749 行）；测试 `shallow_dump_matches_golden_snapshot`（与改动前逐字节相同）、`deep_chain_dump_is_bounded_and_stack_safe`、`collapse_marker_appears_exactly_at_the_depth_limit` |
| F73 | 严重 | 经由局部函数值的调用被降级为 `call extern f(...)`，闭包捕获环境被静默丢弃（后端按 `#[var]` 读实参，不崩溃但语义错误）。`Callee` 无值位、mono 与四后端皆无闭包支持，故改为响亮失败：单段路径且指向存活局部的 callee 及一切非路径 callee 统一走 `lower_indirect_call`，实参仍入各自槽位故 `1 + arg_count` 约定不变 | `coralc_mir/src/model.rs:321-336`（`Callee::indirect`）、`build.rs:1916-1934`、`verify.rs:223-231`；测试 `indirect_calls_of_function_values_fail_loudly`、`indirect_callee_marker_is_recognisable`，`lowered_calls_keep_the_parameter_slot_convention` 仍绿；`cargo test -p coralc_mir` 27 绿 |
| F74 | 严重 | `#[when]` 条件解析无深度上限：30 万个 `!` 使 `coralc --check` 原生栈溢出（违反退出码契约）。新增 `NESTING_LIMIT = 64`（与解析器上限对齐）、`TagExprParser.depth`、`TagError::DepthExceeded` → 新诊断 `cfg.depth_limit`；`parse_or`/`parse_and`/`parse_diff` 本为迭代循环，只需守 `!` 自递归与括号嵌套两处 | `coralc_hir/src/cfg.rs`（`parse_not`、`parse_atom`）；测试 `crates/coralc_hir/tests/cfg.rs::deeply_negated_when_reports_depth_limit` |
| F75 | 严重 | `build_token_trees` 的 `TreeBuilder::delimited` 递归无上限：10 万层 `((((…))))` 直接栈溢出。**该项推翻"嵌套已有预算"的旧结论**——解析器 `MAX_DEPTH = 64` 形同虚设，token 树构造先崩，且深 `TokenTree` 的 `Drop` 亦为递归 | `coralc_lexer/src/tree.rs:94`（新增 `MAX_NESTING_DEPTH = 64`、`depth`/`nesting_reported` 字段、`delimited` 拆为守深度外壳 + `delimited_group`、`skip_nested` 以迭代计数吞掉剩余配对且越限只报一次 `lex.nesting_limit`）；测试 `crates/coralc_lexer/tests/lexer.rs::deeply_nested_delimiters_report_once_and_terminate`（10 万层，1 项诊断，正常终止） |
| F76 | 待规格裁决 | F73 的修复使语料 `crates/coralc_parser/tests/corpus/examples/E-06.coral`（调用返回的闭包）从"静默错降"变为 ICE（退出码 3），而 `corpus_examples_lower_and_verify` 依赖过滤预期错误才通过。规格未定义 v1 的闭包与间接调用语义 | 见 §5；需勘误——把 ICE 降级为用户诊断（`coralc_mir` 目前无诊断通道：`build()` 返回 `Vec<Body>`，`coralc_diag` 仅为 dev-dependency），或在规格中明确 v1 拒绝闭包调用 |
| F77 | 限制 | 拼错的配置标签名（`#[when(arch_x86_4)]`）静默求值为"关闭"且无任何提示（实测退出码 0）。语法规格 §2.4/§8.10 只规定按 `TagExpr` 布尔求值，未要求名字合法性检查，且 `--cfg` 可自由注入，故本轮不改语义 | 见 §5，建议走勘误 |

| F78 | 高 | 人读诊断的源行引用无宽度上限：`render_human` 整段输出被引用源行，并按 span 长度重复脱字符，单条诊断的字节数与源行长度成正比。实测 10 万层括号语料 1 项诊断即 200,222 字节、30 万个 `!` 语料 600,468 字节；对无换行的压缩式源文件可放大到与文件同量级 | `crates/coralc_driver/src/render.rs:57-86`（`location.text` 与 `"^".repeat(caret_len)` 均未截断）；修复以光标为窗收敛片段并保留真实列号：`MAX_SNIPPET_CHARS = 120`、`MAX_CARET_CHARS = 32`、`SNIPPET_LEAD_CHARS = 30`，两端以 `…` 标记折叠；`Snippet { text, caret, caret_len }` 返回**绝对显示列**，使光标行与文本行等宽，短行也按剩余行宽收拢游程，多字节行按 `char` 边界切窗。实测 30 万字符源行语料 600,468 → **720 B**、10 万层括号语料 200,222 → **350 B**，最长渲染行 ≤135 字符（`target/render_fold_final.txt`）；测试 `short_lines_are_quoted_verbatim`、`wide_spans_cap_the_caret_run_at_the_line_width`、`long_lines_fold_around_the_caret`、`folding_stays_bounded_at_the_line_end`、`multi_byte_lines_fold_on_char_bounds`、`empty_lines_keep_one_caret_column`（`crates/coralc_driver/src/render.rs` 内 17/17 绿） |
| F79 | 严重 | `else if` 链与 `a.f.f…`/`a[i][i]…`/`****p` 链由**迭代**方式建树，不经过任何受深度守卫的解析入口（`parse_expr`/`parse_assignment`/`parse_unary`/`parse_block` 均已在进入时递减，链本身却在同一层循环内累积），于是下游每一个递归遍历都按链长吃栈：展开阶段的 `file.clone()`、`expand_expr` 下降、降级与调试转储。实测阈值：`else if` 链 n≥4000 使 `--check` 以 `3221225725` 结束，n≥8000 连 `--emit=ast` 也溢出；字段链 n≥8000 使 `--check` 溢出。修复把三类链纳入解析器既有的 `MAX_DEPTH`：`parse_if` 加 `reserve_depth` 外壳（`else if` 递归原先绕过所有守卫入口）、`parse_postfix` 加 `links` 计数并在越限时停止嵌套、`parse_place` 把 `*` 前缀由递归改为迭代收集再自内向外构造且同样计数；复用既有 `parse.recursion_limit`，消息目录与两语言包无需改动 | `crates/coralc_parser/src/parser/mod.rs`（`enter_depth` 拆出不吞 token 的 `reserve_depth` 与 `report_chain_limit`，后者在 F82 中改名 `report_depth_limit`）、`parser/expr.rs`（`parse_if` 外壳、`parse_postfix` 链计数）、`parser/stmt.rs`（`parse_place` 迭代前缀 + 链计数）；曾在 `crates/coralc_hir/src/expand.rs` 增设 `MAX_SYNTAX_DEPTH` 守卫，实测在解析器修复后已无必要，且会在 `macro.depth_limit` 之前抢占诊断（`expansion_depth_is_bounded` 断言失败），**已撤销**；复跑 `target/bisect_depth.py` 24/24 例与 `target/probe_frontend_gaps.py` 10/10 例退出码均为 0/1、无 `3221225725`，stderr 由随 n 增长收敛为恒定 14–21 KB；测试 `crates/coralc_parser/tests/grammar.rs::iteratively_built_chains_hit_the_nesting_limit`（`else if`/字段/解引用/调用四类，并断言诊断条数 ≤72）、`crates/coralc_hir/tests/expand.rs::macro_nesting_beyond_the_lowering_budget_is_reported`（宏生成嵌套由 `MAX_LOWER_DEPTH = 256` 兜住而非溢出）。**覆盖范围被 F82 推翻：同级运算符链当时仍未计入任何预算** | 

| F82 | 严重 | 同级左深运算符链（`1 + 1 + …`、`*`/`||`/`as`/`..` 各档）由循环迭代建树，**不占用任何深度预算**：AST 脊柱长度等于操作数个数，而解析器之后的每个遍历（展开 `expand_expr`、cfg 裁剪、`file.clone()`、降级、转储）都按脊柱递归。实测 `1 + …` 链 n≥5000 使 `--check` 以 `3221225725` 结束（n=4000 仍在 16 MiB 栈内以退出码 1 结束），同规模 `--emit=ast` 正常 → 溢出在展开而非解析。F79 只把 `else if`/`parse_postfix`/`parse_place` 纳入 `MAX_DEPTH`，遗漏了 `parse_or`…`parse_mul` 等十三处同级链，故本轮 F79 的「迭代建树已被覆盖」结论不成立。修复新增独立的脊柱预算 `MAX_SPINE = MAX_DEPTH * 8 = 512`：`Parser` 拆出 `nesting`（上限 64，真实嵌套）与 `spine`（上限 512，含链节）两个计数器，`chain_link` 在每个链节记账、`release_chain` 在链结束归还；`parse_or`/`parse_and`/`parse_compare`/`parse_bitor`/`parse_bitxor`/`parse_bitand`/`parse_shift`/`parse_add`/`parse_mul`/`parse_cast`、两段链式 range 循环与 `parse_postfix`/`parse_place` 全部改用同一记账，于是「任意 AST 脊柱 ≤ 512」成为解析器的后置条件，后续阶段只需守住自己的常量。诊断 `parse.recursion_limit` 文案与上限数值解耦为「syntax exceeds the depth limit of {limit}」（zh-CN 同步，条目 id 与目录字段不变） | `crates/coralc_parser/src/parser/mod.rs`（`MAX_SPINE`、`nesting`/`spine`、`chain_link`、`release_chain`、`report_depth_limit(span, limit)`）、`parser/expr.rs`（十三处链）、`parser/stmt.rs`（`parse_place` 链与 deref 前缀报告改走 `report_depth_limit`）；`share/coral/locales/{en-US,zh-CN}.json` 文案；测试 `crates/coralc_parser/tests/grammar.rs::flat_operator_chains_charge_the_spine_budget`（500 项 `+`/`*`/`||`、300 项 `as`、400 节 `.f` 链均以零诊断通过；5000 项 `+`/`*`/`||`/`as` 链均报 `parse.recursion_limit` 且诊断 ≤72 条；5000 节 `..` 链每节本已是 `parse.chained_range` 错误，由阶段预算折叠为 `diag.too_many_diagnostics`，断言两种收敛之一成立）；实测 `target/audit_probe.py::long_add_50k` 由 `3221225725` 变为退出码 1 / stderr 23,672 字节，`target/bisect_depth.py` 复跑 field/deref/call 链 n=4000…32000 全部退出码 1、stderr 恒定约 20.8–20.9 KB | 
| F83 | 严重 | 方法摘要以**裸方法名**为键：`SummaryIndex.methods` 是 `BTreeMap<String, HirId>`，`register` 用 `entry(name).or_insert(hir)`（首个声明胜出，跨 trait/impl/模块全局），而 MIR 的 `Callee::Method(String)` 也不携带接收者类型，于是标签分析在 `analysis.rs:1144` 会把 A 类型的契约用于 B 类型的同名调用，标签验证的可靠性被跨类型借用击穿。实测 `impl A { #[trusted] fn peek(&self) -> i32 with dirty }` 与 `impl B { fn peek(&self) -> i32 }` 并存时，把 `b.peek()` 传给要求 `with dirty` 的 `needs` 在修复前**不产生任何错误**（只剩 `W-TAG-002`），即 B 的返回值凭空获得 `dirty` 保证；声明顺序调换后同一键位改取 B 的无契约摘要，A 的真实保证消失→虚假拒绝。修复：`methods` 改为 `BTreeMap<String, Vec<HirId>>` 保留全部声明，`method(name)` 仅当所有候选的**契约形状**一致时才返回摘要，否则返回 `None` 使调用退化为 `fallback_call`（不转移任何标签事实）；新增 `method_declarations` 暴露候选列表；`contract_shape` 只取调用点会学到的字段（参数模式与要求、返回标签、契约条目、`trusted`），排除 `span`/`has_body`，以免 trait 声明与其逐字实现被误判为歧义 | `crates/coralc_tags/src/summary.rs`（`methods` 字段、`method`、`method_declarations`、`contract_shape`、`register` 追加而非首胜）；测试 `colliding_method_names_transfer_no_contract`、`equal_method_contracts_still_resolve`（`summary.rs` 内）与端到端 `crates/coralc_tags/tests/error_codes.rs::colliding_method_names_do_not_borrow_another_guarantee`（修复前实测诊断集为 `[tag.trusted_function (W-TAG-002)]`、无错误；修复后同一语料报 `E-TAG-003 / tag.requirement_false`）；`cargo test -p coralc_tags` 52+7+16+corpus 全绿 | 

### 3.9 前端健壮性批次复核（原报 F21–F29）

代理申报的 F21–F29 不作为独立条目保留：该批次的每一项要么在下表按缺陷描述复核为已修，要么在 §3.10 判为不可复现，要么因归因错位被重立为 F78/F79。保留描述而非编号，是为了让每一条结论都能对应到主控自己验证过的代码位置与测试。

前端健壮性批次已随代理 `a2eea41a0b766a893` 落树（该代理在 150 轮上限处终止、未留下交付说明，以下逐项由主控复核）：

| 项 | 复核结论 |
|---|---|
| 诊断总量无上限（原报 36,321 条 × 长行 = 1.4 GB stderr） | 已修：新增 `crates/coralc_diag/src/budget.rs`（`STAGE_DIAGNOSTIC_LIMIT = 64`，`DiagnosticBudget::{push, extend, finish}`，越限折叠为一条 `diag.too_many_diagnostics` 汇总），`coralc_lexer`、`coralc_parser`、`coralc_hir`（降级与展开）四个阶段全部接入；测试 `budget_caps_and_summarizes_suppressed_diagnostics`、`budget_under_the_cap_adds_no_summary`、`summary_conforms_to_catalog` | 
| HIR 降级对 `Block`/`Match`/`if` 链无深度防护（原报 9k 层 `match`、16k 层 `if` 溢出） | 已修：`crates/coralc_hir/src/hir.rs` `MAX_LOWER_DEPTH = SYNTAX_NESTING_LIMIT * 4 = 256`，`lower_item`/`lower_block`/`lower_stmt`/`lower_place`/`lower_expr` 拆为守深度外壳 + `*_inner`，越限产出占位节点并上报 `parse.recursion_limit`；缺测试，由主控补 `crates/coralc_hir/tests/expand.rs::macro_nesting_beyond_the_lowering_budget_is_reported` | 
| `else if` 链、`parse_place` | 该代理**未触碰** `parser/expr.rs`、`parser/stmt.rs`，实测仍可溢出——已重立为 F79 并由主控修复 | 
| 单条诊断携带超大文本切片（原报 116 MB） | 归因不成立：未发现把整段 span 文本写入诊断的路径；可复现的同族缺陷是人读渲染整段输出被引用源行，已立为 F78 并修复 | 
| 标签表达式解析器（`parser/tag.rs`）、`1f64` 后缀、元数据属性携带 | 探针复核：`#[when]` 条件树越限已由 F74 上报；`tag_not_*`/`tag_and_*` 语料在 2,000 与 50,000 长度均以退出码 1 终止（`E-PAR-001 / expected an item`）未见崩溃；`1f64` 后缀与元数据携带已含在 `crates/coralc_lexer`、`crates/coralc_metadata` 工作树改动及各自测试中 | 
| 主控补齐该代理遗漏 | `budget.rs` 测试模块缺 `use crate::DiagnosticArg;`（`cargo test -p coralc_diag` 编译失败）；`share/coral/locales/zh-CN.json` 缺 `diag.too_many_diagnostics`（语言包 159 条 vs 目录 160 条） |

### 3.10 复核后判定为不可复现的审计条目

| 条目 | 结论 |
|---|---|
| 重复指数子面量 `1e3e4` 按 `f64` 接受 | 词法最长匹配把 `1e3` 与标识符 `e4` 分开，程序在解析期即失败；已加测试锁定该边界（`crates/coralc_typeck/tests/literals.rs`） |
| `f16` 无后缀浮点回落为 `f32` | 不存在该规则，`Inference::finish`（`infer.rs:341-343`）把无后缀浮点归为 `f64`，`let h: f16 = 1.0;` 干净通过并已有测试 |
| 常量折叠 `checked_*` 经 `unwrap_or(wrapping_*)` 回绕 | 全仓无此写法，`coralc_const` 的 `checked_*` 直接走 `ty.const_overflow` |
| 未声明标签名"静默回落到内建 `arch`"，`#[when(x86_64 = "x86_64")]` 退出码 0 且按宿主架构选取 | 实测该写法以 `E-PAR-001 / cfg.invalid_expression` 报错并以退出码 1 终止（`=` 不在 `TagExpr` 文法内）；不存在回落为 `arch` 的代码路径——全仓无 `"arch"` 字面量，内建配置标签为 `arch_x86_64`/`arch_aarch64` 等且由三元组派生（`crates/coralc_hir/src/cfg.rs:65`）。拼错标签名静默为真的问题另立 F77 |
| 单态化"每实例重复读源码并重新解析"，146–454 s | `coralc_mono/src` 内既无 `std::fs` 也无 `SourceMap`；实测单态化阶段仅 49–323 ms。真实热点是 `coralc_resolve` 的线性查找，已重立为 F64 |
| `--emit=exe,asm` 时 `asm` 被静默忽略 | clap 层对逗号列表与重复旗标均以退出码 2 拒绝，不存在静默丢弃路径；已以测试 `emit_rejects_a_second_artifact_kind` 锁定该边界 |
| `coralc_typeck/src/const_eval.rs`、`coralc_lexer/src/mod.rs`、`coralc_diag/src/render.rs`、`SourceFile::ann`、`coralc_tags/src/{spec,specialize}.rs`、`coralrt_core/src/corabimd.rs`、`crates/coralc/tests/driver.rs` | 文件/符号不存在（`git ls-files` 与全历史核对）；对应缺陷已按真实位置重述或改列限制（见 §1 第 9 条纪律） |

## 4. 验证证据

### 4.1 静态基线（工作树复核值，统计口径：全仓 `.rs` 减去 `*/tests/**`，159 个文件，脚本 `target/audit_unsafe.py`、`target/audit_safety_gap.py`）

| 指标 | 数值 | 说明 |
|---|---|---|
| `unsafe {}` 块 / `unsafe fn` / `unsafe impl` / `unsafe extern` | 280 / 8 / 4 / 113 | `unsafe extern` 多为 FFI 声明块，不各自要求不变量注释 |
| `// SAFETY:` 注释 | 285 | 逐文件比对：缺口仅等于同文件 `unsafe fn` 个数（六个文件各差 1–2，注释写在函数体首行之前），无未注释的独立 `unsafe {}` 块 → F59 关闭 |
| `unwrap()` / `expect()` | 7 / 340 | 集中于测试夹具与已在目录内声明上限的路径；`expect` 量大来自 runtime 与后端封装 |
| `panic!` / `todo!` / `unimplemented!` / `unreachable!` | 22 | 全在测试与 ICE 构造点 |
| `transmute` / `static mut` / `get_unchecked` | 6 / 0 / 0 | `transmute` 全在测试 |
| 跨目标编译 | `aarch64-apple-darwin`、`x86_64-unknown-linux-gnu` 各 0 error / 0 warning | 静态审计弥补设备未接入；`coralrt_jit` 的 arm64 Apple 检查含 F72 改动后仍绿 |

### 4.2 性能与规模证据（release，`-- --ignored`）

| 场景 | 修复前 | 修复后 |
|---|---|---|
| 解析 `resolve` 阶段，5000 定义 + 泛型对（F64） | 11,854 ms | 13 ms |
| 同上，2000 定义 + 泛型对 | 1,927 ms | 4 ms |
| 同上，2000 定义无泛型 / 5000 定义无泛型 | 488 ms / 2,953 ms | 2 ms / 5 ms |
| `mono` 全量收集，2000 / 5000 定义（F35–F39） | 146 s / 454 s | 49 ms / 76 ms |
| `mono` 10,001 个泛型实例 | 每实例线性扫全 crate 定义、1.388 亿次分配 | 323 ms / 433,289 次分配 |
| AST 转储，200 项平算符链（F70） | 10,816,866 B / 6,030 ms | 1,111,654 B / 164 ms |
| AST 转储，5,000 / 50,000 项 | 栈溢出（≈1,000 项起）、5,000 项不返回 | 均约 1.11 MB / <170 ms，行数一致 |
| 数组重复计数常量折叠，`[u8; 1+100_000]`（F40–F42） | >20 min 不返回 | 650–676 µs |

### 4.3 对抗性探针

以当前工作树重新构建的 `target/debug/coralc.exe` 复跑 `target/audit_probe.py`（20 语料，日志 `target/probe1_final.txt`）与 `target/audit_probe2.py`（16 语料，日志 `target/probe2_final.txt`）：**36/36 全部终止于退出码 0 或 1，无一处 `3221225725`，无 GB 级 stderr**。

| 语料 | 退出码 | stderr | 首条诊断（原文） |
|---|---|---|---|
| `nested_parens_1k/10k/100k` | 1 | 374 / 376 / 378 B | `E-PAR-001: delimiter nesting exceeds the limit of 64` |
| `long_add_50k` | 1 | 23,672 B | `E-PAR-001: syntax exceeds the depth limit of 512`（F82 前该语料为 `3221225725`） |
| `add_1000/3000/10000` | 1 | 1,792 / 8,970 / 23,541 B | `E-PAR-001: syntax exceeds the depth limit of 512` |
| `nested_unary_50k` | 1 | 24,254 B | `E-PAR-001: syntax exceeds the depth limit of 64` |
| `nested_generic_2k` | 1 | 23,462 B | `E-PAR-001: syntax exceeds the depth limit of 64` |
| `nested_if_5k/50k`、`if_1000/2000/4000`、`when_nested_5k`、`when_500/2000/5000` | 1 | 均 362–370 B | `E-PAR-001: delimiter nesting exceeds the limit of 64` |
| `unterminated_block_comment_deep`、`unterminated_string`、`null_bytes` | 1 | 233–502 B | `E-PAR-001` |
| `nested_array_5k` | 1 | 372 B | `E-PAR-001` |
| `items_2000/5000`、`many_items_20k`、`deep_indent_1`、`lone_cr`、`bom` | 0 | 0 B | 合法或可忽略输入；`many_items_20k` 12.01 s（F64 修复前同族语料 110 s） |
| `long_match_2k`、`match_500/1000` | 1 | 720,951 / 141,671 / 333,223 B | `E-TY-026: type or expression nesting exceeds the limit of 128` |
| `huge_int_literal`、`intlit_huge/overflow/overflow_let` | 1 | 323–406 B | `E-TY-011: literal too large` |

`long_match_2k` 一族的数百 KB 来自诊断**条数**而非单条体量：typeck 与标签阶段尚未接入 `STAGE_DIAGNOSTIC_LIMIT`（见 §5），单条诊断的体量已由 F78 封顶。

### 4.4 仓库内测试与门

命令与环境：`RUSTFLAGS="-D warnings" bash scripts/ci.sh`（工作目录 `Coral/`，LLVM 由脚本自行探测到 `C:\LLVM-21-md`），完整日志 `target/ci_final4.log`。结论行 `CI checks passed.`，`ci_exit=0`（全绿）。

| 阶段 | 内容 |
|---|---|
| 1 | LLVM 21 found at C:\LLVM-21-md: the LLVM backend is part of every stage. |
| 2 | cargo fmt --all -- --check |
| 3 | shell script syntax |
| 4 | dependency audit (scripts/audit.sh) |
| 5 | cargo metadata --locked (workspace) |
| 6 | cargo metadata --locked (coralrt_core) |
| 7 | workspace.dependencies pins |
| 8 | cargo clippy |
| 9 | cargo clippy (backend with the llvm feature) |
| 10 | cargo clippy (GPU backend with the llvm feature) |
| 11 | cargo fmt (coralrt_core) |
| 12 | cargo clippy (coralrt_core) |
| 13 | cargo build (coralrt_core) |
| 14 | cargo build (coralrt_jit) |
| 15 | cargo test |
| 16 | cargo test (driver with the llvm feature) |
| 17 | cargo test (backend with the llvm feature) |
| 18 | cargo test (GPU backend with the llvm feature) |
| 19 | cargo test --doc |
| 20 | cargo doc |
| 21 | cargo doc (backend with the llvm feature) |
| 22 | cargo doc (GPU backend with the llvm feature) |
| 23 | cargo build |

计数：101 个测试目标、**924 项测试通过 / 0 失败 / 2 项 `#[ignore]`（性能与规模用例，按 `-- --ignored` 另跑，见 §4.2）**；4 个 clippy 阶段与 3 个 `cargo doc` 阶段合计 **0 条 warning/error**（`-D warnings` 下任何警告即失败）。

本轮审计新增或改动的测试均在该门内：`coralc_driver` render 折叠 6 项、`coralc_parser` `flat_operator_chains_charge_the_spine_budget` 与 `iteratively_built_chains_hit_the_nesting_limit`、`coralc_tags` 方法摘要 2 项 + 端到端 1 项、`coralc_ast` 预算转储 3 项、`coralc_lexer`/`coralc_hir` 嵌套上限各 1 项、`coralc_workflow` 事件预算 2 项。

本轮的两次失败记录（均为修复过程中的真实反馈，非事后修饰）：① `cargo test` 阶段 `-p coralc_driver --bin coralc` 报 `12 passed; 3 failed`——`long_lines_fold_around_the_caret`（`left: 34, right: 122`）、`wide_spans_cap_the_caret_run`（`left: 32, right: 12`）、`folding_stays_bounded_at_the_line_end`，根因是 F78 首版实现确有缺陷（短行未按行宽收拢脱字符游程、折叠后光标行可长于文本行、`caret_start - start` 可下溢），手算期望亦需重做；修实现并重整期望后该 bin 17/17 绿（日志 `target/ci_final.log`）。② `cargo doc` 阶段 `coralc_ast` 报 ``crate::dump` is both a function and a module`（`node.rs:24`、`lib.rs:6` 的内部文档链接在公共重导出的函数 `dump` 与同名私有模块之间歧义），改 `[`fn@dump`]`/`[`fn@crate::dump`]` 后通过（日志 `target/ci_final2.log`）。另有一轮 `ci_exit=101` 由误加的 `RUSTFLAGS=-C reference-linkage=include` 造成，属环境误用而非仓库缺陷，记于 §1 纪律之外，不作为发现。

可复现性与性能门槛同批复跑（日志 `target/repro_final.txt`、`target/bench_final.txt`）：

| 门 | 结果 |
|---|---|
| `bash scripts/repro.sh` | 三项 **PASS**，退出码 0——对象 `bd583cf28d0eecab`、元数据 `6a34d7c9b6a8dac9`、可执行文件 `405b14b44ab06f91`，两次独立构建逐字节一致。对象哈希与 D10 切片 7 记录的基线 `bd583cf28d0eecab` 相同（本轮未改变该语料的代码生成），元数据与可执行文件哈希较基线 `d97be47cd55be1e3`/`2e62d628ee4508d2` 变化，成因是 F43–F47 改变元数据载荷、F70/F78/F82/F83 改变阶段摘要与诊断内容；该门槛校验的是同输入两次构建一致，而非与历史哈希相同 | 
| `bash scripts/bench.sh` | 退出码 0，全表通过——LLVM/Cranelift 编译与运行行齐全（`float_mix` 0.78/0.30 s，`loop_sum` 0.27/0.28 s；运行中位数 249/143/421/179 ms），混合分层 vs 全 AOT 的中位数回退 hot_calls **7.7%**、loop_sum **3.0%**，均在 §18.4 的 10% 预算内 | 

### 4.5 端到端复跑（F74/F75 崩溃与 F78/F82 输出体量）

驱动与探针可执行文件均为当前工作树重新构建产物（`target/debug/coralc.exe`）。F74/F75 的修复结论不变，F78 修复后同一语料的输出量收敛两个数量级；语料长度取原始值（30 万个 `!`、10 万层 `(`、4,000 节链）：

| 语料 | 修复前（实测） | 修复后（实测） |
|---|---|---|
| `target/cfg_deep_probe.coral`：`#[when(` + 300,000 个 `!` + `x)]`（F74） | `thread 'coralc' has overflowed its stack`，退出码 `3221225725` | 退出码 `1`，`E-PAR-001 / cfg.depth_limit`，**720 B**，最长行 130 字符 |
| `target/cfg_paren_probe.coral`：100,000 层 `(`（F75） | `thread 'coralc' has overflowed its stack`，退出码 `3221225725` | 退出码 `1`，`E-PAR-001 / lex.nesting_limit` 恰 1 项，**350 B**，最长行 130 字符 |
| 同两语料在 F78 修复前 | 已不崩溃，但单条诊断分别为 **600,468 B** 与 **200,222 B**（几乎全是被整段引用的源行与等长脱字符行） | 见上：F78 的折叠窗口把单条诊断压到 ≤135 字符/行 |
| `target/if_chain_probe.coral`：4,000 节 `else if` | 退出码 `3221225725`（F79） | 退出码 `1`，22,208 B（诊断条数受 64 上限折叠），最长行 135 字符 |
| `target/field_chain_probe.coral` / `deref_chain_probe.coral` / `call_chain_probe.coral`：各 4,000 节 | 字段链 n≥8000 溢出（F79），其余同族 | 退出码均 `1`，7,308 / 22,595 / 14,698 B，最长行 ≤130 字符 |
| `target/when_probe.coral`：`#[when(x86_64 = "x86_64")]` | 报 `cfg.invalid_expression`（正确行为，非缺陷） | 退出码 `1`，436 B，最长行 102 字符 |

崩溃类（F74/F75/F79/F82）在两套探针与上表语料上均无 `3221225725` 复现；`target/bisect_depth.py` 复跑 field/deref/call 链 n=4000…32000 全部退出码 1、stderr 恒定约 20.8–20.9 KB（F82 修复前 n≥5000 的 `+` 链为栈溢出）。测量脚本：`target/measure_render_fold.py`（日志 `target/render_fold_final.txt`）。

## 5. 有据可查的接受限制（非缺陷）

| 限制 | 依据 |
|---|---|
| macOS 可执行文件字节可复现性未启用：`-Wl,-no_uuid` 从未由驱动传给链接器（全仓仅出现在注释与 `scripts/repro.sh:7` 的排除说明中），对应断言在 macOS 跳过 | 路线图 §7 D10 限制 ①；本轮 macOS 设备未接入，须实机确认后启用 |
| 混合产物测试在 macOS 上因静态库命名不匹配从不运行 | `crates/coralc_driver/tests/driver.rs:3836`；与 `scripts/ci.ps1` 缺 `coralrt_jit` 阶段叠加（后者本轮已补） |
| F72 的指令缓存屏障只能在宿主上以计数接缝观测"是否被调用"，arm64 上的实际失效效果需 arm64 硬件；aarch64-linux 链接未验证（本机无该 target） | `coralrt_jit/src/mem.rs:454` 计数接缝；环境支持矩阵 |
| 闭包与间接调用无 v1 语义（F73 → F76）：经函数值的调用现为 MIR 验证期 ICE（退出码 3），不再是静默错降 | 规格未定义闭包捕获的降级规则；`coralc_mir` 无诊断通道（`build()` 返回 `Vec<Body>`，`coralc_diag` 仅 dev-dependency）→ 需勘误决定"用户诊断"还是"规格明确拒绝" |
| 拼错的配置标签名（`#[when(arch_x86_4)]`）静默求值为"关闭"，无提示 | 语法 §2.4/§8.10 只规定按 `TagExpr` 布尔求值；`--cfg` 可自由注入，校验集合无法闭合 → 需勘误 |
| 词法/解析诊断不输出带颜色上下文行 | D4 决策记录 |
| 单态化无跨模块实例复用；诊断快照需逐阶段落盘 | 路线图 D10 范围 |
| `#[proc]` 与 `#[derive]` 未降低；契约系统未实现；GPU 标签检查为空操作；`async` 降级串行；`distribute=off`；`no_std` 未在产物阶段强制 | 路线图 §7 D10"已知限制"。**注意**：审计引用的 `GPU后端规格.md` 在仓库内不存在；`Coral_编译器设计.md` 处于 v1.3 冻结（仓库根与工作区根副本须逐字节一致，见 `工程规范.md` §295），故本轮不写入规范文档，改以本节 + 路线图 §7 D10 记录为权威；待 v1.4 勘误统一收录 |
| 定向物化对无法降低的构造「静默产出空函数体」（原报 F50） | 复核不成立：审计给出的 `coralc_tags/src/specialize.rs` 不存在，且现存的定向物化路径对无法降低的构造产出 `Constructor::Opaque`，标签分析据其丢弃保证而非默认为真（保守方向）；原报所指的跨声明键位冲突是另一处缺陷，已重立为 F83 |
| F83 采取保守收敛而非精确解析：同名方法只要契约形状不同，调用点就学不到任何标签事实（可能给合法程序新增 `E-TAG-003/004`） | v1 无方法表，`Callee::Method` 只携带裸名（`coralc_mir/src/build.rs:2569`），接收者类型未进入 MIR；把类型路径塞进 `Callee::Method` 需同时改四后端与 dump/verify，属 D11 范围。当前取「歧义→不转移」以保证不误授保证 |
| 组合标签（`A & B`）无规则、`mod tags` 未解析、`**` 与一元 `-` 优先级、`if`/`match` 混用、元数据是否携带条目属性（语法规范 §6） | 规格未定，走勘误流程 |
| 表达式深度目前由四个互相独立的常量约束：解析嵌套 64（`coralc_parser::MAX_DEPTH`）、解析脊柱 512（`MAX_SPINE`，F82 新增）、降级 256（`coralc_hir::MAX_LOWER_DEPTH`）、类型/表达式 128（`coralc_typeck::TYPE_DEPTH_LIMIT`）。对同级运算符链而言实际生效的是最紧的一档（128）：`1 + 1 + …` 到第 129 项即报 `E-TY-026`，尽管语法上完全合法 | 语法规范只给表达式文法、不给可接受的最大规模，编译器又必须让每个递归阶段有界（§1 第 5、7 条）。本轮不改规格，只做「崩溃→诊断」的下界收敛；建议 v1.4 勘误发布**单一**语法深度上限并把推荐改写（提取中间绑定、拆分链）写进规范，随后把四处常量收敛为该值 |
| typeck 与标签阶段的诊断**条数**仍不受 `STAGE_DIAGNOSTIC_LIMIT = 64` 约束（复跑实测 `long_match_2k` stderr 720,951 B、`match_500/1000` 141,671/333,223 B）；单条诊断的体量已由 F78 封顶（最长行 ≤135 字符） | `crates/coralc_diag/src/budget.rs` 的 `DiagnosticBudget` 只接入 lexer、parser 与 hir（降级、展开）四处；typeck/标签阶段以 `Vec<Diagnostic>` 直出，接入预算需改动其返回契约，属 D11 范围。本轮只记录实测上界（§4.3），不宣称已修 |
| HIR 转储仍是裸 `{:#?}`（`coralc_hir/src/lib.rs:16-18`，`coralc_driver/src/main.rs:939` 使用），F70 的预算序列化器尚未移植；深 `Box` 链的递归 `Drop` 亦未处理 | 同类缺陷，F79/F82 把 AST 深度封顶在真实嵌套 64、脊柱 512 之后（512 远低于 F82 实测首个溢出规模 5000 节），转储与 `Drop` 的递归深度同步受约束，故严重级下降；移植仍列为待办 |
| F79/F82 之后，`else if` 链与前缀 `*` 串超过 64 层、地点链/同级运算符链超过 512 节一律以 `parse.recursion_limit`（E-PAR-001）拒绝，即使程序本身合法 | 语法规范只规定表达式文法，未给出可接受的最大深度；编译器必须有上限才能让克隆、展开、降级、转储各递归阶段栈安全。真实嵌套取既有的 `SYNTAX_NESTING_LIMIT = 64`；同级链不是嵌套、只影响脊柱长度，故另给 `MAX_SPINE = 512` 而非同一数值，以免把「128 项求和」这类合法写法一并拒掉。建议 v1.4 勘误写入该上限并给出推荐改写（提取中间绑定） |

## 6. 结论

本轮为设备未接入条件下的静态审计加动态探针：确认缺陷 F1–F83（F80/F81 编号作废，见 §3.8；F21–F29 前端批次按复核结果重述为 §3.9 表与 F78/F79，原报 F50 的复核结论见 §5），另有 8 类审计条目经复核判为不可复现或引用失效（§3.10）。全部保留复现证据与已核对的 `file:line`。修复以「安全与正确性优先、可复现、附回归测试」为准：崩溃类（F70/F74/F75/F79/F82）以退出码与 stderr 体量测试固化，性能类（F64/F70/F35–F42）以 release 阶段计时与规模斜率测试固化，可靠性类（F73/F78/F83）以正反两侧的语义断言固化，避免只以「不崩溃」作为验收。

本轮结束时 `bash scripts/ci.sh`（`RUSTFLAGS="-D warnings"`）23 个阶段全绿，见 §4.4；对抗性探针 36 条语料与端到端崩溃复跑语料全部终止于退出码 0/1、无栈溢出、无 GB 级输出，见 §4.3/§4.5。**据此判定具备提交 review_2 的条件**，评审时需一并裁决的开放项为：F76/F77 与语法深度上限的规格勘误（§5）、`coralc_typeck`/标签阶段的诊断条数预算、HIR 转储预算序列化器移植，以及 Linux/macOS 设备接入后 §5 首三项的实机验证。
