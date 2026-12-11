# Coral 编译器 D6 完整代码审计报告

- 日期：2026-12-09
- 触发：`Coral_编译器_D6_review_3.md` 第 3 项——“鉴于已经抽查出 2 个实现错误，有必要进行完整的代码审计”。
- 范围：workspace 全部 19 个 crate、独立运行时 `runtime/coralrt_core`、构建与 CI 脚本（`scripts/ci.sh`）。
- 方法：逐文件走查（核心路径 + 错误路径 + 边界条件），对照 `Coral_草案.md` 与类型系统规格逐条核验语义；每个疑点以探针程序复现，探针期望值人工推算；修复后以仓库内回归测试固化。

## 1. 审计纪律

1. 疑点必须可复现：探针程序写入 `/tmp/audit3/`，期望值先手算再运行，不以编译器自身输出为准。
2. 修复必须有对照：每个“应当拒绝”的探针配套“应当接受”的负向对照，防止修复引入过度拒绝。
3. 修复必须固化：所有确认修复均落入仓库内自动化测试（见 §4.2），不依赖临时探针。
4. 测试退出码不得被管道吞没：统一 `cmd > log 2>&1; echo $?` 形式。审计期间曾发生一次 `| grep` 掩盖 `cargo test` 失败（退出码 0 假象）的误判，已作为纪律执行。

## 2. 覆盖矩阵

| crate / 组件 | 审计内容 | 结论 |
|---|---|---|
| `coralc_span` | UTF-8 校验、BOM/CRLF/孤立 CR 归一化、字节 span 与行列换算、无效编码诊断 | 无问题 |
| `coralc_diag` | 诊断数据模型、稳定排序、NDJSON、目录校验（未知 ID/参数类型/严重级）、回退链；`diagnostics/catalog.json` 与 `share/coral/locales/{en-US,zh-CN}.json` 各 147 条、逐条同步 | 无问题 |
| `coralc_lexer` | 全部字面量/转义/嵌套注释/宏 token tree；首版不收录形式的拒绝诊断 | 无问题（D0/D1 已 Accept） |
| `coralc_ast` | 节点模型、语句/表达式/模式与规范结构 | 无问题 |
| `coralc_parser` | 优先级、`do…while`、循环标签语法、泛型/路径歧义；语料 43 例 | 无问题 |
| `coralc_metadata` | 项表构建与查询 | 无问题 |
| `coralc_resolve` | 名称解析、glob 再导出、局部导入；探针 `glob1` 通过 | 无问题（历史缺陷已修复） |
| `coralc_hir` | 降级、cfg 裁剪、`#[when]`、宏接口、`do…while` 脱糖；HIR 快照确定性 | **发现 F2/F3（见 §3），已修复**；脱糖测试 2 项固化 |
| `coralc_const` | 常量求值、数组长度、E-TY-011 | 无问题 |
| `coralc_typeck` | 双向推断、拷贝/移动分类（R1/R3/R4）、`as` 转换、`proc` 模板、`while` 条件上下文顺序 | 无新问题（`proc` 缺陷为 review_2 已修复项，回归在位） |
| `coralc_trait` | impl 一致性（E-TY-005）、对象安全（E-TY-008）、义务求解（E-TY-004） | 无新问题；数组长度不参与 trait 同一性为已记录限制（§5） |
| `coralc_mir` | 构建/验证/dump：控制流、drop 作用域与标志、闭包展平、`proc` 内联、async 骨架、`match`/`for` 降级 | **发现 F3（标签控制流），已修复**；验证器 CFG/支配/初始化检查未发现缺陷 |
| `coralc_borrowck` | 活跃性、移动状态、`Loan`/`Access` 冲突判定、部分移动、返回引用污点 | **发现 F1（可变别名漏检），已修复**；5 个接受对照 + 1 个拒绝探针 |
| `coralc_mono` | 单态化实例、泛型代入 | 无问题 |
| `coralc_tags` | 标签索引/集合运算/三值数据流/构造器/契约/`assert` 确定性；语料快照 | **发现 F6（快照期望失真），已修正** |
| `coralc_codegen` | 后端接口、目标表、ABI 布局 | 无问题 |
| `coralc_codegen_cranelift` | 标量降级、符号修饰、入口包装、常量再读、stdout、零开销抽样 | 无问题；聚合/借用形状按设计报 ICE（§5） |
| `coralc_driver` | CLI 门控、`--emit` 各模式、链接与产物清理、退出码语义 | **发现 F4/F5（裸调用不检查、对象残留），已修复** |
| `coralc_workflow` | 任务/端口模型、规范化、拓扑执行 | 无问题（D0 已 Accept） |
| `runtime/coralrt_core` | `no_std` 静态库、CRT 入口、`coral_write`、panic 边界；CI 独立阶段 | 无问题 |
| `scripts/ci.sh` | fmt → clippy `-D warnings` → 运行时阶段 → test → doc-test → doc → build 全链 | 无问题（本轮结束全绿） |

## 3. 审计发现与修复

### F1 借用检查：两个 `&mut` 可变别名未被拒绝（实现缺陷，确认后修复）

- 复现（`/tmp/audit3/borbalias.coral`）：
  ```coral
  fn main() {
      let mut x = 1;
      let p = &mut x;
      let q = &mut x;
      *q = 3;
      *p = 2;
  }
  ```
  修复前：接受（违反可变别名规则）。修复后：`E-TY-020 ty.borrow_conflict`，退出码 1。
- 根因：冲突判定以“借用载体（carrier）在该访问点活跃”为条件，而经由 `Deref` 投影的访问把载体自身的读写也当成了对目标的冲突访问；同时写穿 `*p` 未将指针局部视为“读”，使载体的活跃性判断失真。
- 修复（`crates/coralc_borrowck/src/body.rs`）：
  - 新增引用目标解析 `collect_ref_targets`（`:365`）/ `resolve_place`（`:392`），`Loan` 归属到被引用地点而非引用局部；
  - `Access` 增加 `via`（访问经由的引用局部），**经由贷款自身载体的访问与该贷款不冲突**；
  - 活跃性计算中，写穿 `*p` 视为对 `p` 的使用（读），保持载体活跃性正确。
- 对照探针（均接受）：`bw1` 经载体读写；`bw2` 不相交字段双 `&mut`；`bw3` 顺序借用；`bw4`/`bw5` 借后释放再借。
- 回归固化：`second_mutable_borrow_is_a_conflict`、`disjoint_field_borrows_are_clean`、`accesses_through_the_loan_carrier_are_clean`（`crates/coralc_borrowck/tests/pipeline.rs`）。

### F2 `do…while` 中 `continue` 跳过条件求值（实现缺陷，导致死循环，确认后修复）

- 复现（`dowhile1.coral`）：`do { i = i + 1; continue; } while i < 3;` 期望 3，修复前无限循环（10s 超时，退出 124）。
- 根因：脱糖为 `loop { body; if !cond { break; } }` 后，`continue` 直接回到 `loop` 头部，跳过尾部的 `if !cond` 检查。
- 修复设计（`crates/coralc_hir/src/hir.rs`）：保持 `loop { body; if !cond { break; } }` 形状（条件在 body 词法作用域内求值，符合草案 §语法），在降级期把**解析到本循环的每个 `continue`** 改写为 `{ if !cond { break; } continue; }`：
  - `lower_do_while`（`:1011`）在 body 降级完成后执行改写；`lower_continue_check`（`:1344`）按 `continue` 出现位置**重新降级**条件表达式（新 HIR 节点、逐站点作用域），副作用语义与 C 一致（每次 `continue` 求值一次条件）；
  - 目标解析 `continue_targets_do_while`（`:1681`）：无标签 `continue` 仅在无中间循环时命中本循环；带标签时要求本循环同名且无同名遮蔽；
  - 改写逐节点覆盖全部 `HirExprKind`/`HirStmtKind` 组合，不进入闭包体（`continue` 不跨闭包边界）。
- 已知保守边界（已记录）：若 `continue` 在文本上先于条件所用的 `let` 声明，则该站点条件按未声明报 `E-TY-001`（逐站点作用域的直接推论，与 C 的“未初始化读”边界对应）。
- 探针：`dowhile1=3`、`dw2=3`、`dw3=2`、`dw4=12`、`dw5=42`（标签），全部与手算一致；E-26 语料 `--check` 退出 0（条件中的 `quit` 在 body 作用域可见）。
- 回归固化：HIR 测试 `desugars_do_while_into_loop_with_trailing_check`、`rewrites_do_while_continue_into_condition_check`；端到端 `emit_exe_runs_do_while_continue`（退出码 3）。

### F3 标签化 `break`/`continue` 未按标签匹配（实现缺陷，静默命中错误循环，确认后修复）

- 复现（`lb1.coral` 等）：`continue 'outer` 落在最内层循环，期望 42 的程序行为错误。
- 根因：MIR 降级遇 `break`/`continue` 恒取最内层 `LoopInfo`，完全忽略标签。
- 修复（`crates/coralc_mir/src/build.rs`）：`LoopInfo` 增加 `label` 字段（`:169`），新增 `loop_index`（`:1552`）——无标签取最内层；带标签从内向外找同名循环（`rposition`），未命中则该分支不可达（`Unreachable`，由类型检查报未定义标签）。`break`/`continue` 均先按标签定位，再按该循环深度发射 drop 并跳转。
- 探针：`lb1=42`、`lb2=23`、`lb3=6`，与手算一致。
- 回归固化：端到端 `emit_exe_targets_labeled_loops`（`continue 'outer`=42、`break 'outer`=23）。

### F4 裸调用 `coralc file.coral` 不执行任何检查（CLI 门控缺陷，确认后修复）

- 复现：带类型错误的文件 `coralc file.coral` 修复前退出 0（“像检查过了”）。
- 修复（`crates/coralc_driver/src/main.rs:176`）：`check_only = cli.check || cli.emit.is_none()`，前置检查（parse→resolve→typeck→MIR→borrowck→验证）按 `check_only` 触发；`--emit=tokens` 仍是唯一的“仅词法”模式。
- 探针：`bare.coral` 退出 1（E-TY-002）、合法文件退出 0、`--emit=tokens` 不改变行为、缺失文件退出 2。
- 回归固化：`bare_invocation_runs_the_front_end_checks`（`crates/coralc_driver/tests/driver.rs`）。

### F5 `--emit=exe` 链接成功后遗留中间对象文件（产物清理缺陷，确认后修复）

- 修复（`crates/coralc_driver/src/main.rs:541`）：链接成功后删除 `.obj`，仅在链接失败时保留以便诊断。
- 验证：`MyTest2` 目录重建后无 `.obj` 残留；`emit_exe_runs_do_while_continue` 断言链接后对象文件不存在。

### F6 标签语料快照期望失真（测试基线缺陷，已修正）

- E-22 语料：按规范应被类型检查拦截（E-TY-013 设备堆/`dyn`/`async` + E-TY-021 `proc` 递归），快照记为 “rejected before the tag stage”——核对示例内联注释与规范后维持该期望。
- E-26 语料：修复 F2 过程中快照一度记录为被拒（`E-TY-001`），为当时脱糖缺陷的失真记录；最终脱糖修复后恢复 `(no diagnostics)` 并重新生成。
- HIR 黄金快照：重新生成以匹配最终 `do…while` 脱糖形状，并清理滞留的 `.snap.new`。

## 4. 验证证据

### 4.1 探针（2026-12-09 复跑，期望值人工推算）

| 探针 | 语义 | 期望 | 实测 |
|---|---|---|---|
| `dowhile1` | `continue` 后再求值条件 | 3 | 3 |
| `dw2` | 纯 `do…while` | 3 | 3 |
| `dw3` | body 内 `break` | 2 | 2 |
| `dw4` | `continue` + 累加 | 12 | 12 |
| `dw5` | 标签化 `do…while` + `continue` | 42 | 42 |
| `lb1` | `continue 'outer`（while） | 42 | 42 |
| `lb2` | `break 'outer`（while） | 23 | 23 |
| `lb3` | `for` + 标签化 `continue`/`break` | 6 | 6 |
| `borbalias` | 双 `&mut` 别名 | 拒绝 `E-TY-020` | 拒绝 |
| `bw1`–`bw5` | 合法借用对照 | 接受 | 接受 |
| E-26 语料 | 条件引用 body 局部 `quit` | `--check` 0 | 0 |
| `bare` / `good1` / 缺失文件 | 裸调用门控 | 1 / 0 / 2 | 1 / 0 / 2 |
| `MyTest2` | 标签契约样例 `--emit exe` + 运行 | 0（仅 W-TAG-001 警告） | 0 |
| `MyTest` | 同族样例 `--check` | 0 | 0 |

### 4.2 仓库内测试

- `cargo test --workspace`：**338 项通过，57 个测试目标，退出码 0**。
- 本轮新增回归：borrowck 3 项、驱动端到端 3 项（裸调用门控、`do…while continue`、标签循环）、HIR 脱糖 2 项（替换原 1 项）。
- 快照：HIR 黄金快照、标签语料快照重新生成；typeck/MIR 快照未受影响（全绿）。
- 诊断目录一致性：`catalog.json` 147 条 = `en-US` 147 条 = `zh-CN` 147 条。

### 4.3 端到端与产物

- `coralc MyTest2/test.coral --emit exe -o test.exe` → 运行退出码 0，无 `.obj` 残留。
- `bash scripts/ci.sh`：全绿（fmt、workspace clippy `-D warnings`、运行时 fmt/clippy/build、test、doc-test、doc、build）。

## 5. 有据可查的接受限制（非缺陷）

| 限制 | 依据 |
|---|---|
| 方法调用与宏在 MIR 保持不透明（`Ty::Error`/`Nop` 占位），格式化宏仅字面量形态降级 | 路线图 §7 D6 记录“已知限制”；D3/D4 记录 |
| 聚合值、取地址/借用、drop 胶水、分配器、`String`/`Vec` 在代码生成侧未接入，相关形状报 `CodegenError`（ICE，退出码 3），驱动测试固定该行为 | 路线图 §7 D6“已知限制”；最小运行时能力清单 |
| 数组长度不参与 trait 实现的同一性：`impl M for [i32; 2]` 与 `impl M for [i32; 3]` 判为冲突（E-TY-005） | `crates/coralc_trait/src/lib.rs` 注释；D8 计划（`TypeShape::Array` 缺长度） |
| `#[when(...)]` 为项级条件编译（cfg 语义）：以值标签作 `#[when]` 条件会将项裁掉，引用处报 `E-TY-001` | D2/D5 设计记录（探针 `when1`） |
| `continue` 先于条件所用 `let` 声明的 `do…while` 站点按未声明拒绝（保守边界） | 本报告 F2 设计说明 |
| JIT/GPU、跨平台链接、优化管线未实现 | 路线图 §7 D6“已知限制”；D7–D10 范围 |

## 6. 结论

- review_3 指出的 2 处抽查错误（`build.rs` 风格问题、`MyTest2` 被拦截样例）已分别修复；本报告补充的完整走查又确认并修复 **4 处实现缺陷**（F1 可变别名漏检、F2 `do…while continue` 死循环、F3 标签控制流错配、F4 裸调用零检查）与 2 处测试基线缺陷（F5 产物清理、F6 快照失真），全部以仓库内回归测试固化。
- 未发现遗留的高风险正确性问题；其余差异均为已文档化的阶段边界（§5），且每项有规格或路线图出处。
- 审计后全量测试 338 项、CI 全绿、端到端样例（MyTest/MyTest2）通过，具备提交 review_4 的条件。
