# 依赖许可证与可获取性记录

本文件记录 D0 冻结、D6/D7/D8/D9/D10 扩充的依赖集合。数据来源：

- `Cargo.lock`（提交）与 `cargo metadata --format-version 1 --locked --all-features`
- crates.io 注册表清单中的 `license` 字段（2026-12-14 更新，165 个包 = 28 个 workspace 成员 + 137 个注册表包；D9 新增 `coralc_device`、`coralc_codegen_gpu` 与 `coralrt_gpu`，无新增第三方依赖；D10 切片 1 新增 workspace 成员 `coral` 与直接依赖 `toml =0.8.22`——`Cargo.lock` 将 `toml_edit` 锁定为 0.22.26，0.22.27 与 toml 0.8.22 上游 API 不兼容；注册表包 +6：`serde_spanned`、`toml`、`toml_datetime`、`toml_edit`、`toml_write`、`winnow`；切片 3e 新增 workspace 成员 `coralc_query`——仅依赖既有 `coralc_diag`，无新增第三方依赖；切片 4a `coral` 新增内部依赖 `coralc_diag`、复用既有 `target-lexicon`；切片 4b `coral` 新增内部依赖 `coralc_span`；切片 4c `coralc`/`coral` 复用既有依赖；切片 4d `coral` 新增内部依赖 `coralc_parser` 与直接依赖 `serde_json`（注册表中已存在）；切片 5a 新增 workspace 成员 `coralc_opt`——依赖内部 `coralc_mir`/`coralc_mono`/`coralc_typeck` 与既有 `serde_json`，无新增第三方依赖；切片 5b AOT 镜像与 AOT/JIT 互调——`coralrt_jit` 增 `staticlib` crate-type（同一编译单元的额外产物，无新增依赖），`coralc_driver` 的混合链接复用既有 `coralrt_core`/`coralrt_jit` 静态库与平台系统库（MSVC advapi32/bcrypt/kernel32/ntdll/userenv/ws2_32；Unix `-ldl`/`-lpthread`/`-lm`，均为操作系统组件而非注册表包），无新增第三方依赖；切片 6 安全与供应链——`coralc_metadata` 增内部依赖 `coralc_query`（SHA-256 与 FNV-1a 内容散列改为共享实现，`coralc_metadata` 原私有 `hash` 模块删除），`coralc_driver`（`--emit=metadata` 密封元数据发射）与 `coral`（`coral audit` 供应链审计）增内部依赖 `coralc_metadata`，无新增第三方依赖——包总数 165 = 28 + 137）
- 设计冻结版本见 `Coral_编译器设计.md` 附录 D

升级依赖时按 `Coral_编译器设计.md` §D.4 执行，并同步更新本文件。

## 直接依赖（workspace）

D0 冻结集合如下；D2 新增 `unicode-normalization`（名称解析 NFC 规范化）；D6 新增 `cranelift-*`、`object`、`target-lexicon`；D7 新增 `llvm-sys`（feature `llvm` 门控）并启用 `cranelift-codegen` 的 `arm64` feature（macOS AArch64 构建路径）；D8 新增 `cranelift-jit`（进程内 JIT）、`libc`（`coralrt_jit` 的 Unix 可执行内存映射）与 `windows-sys`（同一 crate 的 Windows `VirtualAlloc`/`VirtualProtect` 绑定）；D9 新增 workspace 成员 `coralc_device`（仅标准库）、`coralc_codegen_gpu`（复用 `llvm-sys`）与 `coralrt_gpu`（动态加载 CUDA 驱动：`libc` 的 `dlopen`/`dlsym`、`windows-sys` 新增 `Win32_System_LibraryLoader`（Vulkan loader 动态加载）与 `Win32_Security`（跨家族互操作的 NT 句柄安全属性）feature，无新增第三方依赖）；D10 新增 `toml`（`coral` 构建工具的清单解析，传递依赖 `toml_edit`/`toml_datetime`/`serde_spanned`/`toml_write`/`winnow` 入锁）；`coral` 复用既有 `anyhow`/`clap`/`serde`，`tempfile` 沿用为 dev-dependency；D10 切片 3e 新增 workspace 成员 `coralc_query`（仅依赖既有 `coralc_diag`，无新增第三方依赖）；D10 切片 5a 新增 workspace 成员 `coralc_opt`（跨过程优化与 `--emit=opt-report`：依赖内部 `coralc_mir`/`coralc_mono`/`coralc_typeck` 与既有 `serde_json`；`coralc_driver` 新增内部依赖 `coralc_opt`，无新增第三方依赖）；D10 切片 5b 无新增依赖：`coralrt_jit` 增 `staticlib` crate-type（AOT 可执行文件嵌入 JIT 运行时），混合链接复用 `coralrt_core`/`coralrt_jit` 静态库与平台系统库，`coralc_driver` 运行时侧不新增依赖；D10 切片 6 无新增依赖：`coralc_metadata` 增内部依赖 `coralc_query`（内容散列共享实现），`coralc_driver` 与 `coral` 增内部依赖 `coralc_metadata`，无新增第三方依赖。

| crate | 版本 | 许可证 | 获取结果 |
| --- | --- | --- | --- |
| `anyhow` | `=1.0.98` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `clap` | `=4.5.38` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `cranelift-codegen`（feature `arm64`） | `=0.121.0` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `cranelift-frontend` | `=0.121.0` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `cranelift-jit` | `=0.121.0` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `cranelift-module` | `=0.121.0` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `cranelift-native` | `=0.121.0` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `cranelift-object` | `=0.121.0` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `libc` | `=0.2.191` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `llvm-sys` | `=211.0.0` | MIT | crates.io，已锁定（静态链接，`LLVM_SYS_211_PREFIX`） |
| `object` | `=0.37.2` | Apache-2.0 OR MIT | crates.io，已锁定 |
| `serde` | `=1.0.219` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `serde_json` | `=1.0.140` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `target-lexicon` | `=0.13.2` | Apache-2.0 WITH LLVM-exception | crates.io，已锁定 |
| `thiserror` | `=2.0.12` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `toml` | `=0.8.22` | MIT OR Apache-2.0 | crates.io，已锁定（`Cargo.lock` 固定 `toml_edit =0.22.26`；0.22.27 与 toml 0.8.22 上游 API 不兼容） |
| `tracing` | `=0.1.41` | MIT | crates.io，已锁定 |
| `tracing-subscriber` | `=0.3.19` | MIT | crates.io，已锁定 |
| `unicode-ident` | `=1.0.18` | (MIT OR Apache-2.0) AND Unicode-3.0 | crates.io，已锁定 |
| `unicode-normalization` | `=0.1.26` | (MIT OR Apache-2.0) AND Unicode-3.0 | crates.io，已锁定 |
| `windows-sys`（feature `Win32_System_Memory`/`Win32_System_SystemInformation`/`Win32_System_LibraryLoader`/`Win32_Foundation`/`Win32_Security`） | `=0.59.0` | MIT OR Apache-2.0 | crates.io，已锁定 |
| `insta`（dev） | `=1.43.1` | Apache-2.0 | crates.io，已锁定 |
| `tempfile`（dev） | `=3.20.0` | MIT OR Apache-2.0 | crates.io，已锁定 |

## Cargo.lock 第三方包（137 个，按清单 `license` 字段分组）

每项格式为 `name@version`；全部来自 crates.io。

### MIT OR Apache-2.0（68）

`allocator-api2@0.2.22`, `anstream@0.6.21`, `anstyle-parse@0.2.7`, `anstyle-query@1.1.6`, `anstyle-wincon@3.0.12`, `anstyle@1.0.15`, `anyhow@1.0.98`, `arbitrary@1.5.0`, `bitflags@2.13.2`, `bumpalo@3.20.4`, `cc@1.13.0`, `cfg-if@1.0.5`, `clap@4.5.38`, `clap_builder@4.5.38`, `clap_derive@4.5.32`, `clap_lex@0.7.7`, `colorchoice@1.0.6`, `crc32fast@1.5.6`, `errno@0.3.15`, `find-msvc-tools@0.1.17`, `flate2@1.1.11`, `getrandom@0.3.4`, `gimli@0.31.1`, `hashbrown@0.15.5`, `hashbrown@0.17.2`, `heck@0.5.0`, `is_terminal_polyfill@1.70.2`, `itoa@1.0.19`, `lazy_static@1.5.1`, `libc@0.2.191`, `log@0.4.35`, `once_cell@1.21.4`, `once_cell_polyfill@1.70.2`, `proc-macro2@1.0.107`, `quote@1.0.47`, `regex-lite@0.1.9`, `semver@1.0.28`, `serde@1.0.219`, `serde_derive@1.0.219`, `serde_json@1.0.140`, `serde_spanned@0.6.9`, `shlex@2.0.1`, `smallvec@1.16.6`, `stable_deref_trait@1.2.1`, `syn@2.0.119`, `tempfile@3.20.0`, `thiserror-impl@2.0.12`, `thiserror@2.0.12`, `thread_local@1.1.10`, `toml@0.8.22`, `toml_datetime@0.6.11`, `toml_edit@0.22.26`, `toml_write@0.1.2`, `windows-link@0.101.0`, `windows-link@0.2.1`, `windows-sys@0.101.0`, `windows-sys@0.52.0`, `windows-sys@0.59.0`, `windows-sys@0.61.2`, `windows-targets@0.52.6`, `windows_aarch64_gnullvm@0.52.6`, `windows_aarch64_msvc@0.52.6`, `windows_i686_gnu@0.52.6`, `windows_i686_gnullvm@0.52.6`, `windows_i686_msvc@0.52.6`, `windows_x86_64_gnu@0.52.6`, `windows_x86_64_gnullvm@0.52.6`, `windows_x86_64_msvc@0.52.6`

### Apache-2.0 WITH LLVM-exception（20）

`cranelift-assembler-x64-meta@0.121.2`, `cranelift-assembler-x64@0.121.2`, `cranelift-bforest@0.121.2`, `cranelift-bitset@0.121.2`, `cranelift-codegen-meta@0.121.2`, `cranelift-codegen-shared@0.121.2`, `cranelift-codegen@0.121.0`, `cranelift-control@0.121.2`, `cranelift-entity@0.121.2`, `cranelift-frontend@0.121.0`, `cranelift-isle@0.121.0`, `cranelift-jit@0.121.0`, `cranelift-module@0.121.0`, `cranelift-native@0.121.0`, `cranelift-object@0.121.0`, `cranelift-srcgen@0.121.2`, `regalloc2@0.12.2`, `target-lexicon@0.13.2`, `wasmtime-jit-icache-coherence@34.0.0`, `wasmtime-math@34.0.0`

### MIT（18）

`console@0.15.11`, `libm@0.2.16`, `llvm-sys@211.0.0`, `nu-ansi-term@0.46.0`, `overload@0.1.1`, `region@3.0.2`, `ruzstd@0.8.3`, `sharded-slab@0.1.7`, `simd-adler32@0.3.10`, `strsim@0.11.1`, `tracing-attributes@0.1.31`, `tracing-core@0.1.36`, `tracing-log@0.2.0`, `tracing-subscriber@0.3.19`, `tracing@0.1.41`, `twox-hash@2.1.5`, `valuable@0.1.1`, `winnow@0.7.15`

### Apache-2.0 OR MIT（9）

`encode_unicode@1.0.0`, `equivalent@1.0.3`, `fastrand@2.5.0`, `indexmap@2.14.2`, `object@0.36.7`, `object@0.37.2`, `pin-project-lite@0.2.19`, `rustc-hash@2.1.4`, `utf8parse@0.2.2`

### Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT（4）

`linux-raw-sys@0.12.1`, `rustix@1.1.6`, `wasip2@1.0.4+wasi-0.2.12`, `wit-bindgen@0.57.1`

### MIT/Apache-2.0（5）

`bitflags@1.3.2`, `fallible-iterator@0.3.0`, `winapi-i686-pc-windows-gnu@0.4.0`, `winapi-x86_64-pc-windows-gnu@0.4.0`, `winapi@0.3.9`

### (MIT OR Apache-2.0) AND Unicode-3.0（2）

`unicode-ident@1.0.18`, `unicode-normalization@0.1.26`

### Apache-2.0（2）

`insta@1.43.1`, `similar@2.7.0`

### Zlib（2）

`foldhash@0.1.5`, `zlib-rs@0.6.9`

### BSD-2-Clause OR MIT OR Apache-2.0（1）

`mach2@0.4.3`（`cranelift-jit` 的 Mach-O 可执行内存路径；可按 MIT/Apache-2.0 使用）

### 其他宽松许可（6）

- `adler2@2.0.1`：0BSD OR MIT OR Apache-2.0
- `ryu@1.0.23`：Apache-2.0 OR BSL-1.0
- `r-efi@5.3.0`：MIT OR Apache-2.0 OR LGPL-2.1-or-later（可按 MIT/Apache-2.0 使用）
- `miniz_oxide@0.9.1`：MIT OR Zlib OR Apache-2.0
- `memchr@2.8.4`：Unlicense OR MIT
- `tinyvec@1.13.3`：Zlib OR Apache-2.0 OR MIT（可按 Apache-2.0/MIT 使用）

无强 copyleft 实际适用项。

## 设计冻结但尚未引入的依赖

2026-12-06 逐个执行 `cargo info`，以下版本均存在：

| crate | 版本 | 许可证 |
| --- | --- | --- |
| `gimli` | `0.32.2` | MIT OR Apache-2.0 |
| `addr2line` | `0.25.1` | Apache-2.0 OR MIT |
| `salsa` | `0.23.0` | Apache-2.0 OR MIT |
| `rustc-hash` | `2.1.1` | Apache-2.0 OR MIT |
| `blake3` | `1.8.2` | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception |
| `petgraph` | `0.8.1` | MIT OR Apache-2.0 |
| `rayon` | `1.10.0` | MIT OR Apache-2.0 |
| `crossbeam-channel` | `0.5.15` | MIT OR Apache-2.0 |
| `libloading` | `0.8.6` | ISC（BSD 类宽松） |
| `memmap2` | `0.9.5` | MIT OR Apache-2.0 |
| `walkdir` | `2.5.0` | Unlicense/MIT |
| `ash` | `0.38.0` | MIT OR Apache-2.0 |
| `metal` | `0.29.0` | MIT OR Apache-2.0 |
| `cudarc` | `0.16.6` | MIT OR Apache-2.0 |
| `proptest`（dev） | `1.6.0` | MIT OR Apache-2.0 |
| `criterion`（dev） | `0.5.1` | Apache-2.0 OR MIT |
| `libfuzzer-sys`（dev） | `0.4.9` | (MIT OR Apache-2.0) AND NCSA |

许可证例外（ISC、Unlicense、NCSA、CC0、Zlib、0BSD、BSD-2-Clause）均为宽松许可，引入时在评审中登记。

## 工具链与外部 SDK

| 项 | 冻结版本 | 宿主状态（2026-12-12） | 门禁 |
| --- | --- | --- | --- |
| Rust | 1.97.0（edition 2024） | 已安装：rustc/cargo 1.97.0（Windows 与 Linux 测试机一致） | D0 已满足 |
| LLVM | 21.1.0（`llvm-sys` 211，接受 21.1.x；实测 21.1.8） | Linux 测试机：LLVM 21.1.8 于 `/usr/lib/llvm-21`，静态链接；Windows 宿主：**已部署自建 `/MD` 版 21.1.8** 于 `C:\LLVM-21-md`（方案 C，2026-12-10 实测，全量 CI 通过）；macOS 实机（Apple M5）：Homebrew `llvm@21` 21.1.8 于 `/opt/homebrew/opt/llvm@21`，静态链接（含 `libPolly.a`），2026-12-14 首次纳入 LLVM 特性阶段并全量 CI 通过 | D7 已满足（Windows LLVM 限制已解除，见 《Windows 主机 LLVM 部署指南》（本地文档，不随仓库分发） §6）；设 `LLVM_SYS_211_PREFIX` 启用；D9 设备目标 NVPTX/AMDGPU/SPIRV 已包含在 Windows 自建发行中（Linux 以系统包目标集为准；macOS Homebrew 发行含 637 个静态库，NVPTX/SPIRV 目标可用） |
| CUDA Toolkit | 13.0.1 | 已安装（`nvcc` v13.0，安装时取消 Visual Studio Integration）；主机 NVIDIA RTX 5060 Laptop、驱动 621.47、CUDA UMD 13.5 | D9 已满足：PTX 由 LLVM NVPTX 生成，`nvcc` 仅用于对照验证，不在产物路径上 |
| Vulkan | 1.4.304.0 | 运行时可用（instance 1.4.357，设备 API 1.4.303/1.4.357）；本机 3 个 Vulkan 设备端到端验证通过 | D9 已满足：SPIR-V 由自研发射器产出并以结构断言 + 驱动编译/执行验证，未引入 SDK/验证层；无 loader、loader 无 ICD 或无物理设备时按缺失语义跳过 |
| Metal SDK | macOS 15.4 SDK / Xcode 16.3（设计附录 D） | 未安装（无 macOS 宿主）；策略 B：`coralc` 生成 MSL 交平台工具链产出 AIR | 非 v1 门槛（P3）；macOS 实机到位后接入 |
| NPU/TPU SDK | 未选型 | — | 不属 v1 支持计划（`环境支持矩阵.md` §3.3）；设计已定：策略 A 共享 GPU 语法（张量子集），代码生成走策略 B（厂商工具链），不改变语言接口；选型后再冻结版本 |
| CMake | 3.31.6（设计冻结；宿主实测 4.4.4） | 已安装 4.4.4（Windows 宿主，用于 LLVM 21.1.8 方案 C 构建） | 方案 C 构建已验证；版本偏差按设计 §D.4 记录 |
| Ninja | 1.12.1（设计冻结；宿主实测 1.13.2） | 已安装 1.13.2（同上） | 同上 |
| Python | 3.14.6 | 已安装 3.14.6（LLVM 构建脚本使用） | 已满足 |

LLVM/CUDA/CMake/Ninja 缺失不阻塞 D0；按 `开发路线图.md` §5 在对应阶段门禁处理并记录偏差。CMake/Ninja 原为 D7 门禁，实际接入路径使用系统 LLVM 包，无需二者，偏差异常见 §7 D7 记录。构建/部署环境（host）与目标环境（target）的完整优先级矩阵见 `环境支持矩阵.md`（v0.5.9，已与用户讨论确认）。
