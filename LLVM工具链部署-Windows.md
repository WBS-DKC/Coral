# Windows LLVM 工具链部署指南

- 版本：0.3.0
- 日期：2026-12-10
- 来源：应 `Coral_编译器_D7_review_2.md` 第 2 条要求撰写；0.2.0 依据 2026-12-09 与用户的环境支持讨论更新方案 C 的定位；0.3.0 记录方案 C 的实测完成（LLVM 21.1.8 `/MD` 版于 2026-12-10 构建、安装并通过全量 CI 验证），Windows 原生 LLVM 后端限制解除。
- 适用对象：需要在 Windows 主机上构建或验证 `coralc_codegen_llvm`（LLVM AOT 后端）的开发者与评审。

## 1. 背景与结论摘要

- `coralc_codegen_llvm` 通过 `llvm-sys = 211.0.0` 静态链接 LLVM 21.1.x；构建时需要 `LLVM_SYS_211_PREFIX` 指向 LLVM 21 的安装或构建目录（`工程规范.md` §5、`Coral_编译器设计.md` §11.4 与附录 D）。
- 默认构建**不**启用 `llvm` feature：此时 `coralc_codegen_llvm` 编译为桩（stub），`coralc --backend=llvm` 会给出明确的"缺少 feature"错误，其余全部功能（含 Cranelift AOT）不受影响。
- **原已知限制（D7 实测，已于 2026-12-10 解除）**：LLVM 官方 Windows 发行版使用静态 CRT（`/MT`）编译，而 Rust 工具链默认使用动态 CRT（`/MD`）。二者混用会在首次调用 LLVM C API（如 `LLVMDisposeMessage`）时触发 `ACCESS_VIOLATION`（`0xC0000005`）。`llvm-sys` 211 的构建脚本在 Windows 上显式拒绝动态链接，无法通过切换动态链接规避。**解除方式**：按方案 C 自建 `/MD` 版 LLVM 21.1.8（源码 `llvmorg-21.1.8`，安装于 `C:\LLVM-21-md`），`coralc_codegen_llvm --features llvm` 测试 9/9 通过，`scripts/ci.ps1` 全量 410 项测试、63 个测试目标、0 失败（`CI checks passed.`），与 Linux 测试机同口径。详见第 6 节实测记录。
- **当前结论**：Windows 主机可原生构建并**完整运行** LLVM 后端；默认桩模式（方案 A）仍是日常开发的最轻选项，需要 LLVM 路径时设 `LLVM_SYS_211_PREFIX=C:\LLVM-21-md` 即可。

## 2. 方案选择

| 方案 | 适用场景 | 验证状态 |
|---|---|---|
| A. 不安装 LLVM，保持默认桩 | 日常开发、评审代码走查、只需 Cranelift AOT | 已验证（最轻量） |
| B. WSL2 + Ubuntu，安装 LLVM 21 | 需要在 Windows 主机上真实验证 LLVM 后端 | 与 Linux 测试机同构（备选） |
| C. 原生 Windows 自建 `/MD` 版 LLVM 21.1.x | 坚持在原生 Windows 验证 LLVM 后端 | **已验证（2026-12-10）**：LLVM 21.1.8 已构建安装于 `C:\LLVM-21-md`，全量 CI 通过（第 6 节） |

### 方案 A：保持默认（无需任何安装）

```powershell
cargo build --workspace --locked
cargo test --workspace --all-targets --locked
bash scripts/ci.sh   # 或 powershell -File scripts/ci.ps1
```

`scripts/ci.sh`/`ci.ps1` 未探测到 LLVM 时会打印：

```text
==> LLVM 21 not found: building the backend stub and skipping the driver's llvm feature.
```

此时 `coralc --backend=llvm` 会报错并提示 `this coralc was built without the LLVM backend; rebuild with --features llvm and LLVM 21.1 installed`，属预期行为，非缺陷。

### 方案 B：WSL2 + Ubuntu（推荐用于真实验证）

1. 安装 WSL2 与 Ubuntu（24.04 LTS 或更新；本项目 Linux 测试机为 Ubuntu 26.04.1 LTS，LLVM 21.1.8）。
2. 在 WSL 内安装 LLVM 21（Debian/Ubuntu 官方脚本源）：

   ```bash
   wget https://apt.llvm.org/llvm.sh
   chmod +x llvm.sh
   sudo ./llvm.sh 21
   ```

   安装后通常位于 `/usr/lib/llvm-21`。
3. 设置环境变量（`scripts/ci.sh` 也会自动探测该路径，但显式设置更稳妥）：

   ```bash
   export LLVM_SYS_211_PREFIX=/usr/lib/llvm-21
   ```
4. 验证：

   ```bash
   "$LLVM_SYS_211_PREFIX/bin/llvm-config" --version   # 应输出 21.1.x
   cargo build -p coralc_codegen_llvm --features llvm --locked
   cargo test -p coralc_codegen_llvm --features llvm --locked
   bash scripts/ci.sh
   ```

   `scripts/ci.sh` 探测到 LLVM 后会打印 `==> LLVM 21 found at ...`，并追加后端与驱动的特性阶段（clippy、test、doc）。

### 方案 C：原生 Windows 自建 `/MD` 版 LLVM（已验证，2026-12-10）

> 结论先行：官方预编译包存在 CRT 混用问题（见第 1 节），自建 `/MD` 版本已实测规避该问题。以下为实测通过的完整步骤（第 6 节为准）。

前置工具（本项目实测版本）：

- Visual Studio 18 BuildTools（MSVC 14.52.37025；"使用 C++ 的桌面开发"工作负载 + Windows SDK 10.0.26100；**无需安装 ATL**，见下方 `LLVM_ENABLE_DIA_SDK=OFF`）
- CMake 4.4.4、Ninja 1.13.2（`DEPENDENCIES.md` 工具链表）
- Python 3.14.6（LLVM 构建脚本需要）
- Git 2.51

安装位置（为避免权限问题直接安装到盘根，不装 `C:\Program Files`）：`C:\LLVM-21-md`；源码：`D:\AgentPlayground\llvm_build\llvm-project`。

步骤：

1. 获取 LLVM 21.1.x 源码（实测使用 tag `llvmorg-21.1.8`，与 Linux 测试机 21.1.8 一致）：

   ```powershell
   git clone --branch llvmorg-21.1.8 --depth 1 https://github.com/llvm/llvm-project.git
   ```

2. 配置构建，**关键是强制运行时库为 `/MD`**（与 Rust 默认一致）；目标集覆盖 CPU AOT（X86/AArch64）与 D9 设备侧策略 A 代码生成（NVPTX/AMDGPU/SPIRV，SPIRV 在 21.1.8 已是正式目标，无需 experimental 开关）：

   ```powershell
   cmake -G Ninja -S llvm -B build `
     -DCMAKE_BUILD_TYPE=Release `
     -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL `
     -DLLVM_ENABLE_PROJECTS="" `
     -DLLVM_TARGETS_TO_BUILD="X86;AArch64;NVPTX;AMDGPU;SPIRV" `
     -DLLVM_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_EXAMPLES=OFF `
     -DLLVM_INCLUDE_BENCHMARKS=OFF -DLLVM_INCLUDE_DOCS=OFF `
     -DLLVM_ENABLE_DIA_SDK=OFF `
     -DCMAKE_INSTALL_PREFIX=C:/LLVM-21-md
   ```

   `LLVM_ENABLE_DIA_SDK=OFF` 的原因：VS BuildTools 默认不带 ATL，而 LLVM 的 DIA 支持需要 `atlbase.h`；关闭后仅禁用 PDB DIA 符号接口，`llvm-config`、静态库与 C API 不受影响（`llvm-sys` 不依赖 DIA）。

3. 构建并安装（16 核 Ninja 并行，约 1 小时；安装体积约 2.1G）：

   ```powershell
   ninja -C build install
   ```

4. 设置环境变量指向安装目录：

   ```powershell
   $env:LLVM_SYS_211_PREFIX = "C:\LLVM-21-md"
   ```

   `scripts/ci.ps1` 也会自动探测 `C:\Program Files\LLVM` 与 `C:\LLVM`；本安装位于 `C:\LLVM-21-md`，必须显式设置 `LLVM_SYS_211_PREFIX`。如需持久化，可在用户环境中设置同名变量（本项目未自动执行，按需操作）。
5. 验证：

   ```powershell
   & "$env:LLVM_SYS_211_PREFIX\bin\llvm-config.exe" --version   # 21.1.8
   & "$env:LLVM_SYS_211_PREFIX\bin\llvm-config.exe" --targets-built  # X86 AArch64 NVPTX AMDGPU SPIRV
   cargo test -p coralc_codegen_llvm --features llvm --locked
   powershell -ExecutionPolicy Bypass -File scripts/ci.ps1
   ```

   CRT 生效性可用 `dumpbin /directives <安装>\lib\LLVMSupport.lib` 抽查：应见 `/DEFAULTLIB:MSVCRT` 与 `msvcprt`，不应出现 `LIBCMT`。若测试仍在首次 LLVM 调用时崩溃（`0xC0000005`），说明 `/MD` 未真正生效，按此检查。

## 3. 版本匹配规则

- `llvm-sys` 的版本号编码 LLVM 主/次版本：`211.x.y` 对应 LLVM `21.1.x`。构建脚本会校验 `llvm-config --version`，主版本不匹配直接报错，不做静默降级（`工程规范.md` §9）。
- rustc 自带的 LLVM（当前 22.1.6，见 `开发路线图.md` §5）**不能**替代 SDK：`llvm-sys` 需要完整的 LLVM 开发文件（头文件 + 静态库 + `llvm-config`），rustc 内部捆绑的 LLVM 不对外暴露这些文件。

## 4. 常见问题

| 现象 | 原因 | 处理 |
|---|---|---|
| `LLVM_SYS_NOT_FOUND`，或构建脚本报找不到 LLVM | 未设置 `LLVM_SYS_211_PREFIX`，或路径下没有 `bin/llvm-config` | 按方案 B/C 设置环境变量；确认 `llvm-config --version` 可执行 |
| LLVM 构建中 `PDB.cpp` 报 `fatal error C1083: 无法打开包括文件: "atlbase.h"` | VS BuildTools 未安装 ATL 组件，而 LLVM 默认探测到 DIA SDK 后启用 PDB DIA 支持 | 配置加 `-DLLVM_ENABLE_DIA_SDK=OFF` 重新生成（不影响 `llvm-config`/静态库/C API），无需安装 ATL |
| 构建成功，但测试/运行在首次调用 LLVM C API 时 `ACCESS_VIOLATION`（`0xC0000005`） | Windows 官方 LLVM 静态库 `/MT` 与 Rust `/MD` CRT 混用（原已知限制，方案 C 已实测解除） | 按方案 C 自建 `/MD` 版；用 `dumpbin /directives` 确认 `.lib` 引用 `MSVCRT` 而非 `LIBCMT` |
| `llvm-sys` 报 "Dynamic linking to LLVM is not currently supported on Windows" | 尝试用 `prefer-dynamic`/`force-dynamic` 规避 CRT 问题 | 该路径在 Windows 上被 `llvm-sys` 211 显式拒绝，不可用；只能走方案 B/C |
| CI 脚本打印 "LLVM 21 not found"，但已安装 LLVM | 探测路径未覆盖实际安装位置（方案 C 默认装到 `C:\LLVM-21-md`，不在探测列表） | 显式设置 `LLVM_SYS_211_PREFIX`（探测顺序见 `scripts/ci.sh`/`ci.ps1` 开头注释） |
| PowerShell 报"禁止运行脚本"（`UnauthorizedAccess`） | 系统执行策略限制 | 以 `powershell -ExecutionPolicy Bypass -File scripts\ci.ps1` 运行，不修改系统策略 |

## 5. 与本项目其他文档的关系

- 依赖版本与许可证：`DEPENDENCIES.md`（`llvm-sys = 211.0.0`，MIT，静态链接）。
- 阶段门禁与偏差记录：`开发路线图.md` §5（LLVM 行）、§7 D7 记录（已知限制第 1 条已解除）。
- 平台优先级与本指南的定位：`环境支持矩阵.md`（v0.4.1，已与用户讨论确认）。

## 6. 实测记录（2026-12-10，方案 C）

- 源码：`D:\AgentPlayground\llvm_build\llvm-project`，tag `llvmorg-21.1.8`（版本 21.1.8）。
- 构建配置：Release + `CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL`；目标 `X86;AArch64;NVPTX;AMDGPU;SPIRV`；tests/examples/benchmarks/docs 关闭；安装 `C:\LLVM-21-md`（约 2.1G）。工具链：MSVC 14.52.37025（VS 18 BuildTools）、Windows SDK 10.0.26100、CMake 4.4.4、Ninja 1.13.2、Python 3.14.6。
- 过程问题：首次构建在 `PDB.cpp` 因缺 ATL（`atlbase.h`）失败（`LLVM_ENABLE_DIA_SDK` 探测到 DIA SDK 但 ATL 未装）；追加 `-DLLVM_ENABLE_DIA_SDK=OFF` 重新配置后构建成功，未安装额外 VS 组件。
- CRT 抽查：`dumpbin /directives C:\LLVM-21-md\lib\LLVMSupport.lib` → `/DEFAULTLIB:MSVCRT`、`msvcprt`；`LIBCMT` 计数 0。
- 运行验证：`cargo test -p coralc_codegen_llvm --features llvm` → 9/9 通过（1 单元 + 8 集成）；`scripts/ci.ps1`（显式 `LLVM_SYS_211_PREFIX=C:\LLVM-21-md`，`-ExecutionPolicy Bypass`）→ **410 项通过、63 个测试目标、0 失败**，结尾 `CI checks passed.`；驱动 LLVM 特性套件 52/52（含双后端差分 `both_backends_agree_on_program_results`）与后端特性阶段全绿。
- 与 Linux 测试机（LLVM 21.1.8）验证口径一致（410 项 / 63 目标）；Windows 桩模式基线保持 349 项可用（不设 `LLVM_SYS_211_PREFIX` 时的默认路径不变）。
