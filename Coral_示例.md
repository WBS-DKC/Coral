# Coral 示例程序集

- 版本：1.3
- 日期：2026-12-10
- 状态：T10 产出 v1.1（同步规范 v1.1；T10 review_1 为 Rust Reference 对照修订）；T8 产出 v0.3 经 `Coral_示例_review_3.md` **Accept**；v1.3（2026-12-10 勘误，同步草案 v1.3）新增 E-37–E-40：工作组共享内存与屏障、内存空间类型负例、家族限定内核与内联汇编/显式设备、NPU/TPU 共享语法预览；v1.2（2026-12-09 勘误，同步草案 v1.2）重写 E-16 条件编译示例，改为按目标能力标签（`target_has_fp8`）选择，不再用配置标签做后端选择
- 依据：`Coral_草案.md` v1.3；`Coral_语法.md` v1.2；`Coral_类型系统规格.md` v1.2；`Coral_标签系统规格.md` v1.1；`Coral_后续功能.md` v1.2；`Coral_编译器设计.md` v1.3
- 修订记录：v1.3 新增 E-37（执行模型：共享内存/屏障/索引内建）、E-38（内存空间类型负例：E-TY-021/E-TY-022）、E-39（家族限定内核、设备侧 `asm!`、显式设备选择）、E-40（NPU/TPU 共享语法设计预览）；编号按追加规则顺延，不改动既有编号；覆盖矩阵与依据版本同步。v1.2 重写 E-16（原"按 `gpu_cuda` 配置标签选择后端模块"示例按用户裁定废弃——设备家族标签只是部署事实，不构成后端选择，见草案 v1.2 §8.8/§10.5），改为 `target_has_fp8` 目标能力示例；同步依据版本。v1.1 按 T10 review_1（Rust Reference 对照）新增 E-35（声明宏元变量/重复/卫生）与 E-36（临时作用域与生命周期延长）；同步草案/语法/类型规格/编译器设计 v1.1；§14.5 更新版本基线。v1.0 新增 E-34（数值转换、求值顺序、静态初始化与启动/终止）与 N-20/N-21；覆盖矩阵补 T10 语义。v0.3 将契约负向后置保证子句关键字统一为 `break`——与循环控制共用同一关键字，按出现位置区分；同步草案、语法、标签规格、类型规格、后续功能、审校报告与进度文档；新增 §14 全文档同步自查。v0.2 为每个示例补充预期输出或预期结果；E-05 增加省略参数/返回类型的 `proc` 实例；负例统一注明无运行输出。
- 目的：用一组可对照规范的示例覆盖 Coral 的目标场景——高性能计算、AI 训练/推理、游戏引擎与电子游戏开发——并演示所有权、标签、GPU 异构计算与 AOT/JIT 分层编译的核心设计。

---

## 1. 使用说明

### 1.1 示例等级与约定

| 标记 | 含义 |
|---|---|
| **完整程序** | 除标准库/预声明 API 外，示例内给出了全部使用的类型与函数定义；可作为一个编译单元阅读 |
| **可编译片段** | 依赖示例外部上下文（如 `World`、宿主集成）的片段；语法仍须合法 |
| **负例** | 预期编译失败的代码；注释标出预期诊断码 |

- `/* … */` 与行内 `…` 只表示"实现与要点无关"，不是 Coral 语法的一部分。
- 每个示例均给出 **预期输出** 或 **预期结果**：带 `main` 的完整程序给出标准输出（逐行列出）；库函数/内核片段给出代表性调用的结果或输出语义；负例给出编译诊断，**无运行输出**。
- 浮点输出按标准库默认显示；示例若只要求数值正确，会同时给出数学值或"约"值。
- 所有示例以 v1 规范为准，**不演示** `Coral_后续功能.md` 中的延期项（过程宏、泛型标签多态、元素级标签跟踪、`async` 块等）。
- 标签示例中，`ascending`、`descending`、`sorted`、`dirty` 为 **prelude 内置标签**，用户代码直接使用、不得重新声明（重定义报 E-TAG-001）；`aligned`、`pinned` 是用户自定义标签。
- 错误码：`E-TY-*` 见类型规格 §11.1，`E-TAG-*` 见标签规格 §7.4；语法错误以 `Coral_语法.md` 为准。

### 1.2 标签与编译分层的速查

| 特性 | 写法 | 语义要点 |
|---|---|---|
| 内置保证原子 | `ascending`、`descending` | `fragile infectious`：写入失效；深拷贝/移动保留 |
| 内置复合标签 | `sorted = ascending \| descending` | 修饰与成员一致；由原子状态与契约事实 `H` 推出 |
| 内置污点原子 | `dirty` | 二值 may：深拷贝、传参、返回、容器构造与写入传播 |
| 用户稳定标签 | `tag aligned;` | 写入不失效；非传染（深拷贝后为 `?`） |
| 标签检查 | `v#sorted;` | 纯编译期检查；值类别同操作数 |
| 编译期断言 | `assert N % 2 == 0;` | 必须编译期可求值；失败 E-TAG-014 |
| 运行期断言 | `assert!(cond);` | 普通宏；可失败于运行期 |
| 分层编译 | `#[aot]`、`#[jit]`、`#[auto]` | 仅影响代码生成时机，不改变语义 |
| 热重载 | `#[jit] #[hot_reload] mod m { … }` | 模块分配来自热重载 arena；接口宜暴露句柄 |

---

## 2. 所有权、借用与生命周期

### E-01 深拷贝、移动与部分移动（完整程序）

展示：`=` 对位置执行深拷贝（要求 `Copy`/`Clone`），`<-` 显式移动；结构体字段可部分移动；移动后原位置失效。

```coral
#[derive(Clone)]
struct Frame {
    pixels: Vec<u8>,
    timestamp: u64,
}

fn main() {
    let f1 = Frame { pixels: vec![0u8; 4], timestamp: 0 }; // 临时值接管
    let f2 = f1;              // 深拷贝（Clone）：整帧复制，f1 仍可用
    let f3 <- f2;             // 移动：零拷贝转交，f2 此后失效
    // println!("{}", f2.timestamp);   // 借用检查错误：f2 已被移动

    let px <- f3.pixels;      // 部分移动：f3.pixels 被移出
    println!("{} {}", f1.timestamp, px.len());
}
```

**预期输出**：
```
0 4
```

- 依据：草案 §4.1（R1–R7）；类型规格 §3.4。
- 注意：`f3` 部分移动后不得再整体使用；`f1` 因深拷贝保持有效。

### E-02 借用与生命周期（完整程序）

展示：Rust 式借用规则与生命周期省略——单输入引用时输出取该生命周期；多输入时必须显式标注。

```coral
fn longest<'a>(x: &'a str, y: &'a str) -> &'a str {
    if x.len() >= y.len() { x } else { y }
}

fn first(x: &str) -> &str { x }   // 省略规则补全为 fn first<'a>(x: &'a str) -> &'a str

fn main() {
    let a = String::from("reef");
    let b = String::from("coral");
    let l = longest(&a, &b);
    println!("{} {}", l, first(&a));
}
```

**预期输出**：`coral reef`。

借用冲突负例（片段）：

```coral
fn conflict(v: &mut Vec<i32>) -> &i32 {
    let r = &v[0];
    v.push(1);        // E-TY-020：共享借用 r 存活期间不能可变借用 v
    r
}
```

**预期诊断**：E-TY-020；无运行输出。

- 依据：草案 §4.2、§4.3；类型规格 §3.5、§6.5、§12.7。

### E-03 共享所有权：`Rc`（完整程序）

展示：需要共享时显式使用引用计数；`Rc` 的 `clone` 增加计数，不复制底层数据；最后一个强引用析构时释放。

```coral
use std::rc::Rc;

struct Mesh {
    vertices: Vec<[f32; 3]>,
}

fn main() {
    let mesh = Rc::new(Mesh { vertices: Vec::new() });
    let a = Rc::clone(&mesh);
    let b = Rc::clone(&mesh);
    // mesh、a、b 为三个强引用；最后一个离开作用域时释放 Mesh
    println!("{}", mesh.vertices.len());
    let _ = (mesh, a, b);
}
```

**预期输出**：`0`。

- 依据：草案 §4.5、§4.6。
- 跨线程共享使用 `Arc<T>`（要求 `T: Send + Sync`，按操作而定），不在本例展开。

---

## 3. trait、泛型与 `proc`

### E-04 trait、单态化与 `dyn`（完整程序）

展示：trait 是一等接口；泛型 `S: Area` 通过单态化实现零成本；`dyn Area` 走 vtable；二者调用语法一致。

```coral
trait Area {
    fn area(&self) -> f64;
}

struct Circle { r: f64 }
struct Rect { w: f64, h: f64 }

impl Area for Circle {
    fn area(&self) -> f64 {
        std::f64::consts::PI * self.r ** 2.0
    }
}

impl Area for Rect {
    fn area(&self) -> f64 {
        self.w * self.h
    }
}

fn total<S: Area>(items: &[S]) -> f64 {
    let mut sum = 0.0;
    for item in items {
        sum += item.area();
    }
    sum
}

fn total_dyn(items: &[Box<dyn Area>]) -> f64 {
    let mut sum = 0.0;
    for item in items {
        sum += item.area();
    }
    sum
}

fn main() {
    let shapes = [Circle { r: 1.0 }, Circle { r: 2.0 }];
    println!("{}", total(&shapes));      // 单态化：S = Circle

    let mixed: Vec<Box<dyn Area>> = vec![
        Box::new(Circle { r: 1.0 }),
        Box::new(Rect { w: 2.0, h: 3.0 }),
    ];
    println!("{}", total_dyn(&mixed));
}
```

**预期输出**（两行浮点值）：
```
15.707963267948966
9.141592653589793
```
即 `5π` 与 `π + 6`；若标准库采用不同浮点显示格式，数值仍应分别等于这两个数学值。

- 依据：草案 §3.4、§5.3；类型规格 §4。
- 单态化的代码体积代价见草案 §16.1；需要运行时多态时显式选择 `Box<dyn Trait>`。

### E-05 `proc`：保证内联、禁止递归（完整程序）

展示：`proc` 不生成独立符号、不可取函数指针；用于数学内核与设备端辅助函数。

```coral
proc lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

proc clamp01(x: f32) -> f32 {
    if x < 0.0 { 0.0 } else if x > 1.0 { 1.0 } else { x }
}

proc square(x) {                  // 参数与返回类型均省略
    x * x
}

proc mix(a, b, t) {               // 参数与返回类型均省略
    a + (b - a) * t
}

fn blend(lo: f32, hi: f32, t: f32) -> f32 {
    lerp(clamp01(lo), clamp01(hi), clamp01(t))
}

fn main() {
    println!("{}", blend(0.5, 2.0, 0.25));      // 0.625
    let i = square(7);                          // 调用点实例化：i32 → i32
    let f = mix(0.0f32, 10.0f32, 0.25);         // 调用点实例化：f32 → f32
    let g = square(2.5f64);                     // 另一实例：f64 → f64
    println!("{} {}", i, f);                    // 49 2.5
    println!("{}", g);                          // 6.25
}
```

**预期输出**：
```
0.625
49 2.5
6.25
```

- 依据：草案 §5.2；类型规格 §6.6。
- `square`/`mix` 展示了省略标注的 `proc`：每个调用点按实参推断并独立内联实例化；`square(7)` 中整数字面量按默认化取 `i32`，`square(2.5f64)` 生成独立的 `f64` 实例。
- 若某调用点无法唯一确定参数或返回类型，报 E-TY-012 并要求补充标注。
- 跨包使用时包须随接口摘要发布其函数体（MIR）。

### E-06 闭包与迭代器（完整程序）

展示：闭包捕获默认借用；`move` 按所有权捕获；迭代器链式调用配合单态化。

```coral
fn squares(n: usize) -> Vec<usize> {
    (0..n).map(|x| x * x).collect()
}

fn adder(n: i32) -> impl Fn(i32) -> i32 {
    move |x| x + n
}

fn main() {
    let sq = squares(8);
    let add10 = adder(10);
    let v: Vec<i32> = sq.iter().map(|x| add10(*x as i32)).collect();
    println!("{} {}", v[0], v[7]);
}
```

**预期输出**：`10 59`（`0²…7²` 分别加 10 后的首尾元素）。

- 依据：草案 §5.3；语法 §6.2。
- 首版无 `async` 块与 `async` trait 方法；异步规则见类型规格 §3.7。

---

## 4. 数值、复数与低精度

### E-07 复数字面量与 `**`（完整程序）

展示：`j` 虚部后缀构成复数字面量；`**` 为幂运算（右结合、优先于一元负号）；组件类型默认 `f64`。

```coral
use std::math::Complex;

fn unit_imag() -> Complex<f64> {
    2j                    // 实部 0；上下文确定组件为 f64
}

fn main() {
    let z = 1.5 - 2.5j;   // Complex<f64>：复数字面量
    let u = unit_imag();
    let w = z * z;        // 同格式乘法 → -4.0 - 7.5j
    let s = z + u;        // 同格式加法 → 1.5 - 0.5j
    let p = 2.0f64 ** 3.0; // 8.0；** 右结合
    println!("{}", p);
    let _ = (w, s);
}
```

**预期输出**：`8`（`p` 的值，即 `8.0`）；`w`、`s` 的数学结果见代码注释。

负例（片段）：

```coral
// let bad = 2u8j;        // E-TY-004：Complex<u8> 不满足 std::math 约束（首版仅 f32/f64）
// let clash = 1.0f32 + 2.0f64j;  // E-TY-016：组件后缀不一致
```

**预期诊断**：E-TY-004、E-TY-016；无运行输出。

- 依据：草案 §2.4、§6.2、§13.1；类型规格 §3.2、§12.8。

### E-08 低精度量化与 `#[require_native]`（完整程序）

展示：`Float<F>` 的格式由描述符唯一确定；不同格式算术须显式转换；`#[require_native]` 在目标缺少原生支持时编译报错。

```coral
use core::float::{Float, f8e4m3, f4e2m1, BlockFloat};

type MxBlock = BlockFloat<f4e2m1, 32>;   // 每 32 个元素共享一个 E8M0 缩放因子

fn quantize(w: &[f32]) -> Vec<Float<f8e4m3>> {
    w.iter().map(|x| *x as Float<f8e4m3>).collect()
}

#[require_native]
fn add_fp8(a: Float<f8e4m3>, b: Float<f8e4m3>) -> Float<f8e4m3> {
    a + b
}

#[when(target_has_fp8)]
fn fp8_assert() {
    assert core::float::is_native::<f8e4m3>();
}

fn main() {
    let w = [0.5f32, 1.0, -1.5];
    let q = quantize(&w);
    println!("{}", q.len());
}
```

**预期输出**：`3`。若目标不具备 FP8 原生支持，`add_fp8` 的定义处报 E-TY-017（即使未被调用）；`quantize` 本身允许软件模拟。

- 依据：草案 §13.1；类型规格 §8.2、§12.8。
- `BlockFloat`/`MxBlock` 用于 MX 块格式；MX 整型块不属于首版核心（后续功能）。

### E-09 SIMD（完整程序）

展示：`Simd<T, N>` 的逐元素运算；编译器自动向量化，`#[vectorize]` 提供提示。

```coral
use std::simd::Simd;

fn splat_scale(x: Simd<f32, 8>, k: f32) -> Simd<f32, 8> {
    x * Simd::<f32, 8>::splat(k)
}
```

**预期结果**：`splat_scale(Simd::<f32, 8>::splat(1.0), 2.0)` 的 8 个 lane 均为 `2.0`；函数无 stdout。

- 依据：草案 §13.2。
- 显式 SIMD 与标量数组的互转由标准库提供；自动向量化默认开启。

---

## 5. 编译期标签系统

### E-10 `sorted` 契约与二分查找（完整程序）

展示：参数需求 `with sorted` 由调用方证明；常量序列可推断 `ascending`；`sort` 的 `ensures` 建立 `ascending`；`fragile` 使 `swap` 后标签失效。

```coral
fn binary_search<T: Ord>(arr: &[T] with sorted, key: &T) -> Option<usize> {
    let mut lo = 0usize;
    let mut hi = arr.len();
    loop {
        if lo >= hi {
            break None;                 // break 带值：作为 loop 表达式的结果
        }
        let mid = lo + (hi - lo) / 2;
        if arr[mid] < *key {
            lo = mid + 1;
        } else if arr[mid] > *key {
            hi = mid;
        } else {
            break Some(mid);
        }
    }
}

fn main() {
    let v = vec![1, 3, 5, 7, 9];        // 常量元素 → ascending（进而 sorted）
    assert_eq!(binary_search(&v, &5), Some(2));

    let mut w = vec![4, 2, 3, 1];
    w.sort();                            // std 契约：ensures w: ascending
    assert_eq!(binary_search(&w, &3), Some(2));

    let mut u = vec![1, 2, 3, 4];
    u.swap(0, 3);                        // fragile 失效 → ascending/descending = ?
    // binary_search(&u, &2);            // E-TAG-004：需求不确定（须重建标签）

    let k = vec![3, 1, 2];               // 常量乱序可证 → ascending/descending = −
    // binary_search(&k, &2);            // E-TAG-003：需求确定不成立

    println!("sorted ok");
}
```

**预期输出**：`sorted ok`（两处断言通过；注释中的调用分别报 E-TAG-004 与 E-TAG-003，故禁用）。

- 依据：草案 §8.3、§8.6；标签规格 §6.1、§6.4、§12.1。
- 本查找用 `loop { break value; }` 实现；`break` 同时用于循环控制与契约负向后置保证子句，是同一个关键字，按出现位置区分（草案 §2.3、§8.3；语法 §2.4、§4.3、§6.3）。
- `#` 检查的"不成立"与"不确定"必须区分：前者 E-TAG-003/007，后者 E-TAG-004/008。

### E-11 `fragile`：写入失效与分支合流（完整程序）

展示：fragile 标签在潜在修改后转为 `?`；分支合流时 `+ ⊔ ? = ?`。

```coral
fn fragile_demo(cond: bool) {
    let mut v = vec![1, 2, 3, 4];
    v#ascending;              // 常量构造推断：ascending +
    if cond {
        v.swap(0, 3);         // 该分支：ascending/descending = ?
    }
    // v#sorted;              // E-TAG-008：合流为 ?，标签不确定
}

fn main() {
    fragile_demo(true);
    fragile_demo(false);
    println!("fragile ok");
}
```

**预期输出**：`fragile ok`（两个分支合流后标签均为 `?`；`v#sorted` 若启用会报 E-TAG-008，故注释）。

- 依据：草案 §8.4、§8.6；标签规格 §5.3、§8（`swap` 白名单）。

### E-12 `infectious` 保证与稳定保证：`sorted` vs `aligned`（完整程序）

展示：`fragile infectious` 保证原子在深拷贝/移动后保留；稳定非传染的 `aligned` 只在移动后保留，深拷贝后为 `?`。

```coral
tag aligned;   // 用户自定义保证原子：稳定（写入不失效）、非传染（深拷贝不保留）

fn copy_sorted(v: Vec<i32> with sorted) {
    let w = v;             // 深拷贝：ascending/descending 为 fragile infectious → 保留
    w#sorted;              // 通过
    let moved <- v;        // 移动：全部状态转移
    moved#sorted;          // 通过
}

fn copy_aligned(buf: Vec<u8> with aligned) {
    let dup = buf;         // 深拷贝：aligned 非传染 → dup.aligned = ?
    // dup#aligned;        // E-TAG-008：标签不确定
    let moved <- buf;      // 移动：全部状态转移
    moved#aligned;         // 通过
}

fn main() {
    copy_sorted(vec![1, 2, 3]);   // 常量元素 → sorted +
    println!("tag copy ok");
}
```

**预期输出**：`tag copy ok`。`copy_aligned` 未被调用（示例内没有构造 `aligned` 值的可信入口）；`dup#aligned` 若启用会报 E-TAG-008，故注释；相关标签规则在编译期检查。

- 依据：草案 §8.2、§8.4、§8.7；标签规格 §3.1、§6.2、§12.8。
- `sorted` 的有序性属于值内容，因此赋值/深拷贝保留；写入仍会使其失效（fragile）。

### E-13 `dirty`：污点传染与清洗（完整程序）

展示：污点原子是二值 may；深拷贝、字符串拼接传播；`without dirty` 要求返回点证明 `−`；无法证明时使用 `trust` 承担清洗责任。

```coral
#[trusted]
fn read_request() -> String with dirty;      // 宿主边界：信任声明

fn encode_input(s: &str) -> String {
    let mut out = String::new();
    out.push_str(s);      // 无契约的接收者操作：dirty 随来源传播
    out
}

fn sanitize(s: String with dirty) -> String without dirty {
    let encoded = encode_input(&s);
    trust encoded: !dirty;   // 清洗证明责任（记录 W-TAG-001，不进入 unsafe）
    return <- encoded;
}

fn exec_sql(q: &str without dirty) { /* 执行查询（示意） */ }

fn handle_request() {
    let raw = read_request();
    let copy = raw;           // 深拷贝 → dirty +
    copy#dirty;               // 通过

    let clean = sanitize(<- raw);
    clean#(!dirty);           // 通过
    exec_sql(&clean);

    // exec_sql(&copy);       // E-TAG-003：copy 带 dirty，需求 !dirty 不成立
}

fn main() {
    handle_request();
    println!("request handled");
}
```

**预期输出**：`request handled`（`read_request` 由宿主边界提供；`trust` 使 `clean` 满足 `!dirty`；`exec_sql(&copy)` 若启用会报 E-TAG-003，故注释）。

- 依据：草案 §8.7；标签规格 §3.1、§6.1、§6.5、§12.5。
- `trust` 是语义保证的责任声明，不是内存安全操作；编译器只验证标签契约，不验证消毒的语义充分性。

### E-14 契约：`ensures` / `preserves` / `break`（完整程序）

展示：后置保证、条件保持与负向保证；`preserves` 要求实现方在入口成立时证明出口；`break` 可由 `#[trusted]` 整体信任。

```coral
fn my_sort(v: &mut Vec<i32>) ensures v: ascending {
    v.sort();                    // 白名单契约满足 ensures
}

fn peek(v: &mut Vec<i32>) -> Option<i32> preserves v: ascending {
    v.last().copied()            // 只读访问：不使 fragile 标签失效
}

#[trusted]
fn scramble(v: &mut Vec<i32>) break v: sorted;    // 实现方责任：调用后 sorted 确定不成立

fn after_scramble(v: &mut Vec<i32>) {
    scramble(v);
    v#(!sorted);                 // 通过：break 建立 sorted −
}

fn main() {
    let mut v = vec![3, 1, 2];
    my_sort(&mut v);
    assert_eq!(v, vec![1, 2, 3]);

    let mut w = vec![1, 3, 5];
    assert_eq!(peek(&mut w), Some(5));

    let mut u = vec![5, 1, 9];
    after_scramble(&mut u);
    println!("contracts ok");
}
```

**预期输出**：`contracts ok`（`my_sort` 的后置保证与 `peek` 的保持契约均通过，`break` 建立 `sorted −`）。

- 依据：草案 §8.3；标签规格 §6.4、§7.1、§12.6。
- `preserves` 未命中（调用前不是 `+`）时按默认失效规则处理；`break` 允许调用方通过负向检查。
- 本示例的契约 `break` 与 E-10 的循环 `break` 是同一个关键字，出现位置不同，语义无关。

### E-15 析取保证与契约事实 `H`（可编译片段；`binary_search` 见 E-10）

展示：函数只承诺 `sorted`、不区分方向；调用方无需知道 `ascending`/`descending` 具体为哪个，`H` 中的析取事实直接满足需求。

```coral
fn make_sorted() -> Vec<i32> with sorted {
    let mut v = vec![3, 1, 2];
    v.sort();
    return <- v;              // 返回点：ascending + ⇒ sorted
}

fn use_make_sorted() {
    let v = make_sorted();
    v#sorted;                 // H = {ascending | descending}
    let i = binary_search(&v, &2);
    assert_eq!(i, Some(1));
}

fn main() {
    use_make_sorted();
    println!("disjunction ok");
}
```

**预期输出**：`disjunction ok`（`make_sorted` 返回 `[1, 2, 3]`，`binary_search` 得 `Some(1)`）。

- 依据：草案 §8.4；标签规格 §4.3、§6.4、§12.4。
- 若只有原子状态而无 `H`，则"方向未知但有序"无法表达。

### E-16 编译期 `assert`、文件标签与条件编译（完整程序）

展示：编译期常量断言、`#![tags(...)]` 文件标签与 `#[when(...)]` 条件编译；配置标签空间由构建系统提供。

```coral
const TILE: usize = 16;

fn check_tile() {
    assert TILE % 2 == 0;     // 编译期可求值 → 通过
    // assert TILE % 3 == 0;  // E-TAG-014：编译期断言不成立
}
```

```coral
// src/precision.coral
#[when(target_has_fp8)]
pub mod fp8_native;
#[when(!target_has_fp8)]
pub mod fp8_emulated;

#[when(target_has_fp8)]
use self::fp8_native as backend;
#[when(!target_has_fp8)]
use self::fp8_emulated as backend;

pub fn backend_name() -> &'static str {
    backend::backend_name()
}
```

```coral
// src/precision/fp8_native.coral
#![tags(precision, target_has_fp8)]

pub fn backend_name() -> &'static str { "native" }
```

```coral
// src/precision/fp8_emulated.coral
#![tags(precision)]

pub fn backend_name() -> &'static str { "emulated" }
```

**预期结果**：`check_tile` 编译通过且无 stdout；`assert TILE % 3 == 0` 若启用会报 E-TAG-014，故注释；构建目标原生支持 FP8（`target_has_fp8` 成立）时 `backend_name()` 输出 `native`，否则输出 `emulated`；未选中的模块被裁剪。

- 依据：草案 §8.5、§8.8；标签规格 §4.6；语法 §3.2。
- 条件编译在解析后、名称解析前裁剪；未选中的模块不参与名称解析与类型检查。

### E-17 标签良构性负例（片段）

```coral
// tag sanitized = !dirty;                       // E-TAG-012：污点类复合标签未声明 infectious
// tag mixed fragile infectious = ascending | dirty;  // E-TAG-012：保证原子与污点原子混用
tag pinned fragile;                              // 合法：脆弱、非传染的保证原子
tag aligned;                                     // 合法：稳定、非传染的保证原子
```

**预期结果**：两行注释分别报 E-TAG-012；`pinned fragile` 与 `aligned` 合法。本片段无运行输出。

- 依据：标签规格 §3.1、§3.3、§7.4。
- 保证原子可声明 `fragile infectious`；`fragile` 不得用于污点原子；重复修饰符报 E-TAG-012。

---

## 6. GPU 异构计算

### E-18 `vec_add`：kernel、launch 与同步（完整程序）

展示：`#[kernel]` 按线程执行；`thread::global_id` 获取索引；主机侧 `launch` + `sync` 汇合；设备缓冲的所有权与借用延伸至同步点。

```coral
use std::gpu;

#[kernel]
fn vec_add(a: &gpu::DeviceSlice<f32>, b: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>) {
    let i = thread::global_id(0);
    if i < out.len() {
        out[i] = a[i] + b[i];
    }
}

fn main() -> Result<(), gpu::Error> {
    let n = 1usize << 20;
    let host_a = vec![1.0f32; n];
    let host_b = vec![2.0f32; n];
    let a = gpu::upload(&host_a)?;          // 主机 → 设备
    let b = gpu::upload(&host_b)?;
    let mut out = gpu::alloc::<f32>(n)?;

    let stream = gpu::default_stream();
    launch vec_add[grid: (n / 256 + 1, 1, 1), block: (256, 1, 1)](&stream, &a, &b, &mut out);
    stream.sync()?;

    let host = out.to_host()?;              // 设备 → 主机
    assert_eq!(host.len(), n);
    println!("vec_add ok");
    Ok(())
}
```

**预期输出**：`vec_add ok`（`host` 长度为 `1<<20`，元素均为 `3.0`）。

- 依据：草案 §10.1–§10.3；类型规格 §8.2。
- `launch` 也是表达式，返回 `gpu::Launch`；作为语句时句柄被丢弃，错误在流同步时汇合。

### E-19 内核错误：`Result` 与错误槽（完整程序）

展示：内核可返回 `Result<(), E>`（`E: gpu::DeviceError`）；线程遇错提前退出并写入 launch 错误槽；主机在 `sync` 处得到 `Err`。

```coral
use std::gpu;

#[kernel]
fn normalize(data: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>)
    -> Result<(), gpu::KernelError>
{
    let i = thread::global_id(0);
    if i >= data.len() {
        return Ok(());
    }
    let v = data[i];
    if !v.is_finite() {
        return Err(gpu::KernelError::NonFinite { index: i });
    }
    out[i] = v;
    Ok(())
}

fn run_normalize() -> Result<(), gpu::Error> {
    let n = 1usize << 16;
    let host = vec![f32::from_bits(0x7fc0_0000); n];   // 构造 NaN，触发内核非有限检查
    let data = gpu::upload(&host)?;
    let mut out = gpu::alloc::<f32>(n)?;
    let stream = gpu::default_stream();

    launch normalize[grid: (n / 256 + 1, 1, 1), block: (256, 1, 1)](&stream, &data, &mut out);
    stream.sync()?;    // 若内核报错，返回 Err(gpu::Error::Kernel(..))
    let cleaned = out.to_host()?;
    assert_eq!(cleaned.len(), n);
    Ok(())
}

fn main() {
    let r = run_normalize();
    assert!(r.is_err());
    println!("kernel error caught");
}
```

**预期输出**：`kernel error caught`（输入含 NaN，内核写错误槽，`sync` 返回 `Err`）。

- 依据：草案 §7.3、§10.2；类型规格 §8.2。
- 错误不中断其他线程；错误集合不承诺确定性，只承诺"若有错误，同步时必得 Err"。

### E-20 异步 launch 与页锁定内存（可编译片段；`vec_add` 内核见 E-18）

展示：`gpu::Launch` 实现 `Future<Output = Result<(), gpu::Error>>`，可在 `async fn` 中 `.await`；页锁定（Pinned）主机内存可直接作为传输源。

```coral
use std::gpu;

async fn vec_add_async(n: usize) -> Result<Vec<f32>, gpu::Error> {
    let stream = gpu::default_stream();
    let a = gpu::upload(&vec![1.0f32; n])?;
    let b = gpu::upload(&vec![2.0f32; n])?;
    let mut out = gpu::alloc::<f32>(n)?;

    let job = launch vec_add[grid: (n / 256 + 1, 1, 1), block: (256, 1, 1)](&stream, &a, &b, &mut out);
    job.await?;              // 挂起点；借用延伸至 await 完成
    out.to_host()
}

fn pinned_upload(len: usize) -> Result<(), gpu::Error> {
    let staging = gpu::pinned_alloc::<u8>(len)?;   // 页锁定主机内存
    let _device = gpu::upload(&staging)?;          // 直接作为传输源
    Ok(())
}
```

**预期结果**：`vec_add_async(1 << 20)` 返回 `Ok(Vec<f32>)`，长度为 `1<<20` 且元素均为 `3.0`；`pinned_upload(n)` 返回 `Ok(())`。两者无 stdout。

- 依据：草案 §10.3；类型规格 §3.7、§8.2。
- 设备代码不得为 `async`；`.await` 仅出现在 `async fn` 体内（E-TY-019）。

### E-21 设备 `proc` 与 ReLU kernel（完整程序）

展示：`#[device] proc` 作为设备端内联辅助函数；内核调用它不产生函数调用符号。

```coral
use std::gpu;

#[device]
proc relu(x: f32) -> f32 {
    if x > 0.0 { x } else { 0.0 }
}

#[kernel]
fn relu_apply(input: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>) {
    let i = thread::global_id(0);
    if i < out.len() {
        out[i] = relu(input[i]);
    }
}

fn main() -> Result<(), gpu::Error> {
    let host = vec![-1.0f32, 0.0, 2.0, 3.0];
    let input = gpu::upload(&host)?;
    let mut out = gpu::alloc::<f32>(host.len())?;
    let stream = gpu::default_stream();
    launch relu_apply[grid: (1, 1, 1), block: (256, 1, 1)](&stream, &input, &mut out);
    stream.sync()?;
    let result = out.to_host()?;
    println!("{} {} {}", result[0], result[2], result[3]);
    Ok(())
}
```

**预期输出**：`0 2 3`（`relu(-1) = 0`、`relu(2) = 2`、`relu(3) = 3`）。

- 依据：草案 §5.2、§10.2；类型规格 §8.2。
- 设备可调用图只允许 `#[device]` 函数、内联 `proc` 与设备前奏内建。

### E-22 设备侧限制负例（片段）

```coral
#[device]
fn bad_alloc(n: usize) -> Vec<f32> {       // E-TY-013：设备内禁止堆类型
    vec![0.0; n]
}

#[device]
proc bad_rec(x: u32) -> u32 {              // 编译错误：设备代码禁止递归
    if x == 0 { 0 } else { bad_rec(x - 1) }
}

#[device]
fn bad_dyn(f: &dyn Fn(f32) -> f32) -> f32 {  // E-TY-013：禁止 dyn 分派
    f(0.0)
}

#[kernel]
async fn bad_async() { }                   // E-TY-013：设备代码不得为 async
```

**预期结果**：四个定义均在编译期报错（E-TY-013 或设备代码递归错误）；无运行输出。

- 依据：草案 §10.4；类型规格 §8.2。
- 设备内还禁止函数指针间接调用、栈展开、`Clone` 深拷贝与访问设备不可达内存。

---

## 7. AOT/JIT 分层编译

### E-23 编译标注与热重载模块（可编译片段）

展示：`#[aot]` 固定 AOT 编译；`#[jit] #[hot_reload]` 模块 JIT 并热重载；`#[auto]` 由配置/剖析决定。语义与编译层级无关。

```coral
use std::tensor::Tensor;

#[aot]
fn checksum(xs: &[u8]) -> u32 {
    xs.iter().fold(0u32, |acc, x| acc ^ (*x as u32))
}

#[jit]
#[hot_reload]
pub mod audio {
    pub struct Voice { pub gain: f32 }      // 版本化句柄类型（接口宜只暴露句柄）

    pub fn mix(voices: &[Voice]) -> f32 {
        voices.iter().fold(0.0, |acc, v| acc + v.gain)
    }
}

#[auto]
fn infer(x: &Tensor<f32>) -> Tensor<f32> {
    x * 2.0        // 由配置/剖析决定 AOT 或 JIT；语义不变
}
```

**预期结果**：`checksum(&[1, 2, 3]) == 0`（`1 ^ 2 ^ 3`）；`audio::mix(&[Voice { gain: 0.5 }, Voice { gain: 0.25 }]) == 0.75`；`infer` 返回元素为输入两倍的张量。片段无 stdout。

- 依据：草案 §11.1、§11.2；类型规格 §8.1。
- 热重载 arena：`#[hot_reload]` 模块内分配默认来自模块专属 arena，卸载时整体释放；跨模块导出值须走受限 ABI 并检查外部句柄计数（§4.5）。
- 完整游戏侧热重载模块（`gameplay`）见 E-26。

### E-24 JIT 特化与 guard/side-exit（完整程序）

展示：常量泛型参数与张量形状是 JIT 特化的对象；入口以 guard 校验运行时条件，失配时侧退出到通用 AOT 版本，保证正确性。

```coral
use std::tensor::Tensor;

#[jit]
fn tiled_matmul<const M: usize, const N: usize, const K: usize>(
    a: &Tensor<f32, [M, K]>,
    b: &Tensor<f32, [K, N]>,
) -> Tensor<f32, [M, N]> {
    a @ b
}
```

**预期结果**：`tiled_matmul::<M, N, K>` 返回 `Tensor<f32, [M, N]>`；运行时 guard 校验 `M`/`N`/`K` 与目标特性，失配时侧退出到通用 AOT 版本。库函数无 stdout。

- 依据：草案 §11.2；类型规格 §8.1。
- 特化不改变可观察语义；特定 CPU 特性（AVX-512 等）与形状组合均可作为 guard 条件。

### E-25 热重载接口与帧 arena（可编译片段）

```coral
#[jit]
#[hot_reload]
pub mod ui {
    pub struct Layout { pub width: u32 }

    pub fn layout(w: f32) -> Layout {
        Layout { width: w as u32 }   // 不跨模块导出 arena 内的引用
    }
}
```

**预期结果**：`ui::layout(800.0).width == 800`；热重载后同一入口返回新布局值，不向模块外泄漏 arena 引用。片段无 stdout。

- 依据：草案 §4.5、§11.1。
- 跨模块导出宜使用 `Layout` 这类可版本化、无借用的句柄/值；不要导出指向模块 arena 的引用。

---

## 8. 游戏开发

### E-26 帧循环：AOT 物理 + JIT 玩法 + `do..while`（完整程序）

展示：游戏帧循环利用 `do..while` 条件在循环体作用域内求值的特性；物理步进 AOT 保证帧预算稳定，玩法模块 JIT 热重载；调试构建启用一致性检查。

```coral
pub struct Entity {
    position: [f32; 3],
    velocity: [f32; 3],
}

pub struct World {
    entities: Vec<Entity>,
    should_quit: bool,
}

impl World {
    fn is_consistent(&self) -> bool {
        self.entities.iter().all(|e| e.position.iter().all(|p| p.is_finite()))
    }
}

#[jit]
#[hot_reload]
pub mod gameplay {
    use super::World;

    pub struct Session { pub score: u64 }

    pub fn on_tick(world: &mut World, session: &mut Session, dt: f32) {
        session.score += (dt * 1000.0) as u64;
        let _ = world;
    }
}

#[aot]
fn physics_step(world: &mut World, dt: f32) {
    for e in &mut world.entities {
        for k in 0..3 {
            e.position[k] += e.velocity[k] * dt;
        }
    }
}

fn input_system(world: &mut World) {
    /* 读取宿主事件并更新 world（示意） */
    let _ = world;
}

fn run(world: &mut World, session: &mut gameplay::Session, max_frames: u32) {
    let mut frame = 0u32;
    do {
        let dt = 1.0f32 / 60.0;
        input_system(world);
        physics_step(world, dt);                 // #[aot]：稳定帧预算
        gameplay::on_tick(world, session, dt);   // #[jit] #[hot_reload]：可热更新
        #[when(!profile_release)]
        assert!(world.is_consistent());

        frame += 1;
        let quit = world.should_quit || frame >= max_frames;
    } while !quit;                                // quit 在循环体作用域内可见
}

fn main() {
    let mut world = World { entities: Vec::new(), should_quit: false };
    let mut session = gameplay::Session { score: 0 };
    run(&mut world, &mut session, 600);
    println!("score = {}", session.score);
}
```

**预期输出**：`score = 9600`（600 帧 × 每帧 `(1000/60) as u64 = 16`）。

- 依据：草案 §4.5、§6.3、§11.1；类型规格 §8.1。
- 帧级临时分配可使用 `arena::Arena<T>`，在帧末整体释放（§4.6）；热重载模块的分配见 E-23。
- 为便于阅读，`gameplay::on_tick` 直接借用 `&mut World`；实际热重载接口应保持 `World` 布局的跨版本兼容，或按 E-25 以无借用的句柄/值隔离模块 arena。

---

## 9. AI 训练与推理

### E-27 softmax 与批量矩阵乘（完整程序）

展示：静态形状张量在编译期检查维度；`@` 为批量化矩阵乘，`*` 为逐元素乘；`const N` 由实参形状推断。

```coral
use std::tensor::Tensor;

fn softmax<const N: usize>(x: &Tensor<f32, [N]>) -> Tensor<f32, [N]> {
    let m = x.max();
    let e = (x - m).exp();
    e / e.sum()
}

fn attention<const B: usize>(
    q: &Tensor<f32, [B, 64, 128]>,
    k: &Tensor<f32, [B, 128, 64]>,
) -> Tensor<f32, [B, 64, 64]> {
    q @ k                       // 批量 matmul：批维对齐，K 匹配
}
```

负例（片段）：

```coral
fn bad_shape(a: &Tensor<f32, [64, 128]>, b: &Tensor<f32, [64, 128]>) -> Tensor<f32, [64, 64]> {
    a @ b                       // E-TY-002：K 维 128 ≠ 64
}
```

**预期诊断**（负例）：E-TY-002；无运行输出。

**预期结果**：对输入 `[1.0, 2.0, 3.0]`，`softmax` 输出约 `[0.0900, 0.2447, 0.6652]`（和为 1）；`attention` 在批维 `B` 上返回 `Tensor<f32, [B, 64, 64]>`。库函数无 stdout。

- 依据：草案 §13.3；类型规格 §5.3、§12.4。
- `Tensor<T>` 是 `Tensor<T, Dynamic, Host>` 的内建简写；混合静态/动态维度首版不支持。

### E-28 推理管线：JIT 形状特化（完整程序）

展示：`#[jit]` 函数按常量形状特化；`layernorm` 的形状 `N` 在首次调用时确定，guard 失配则侧退出到通用版本。

```coral
use std::tensor::Tensor;

#[jit]
fn layernorm<const N: usize>(x: &Tensor<f32, [N]>) -> Tensor<f32, [N]> {
    let mean = x.sum() / (N as f32);
    let centered = x - mean;
    let var = (centered * centered).sum() / (N as f32);
    centered / (var + 1e-5).sqrt()
}
```

**预期结果**：对输入 `[1.0, 2.0, 3.0, 4.0]`，`layernorm` 输出约 `[-1.3416, -0.4472, 0.4472, 1.3416]`（均值 0、方差 ≈ 1）。库函数无 stdout。

- 依据：草案 §11.2、§13.3；类型规格 §8.1。
- 低精度推理见 E-08：`Float<f8e4m3>` 量化和 `#[require_native]` 的编译期拒绝；混合精度 matmul 的累加类型由 API 显式指定（草案 §13.3）。

---

## 10. 高性能计算

### E-29 数据并行与向量化（完整程序）

展示：`#[par]` 请求并行化并由编译器验证捕获集合；`#[vectorize]` 提示向量化；元素级写入互不重叠。

```coral
fn saxpy(a: f32, x: &[f32], y: &mut [f32]) {
    #[vectorize]
    #[par]
    for i in 0..x.len() {
        y[i] = a * x[i] + y[i];
    }
}

fn main() {
    let x = [1.0f32, 2.0, 3.0];
    let mut y = [10.0f32, 20.0, 30.0];
    saxpy(2.0, &x, &mut y);
    println!("{} {} {}", y[0], y[1], y[2]);
}
```

**预期输出**：`12 24 36`（`y = 2x + y`，逐元素）。

- 依据：草案 §12、§13.2。
- 安全代码中无数据竞争：并行循环的捕获集合由编译器验证（§12）。

### E-30 线程与共享所有权（可编译片段）

展示：作用域线程借用栈上数据；跨线程传递所有权必须 `<-` 移动或经共享所有权类型。

```coral
fn parallel_sum(xs: &[f64]) -> f64 {
    let (left, right) = xs.split_at(xs.len() / 2);
    let (a, b) = std::thread::scope(|s| {
        let h1 = s.spawn(|| sum_slice(left));
        let h2 = s.spawn(|| sum_slice(right));
        (h1.join().unwrap(), h2.join().unwrap())
    });
    a + b
}

fn sum_slice(xs: &[f64]) -> f64 {
    xs.iter().fold(0.0, |acc, x| acc + *x)
}

fn main() {
    println!("{}", parallel_sum(&[1.0f64, 2.0, 3.0, 4.0]));
}
```

**预期输出**：`10`。

- 依据：草案 §4.5、§12；类型规格 §3.4（`Send`/`Sync`）。
- `scope` 结束前所有借用在 join 处汇合；`static` 线程需 `Arc` 等共享所有权。

---

## 11. 错误处理与 FFI

### E-31 CPU 错误处理：`Result`、`?` 与 `try`（完整程序）

展示：`?` 经 `From` 转换错误类型；`try` 块把 `?` 收敛到局部；无异常、无隐式吞并。

```coral
use std::fs;

#[derive(Debug)]
enum ConfigError {
    Io(fs::IoError),
    Missing,
}

impl From<fs::IoError> for ConfigError {
    fn from(e: fs::IoError) -> Self {
        ConfigError::Io(e)
    }
}

struct Config {
    source: String,
}

fn load_config(path: &str) -> Result<Config, ConfigError> {
    let text = fs::read_to_string(path)?;     // IoError → ConfigError
    if text.is_empty() {
        return Err(ConfigError::Missing);
    }
    Ok(Config { source: text })
}

fn parse_pair(a: &str, b: &str) -> Option<(i32, i32)> {
    try {
        let x: i32 = a.parse().ok()?;
        let y: i32 = b.parse().ok()?;
        Some((x, y))
    }
}

fn main() {
    assert_eq!(parse_pair("7", "11"), Some((7, 11)));
    assert_eq!(parse_pair("x", "11"), None);
    println!("parse ok");
}
```

**预期输出**：`parse ok`（合法输入得到 `Some((7, 11))`；非法输入得到 `None`）。

- 依据：草案 §7.1；类型规格 §3.6、§12。
- `?` 也可用于 `Option`；同一 `try` 块内混用 `Result`/`Option` 的 `?` 报 E-TY-002。

### E-32 panic 策略（可编译片段）

展示：panic 是进程级失败；游戏 release 模板默认 abort（确定、无 unwind 表）；GPU 内核中 panic 一律 trap。

```coral
#[panic(abort)]
pub mod engine {
    pub fn tick(ready: bool) {
        if !ready {
            panic!("engine not ready");
        }
    }
}

fn main() {
    engine::tick(true);
    println!("engine ok");
}
```

**预期输出**：`engine ok`。若调用 `engine::tick(false)`，进程按 `abort` 策略终止（无 unwinding、无正常输出）。

- 依据：草案 §7.2、§7.3。
- `panic!`、`assert!`、`debug_assert!` 是运行期检查；与编译期 `assert` 区分（E-16）。

### E-33 FFI：C ABI 与标签信任边界（完整程序）

展示：`#[repr(C)]`、`extern "C"` 与 `unsafe` 调用；默认 `extern` 调用须在 `unsafe` 块内；跨边界标签契约按声明信任。

```coral
#[repr(C)]
pub struct Mat4 {
    pub m: [f32; 16],
}

extern "C" {
    fn engine_apply(model: *const Mat4, dt: f32);
}

pub fn apply(model: &Mat4, dt: f32) {
    unsafe {
        engine_apply(model as *const Mat4, dt);
    }
}

#[no_mangle]
pub extern "C" fn coral_tick(dt: f32) {
    let _ = dt;
}

fn main() {
    let m = Mat4 { m: [0.0f32; 16] };
    apply(&m, 0.016);
    coral_tick(0.016);
    println!("ffi ok");
}
```

**预期输出**：链接一个提供 `engine_apply` 的宿主库后，运行输出 `ffi ok`；若缺少该符号，链接失败。

- 依据：草案 §9.3；类型规格 §9。
- 禁止跨 FFI 的泛型、`dyn`、闭包与引用（用裸指针）；无契约的 `extern` 返回值默认带污（标签规格 §6.4）。

### E-34 数值转换、求值顺序与静态初始化（完整程序）

展示 T10 定稿的求值规则与数值语义：子表达式从左到右；赋值先求右值、再求左值位置；`as` 的模运算/饱和/NaN 规则；`const`/`static` 初始化必须常量可求值。

```coral
const SCALE: i32 = 2 * 3;                  // 编译期求值
static ORIGIN: [i32; 2] = [1, 2];          // 静态初始化，无运行时构造

fn note(label: &str, v: i32) -> i32 {
    println!("{}", label);
    v
}

fn idx() -> usize {
    println!("place");
    0
}

fn main() {
    let mut arr = [0i32; 2];
    arr[idx()] = { println!("rhs-first"); 7 };   // 先右值，再左值位置

    let total = note("a", 1) + note("b", 2) * note("c", 3); // 从左到右：a b c
    println!("{}", total);

    let wrapped: u8 = (300i32) as u8;            // 模 256 → 44
    let neg: u8 = (-1i32) as u8;                 // 模 256 → 255
    let nan: f64 = 0.0f64 / 0.0f64;
    let zero: i32 = nan as i32;                  // NaN → 0
    let sat: i32 = 1.0e20f64 as i32;             // 越界饱和 → i32::MAX
    let rounded: f32 = 16_777_217u32 as f32;     // 最近偶数 → 16_777_216
    let ch = '🪸';
    println!("{} {} {} {} {} {}", wrapped, neg, zero, sat,
             rounded == 16_777_216.0f32, ch as u32);
    println!("{} {}", ORIGIN[0] + SCALE, ORIGIN[1]);
}
```

**预期输出**：
```
rhs-first
place
7
a
b
c
7
44 255 0 2147483647 true 129720
7 2
```

- 依据：草案 §6.1、§9.4、§13.1、§18.3；类型规格 §3.1、§5.4。
- `arr[idx()] = …` 的输出顺序证明右值先于左值位置求值；`note` 的打印顺序证明子表达式与实参从左到右。
- `nan as i32` 得 0、`1.0e20 as i32` 得 `i32::MAX`，`as` 从不 panic；整数转浮点按最近偶数舍入。

启动与终止（片段）：

```coral
fn run() -> Result<(), String> {
    Err(String::from("device lost"))
}

fn main() -> Result<(), String> {
    run()?;          // 错误时向 stderr 打印 Debug 表示并退出码 1
    Ok(())
}
```

- 依据：草案 §9.4。`main` 返回 `Err` 时运行库把错误以 `Debug` 格式写入 stderr 并以退出码 1 结束；`process::exit` 不运行析构。

### E-35 声明宏：元变量、重复与卫生（完整程序）

展示 v1.1 宏规则：`$x:expr` 片段、`$( … ),*` 重复、`$crate`（本示例不跨包，省略）、混合卫生——宏内引入的 `total` 与调用点同名变量互不捕获。

```coral
macro sum_squares {
    ($($x:expr),*) => {
        let mut total = 0i64;
        $( total += ($x) * ($x); )*
        total
    };
}

fn main() {
    let total = 100i64;                 // 调用点同名局部变量
    let result = sum_squares!(1, 2, 3); // 1 + 4 + 9
    let empty = sum_squares!();         // 零次重复 → 0
    println!("{} {} {}", result, total, empty);
}
```

**预期输出**：`14 100 0`

- 依据：草案 §2.5；语法 §2.8、§3.12。
- 宏内 `total` 与调用点 `total` 位于不同语法上下文：调用点不能命名宏内绑定，宏内绑定也不遮蔽调用点变量；`empty` 验证 `*` 允许零次匹配。
- 宏展开受深度 128、每项 10,000 次预算约束；展开结果不得包含 `unsafe`/`trust`/`extern` 等特权语法（§3.12）。

### E-36 临时作用域与生命周期延长（完整程序）

展示：`let` 初始化器中的借用把临时值延长到所在块；普通表达式中的临时值在语句结束析构；内层块的延长值先于外层析构。

```coral
struct Noisy(u32);

impl Drop for Noisy {
    fn drop(&mut self) {
        println!("drop {}", self.0);
    }
}

fn make(n: u32) -> Noisy {
    Noisy(n)
}

fn main() {
    let a = &Noisy(1);        // 借用初始化器：延长到 main 作用域
    println!("a={}", a.0);
    {
        let _b = &Noisy(2);   // 延长到内层块，块结束析构
    }
    println!("{}", make(3).0); // 普通临时值：语句结束析构
    println!("end");
}
```

**预期输出**：
```
a=1
drop 2
drop 3
end
drop 1
```

- 依据：草案 §4.4、§12；类型规格 §3.10。
- `make(3)` 的返回值是未命名临时值，字段读取后在该语句结束处析构（`drop 3`）；`&Noisy(1)` 的被借用操作数延长到 `main` 块结束（`drop 1` 在 `end` 之后）。
- 若把 `a` 改为普通绑定 `let a = Noisy(1);`，析构顺序不变；若写成 `let a = &Noisy(1);` 之后再借用 `a` 之外的同名位置，借用规则照常适用。

### E-37 工作组归约：共享内存、屏障与索引内建（完整程序）

展示：`gpu::shared` 分配工作组共享内存；`thread::local_id` 获取组内线程号；`thread::sync()` 作为工作组屏障使共享写对全组可见（v1.3 新增，主题属 §6 GPU）。

```coral
use std::gpu;

#[kernel]
fn block_sum(input: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>) {
    let tile = gpu::shared::<[f32; 256]>();     // 工作组共享内存（静态尺寸）
    let lid = thread::local_id(0);
    let gid = thread::global_id(0);

    tile[lid] = input[gid];
    thread::sync();                              // 屏障：tile 写对全工作组可见

    let mut stride = thread::block_dim(0) / 2;
    while stride > 0 {
        if lid < stride {
            tile[lid] = tile[lid] + tile[lid + stride];
        }
        thread::sync();
        stride = stride / 2;
    }

    if lid == 0 {
        out[thread::block_id(0)] = tile[0];
    }
}

fn main() -> Result<(), gpu::Error> {
    let n = 1024usize;
    let input = gpu::upload(&vec![1.0f32; n])?;
    let mut out = gpu::alloc::<f32>(n / 256)?;
    let stream = gpu::default_stream();

    launch block_sum[grid: (n / 256, 1, 1), block: (256, 1, 1)](&stream, &input, &mut out);
    stream.sync()?;

    let sums = out.to_host()?;                   // 下载完成后主机可见
    assert_eq!(sums.len(), 4);
    assert_eq!(sums[0], 256.0);                  // 256 个 1.0
    println!("block_sum ok");
    Ok(())
}
```

**预期输出**：`block_sum ok`（4 个工作组各得 256.0）。

- 依据：草案 §10.1、§10.3、§10.4；类型规格 §8.2。
- 共享内存仅在 kernel/`#[device]` 内可分配，且不跨工作组可见；跨工作组归约须经全局内存与 `Device` 作用域原子/栅栏。

### E-38 内存空间类型负例（片段）

展示：内存空间违规在编译期捕获（E-TY-021）；`asm!` 放置越界在编译期捕获（E-TY-022）。

```coral
#[kernel]
fn bad_space(a: &gpu::DeviceSlice<f32>, c: &gpu::Constant<[f32; 4]>) {
    let i = thread::global_id(0);
    a[i] = 1.0;                          // 合法：全局空间写
    c[0] = 2.0;                          // E-TY-021：常量空间只读
}

fn host_bad(a: &gpu::Buffer<f32, Device>) {
    let x = a[0];                        // E-TY-021：主机侧不得解引用设备引用
    let _ = x;
    let s = gpu::shared::<[f32; 4]>();   // E-TY-021：共享内存仅设备代码可分配
    let _ = s;
}

#[kernel]
fn bad_asm(x: f32, y: &gpu::DeviceSlice<f32>) {
    y[0] = x;                            // E-TY-022：asm! 仅限家族限定代码（此处未限定）
}
```

**预期结果**：编译期报错（E-TY-021 三处、E-TY-022 一处）；无运行输出。

- 依据：草案 §10.3、§10.4、§10.6；类型规格 §8.2、§11.1、§12.5。
- 主机/设备引用不可互相解引用；空间之间无隐式转换。

### E-39 家族限定内核、设备内联汇编与显式设备（可编译片段）

展示：`#[kernel(family = cuda)]` 将内核限定到单一部署家族；`asm!` 仅可在该限定内核内使用（`unsafe`）；主机经 `gpu::require_family` 显式选择设备（v1.3 新增，主题属 §6 GPU）。

```coral
use std::gpu;

#[kernel(family = cuda)]
fn saxpy_ptx(
    a: &gpu::DeviceSlice<f32>,
    b: &gpu::DeviceSlice<f32>,
    out: &mut gpu::DeviceSlice<f32>,
    alpha: f32,
) {
    let i = thread::global_id(0);
    if i < out.len() {
        let x = a[i];
        let y = b[i];
        let z: f32;
        unsafe {
            asm!("fma.rn.f32 $0, $1, $2, $3;", out(reg) z, in(reg) alpha, in(reg) x, in(reg) y);
        }
        out[i] = z;
    }
}

#[when(gpu_cuda)]                       // 部署事实标签：仅在含 CUDA 家族的构建中编译
fn run_cuda() -> Result<(), gpu::Error> {
    let dev = gpu::require_family(gpu::Family::Cuda)?;   // 显式设备选择（非可移植）
    let stream = dev.default_stream();
    let a = gpu::upload(&vec![1.0f32; 1024])?;
    let b = gpu::upload(&vec![2.0f32; 1024])?;
    let mut out = gpu::alloc::<f32>(1024)?;

    launch saxpy_ptx[grid: (4, 1, 1), block: (256, 1, 1)](&stream, &a, &b, &mut out, 2.0f32);
    stream.sync()?;

    let host = out.to_host()?;
    assert_eq!(host[0], 4.0);            // 2.0 * 1.0 + 2.0
    println!("saxpy ok");
    Ok(())
}
```

**预期结果**：含 CUDA 家族的构建中输出 `saxpy ok`；不含该家族的构建中 `saxpy_ptx` 与 `run_cuda` 不参与编译，引用时报名称解析错误。设备侧 `asm!` 文本按 CUDA 家族方言（PTX）解释。

- 依据：草案 §10.6；语法 §3.2、§3.12；类型规格 §8.2、§11.1。
- 家族限定等价于部署事实标签门控；多家族共存构建可同时包含多个家族限定变体，由主机按 `device.family()` 选择。

### E-40 NPU/TPU 共享语法设计预览（可编译片段；v1 后家族）

展示：NPU/TPU 家族共享 GPU 的 kernel/张量语法（策略 A），不引入第二套设备语法；家族差异仅由能力表与可接受操作子集体现（v1.3 新增，主题属 §6 GPU；v1 不实现）。

```coral
use std::tensor::Tensor;

#[jit]
fn mlp(
    x: &Tensor<f32, [128, 512]>,
    w: &Tensor<f32, [512, 256]>,
    bias: &Tensor<f32, [1, 256]>,
) -> Tensor<f32, [128, 256]> {
    (x @ w) + bias                       // 张量子集：`@` 与逐元素算子
}
```

**预期结果**：返回 `Tensor<f32, [128, 256]>`；构建含 NPU/TPU 家族时，该计算经能力匹配成为该家族镜像的候选；不含时由 GPU/CPU 家族执行。无 stdout。

- 依据：草案 §10.7、§13.3；`Coral/环境支持矩阵.md` §3.3。
- NPU/TPU 内核限张量子集（`@`、`**`、逐元素、归约、格式转换），不提供指针算术/工作组屏障；SDK 选型后冻结具体映射（策略 B：厂商工具链）。

---

## 12. 负例与诊断汇总

下列负例均在编译期失败，**不产生程序运行输出**；预期诊断如下。

| # | 示例（要点） | 预期诊断 | 依据 |
|---|---|---|---|
| N-01 | `let b = a;`，`a` 未实现 `Copy`/`Clone` | E-TY-015：深拷贝要求 `Copy`/`Clone` | 类型规格 §3.4 |
| N-02 | 移动后读取 `a` | 借用检查错误：使用已移动的位置 | 类型规格 §3.4、§6.5 |
| N-03 | `let r = &v[0]; v.push(1);` | E-TY-020：借用冲突 | 类型规格 §6.5 |
| N-04 | `binary_search` 传入 `swap` 后的数组 | E-TAG-004：需求不确定 | 标签规格 §6.4、§12.1 |
| N-05 | `binary_search` 传入常量乱序数组 | E-TAG-003：需求不成立 | 标签规格 §6.3、§12.1 |
| N-06 | `swap` 后 `v#sorted` | E-TAG-008：标签不确定 | 标签规格 §7.3、§12.2 |
| N-07 | 深拷贝 `aligned` 后 `#aligned` | E-TAG-008：非传染保证不随副本 | 标签规格 §6.2、§12.8 |
| N-08 | `tag sanitized = !dirty;` | E-TAG-012：污点类复合标签缺 `infectious` | 标签规格 §3.3 |
| N-09 | `tag mixed fragile infectious = ascending \| dirty;` | E-TAG-012：保证原子与污点原子混用 | 标签规格 §3.3 |
| N-10 | `trust v: ascending;` 且已知 `ascending −` | E-TAG-013：知识不一致 | 标签规格 §4.3、§12.7 |
| N-11 | `assert TILE % 2 == 0;`（`TILE = 15`） | E-TAG-014：编译期断言不成立 | 标签规格 §4.6 |
| N-12 | 设备函数返回 `Vec<f32>` | E-TY-013：设备片段禁止堆类型 | 类型规格 §8.2 |
| N-13 | 设备/`proc` 递归 | 编译错误：设备代码/`proc` 禁止递归 | 草案 §5.2、§10.4 |
| N-14 | `let bad = 2u8j;` | E-TY-004：`Complex<u8>` 约束不成立 | 类型规格 §3.2 |
| N-15 | `1.0f32 + 2.0f64j` | E-TY-016：复数字面量组件后缀冲突 | 类型规格 §3.2 |
| N-16 | `place = <- expr;` | 语法错误：禁止 `= <-` | 语法 §6.3、§8.8 |
| N-17 | `a < b < c` | 语法错误：比较不可链写 | 语法 §6.1 |
| N-18 | `#[require_native]` 目标无 FP8 原生支持 | E-TY-017 | 类型规格 §8.2 |
| N-19 | 设备代码标记 `async` | E-TY-013 | 类型规格 §8.2 |
| N-20 | `static BAD: i32 = read_runtime();`（非 `const fn`） | E-TY-011：初始化不是常量可求值 | 草案 §9.4；类型规格 §5.4 |
| N-21 | `#[repr(C)] enum Msg { Ping, Data(u32) }` 跨 `extern "C"` | E-TY-014：带载荷枚举不是 FFI-safe | 类型规格 §9 |

> 说明：`trust p: φ` 引入知识本身不要求 φ 已确定；`?` 状态下的 `trust` 是合法的责任声明，随后的 `#` 检查可因其建立的 `H` 通过；只有 φ 与已有知识矛盾时才报 E-TAG-013。

---

## 13. 覆盖矩阵

| 需求/特性 | 示例 | 规范依据 |
|---|---|---|
| 所有权、深拷贝与移动 | E-01、E-03 | 草案 §4；类型规格 §3.4 |
| 借用与生命周期 | E-02 | 草案 §4.2–§4.3；类型规格 §6.5 |
| trait、泛型与单态化 | E-04 | 草案 §3.4；类型规格 §4 |
| `proc` 内联与类型省略 | E-05、E-21 | 草案 §5.2；类型规格 §6.6 |
| 闭包与迭代器 | E-06 | 草案 §5.3 |
| 循环控制与 `break` 值 | E-10 | 草案 §6.3；语法 §6.3、§9.3 |
| `j` 复数、`**` | E-04、E-07 | 草案 §2.4、§6.2、§13.1 |
| 低精度与 MX 块格式 | E-08 | 草案 §13.1、§13.3 |
| SIMD 与向量化 | E-09、E-29 | 草案 §13.2 |
| `sorted` 契约与二分查找 | E-10、E-15 | 草案 §8.3；标签规格 §12.1 |
| fragile 与分支合流 | E-11 | 草案 §8.6；标签规格 §8 |
| fragile infectious / 深拷贝 | E-12 | 草案 §8.7；标签规格 §6.2 |
| 污点 `dirty` 与清洗 | E-13 | 草案 §8.7；标签规格 §12.5 |
| `ensures`/`preserves`/`break`/`trust` | E-13、E-14 | 草案 §8.3；标签规格 §6.4、§7 |
| 契约事实 `H` 与析取保证 | E-15 | 标签规格 §4.3、§12.4 |
| 编译期 `assert`、文件标签 | E-16 | 草案 §8.5、§8.8；标签规格 §4.6 |
| 标签良构性负例 | E-17、§12 | 标签规格 §3.3、§7.4 |
| GPU kernel/launch/sync | E-18、E-21 | 草案 §10.2；类型规格 §8.2 |
| GPU 错误处理 | E-19 | 草案 §7.3、§10.2 |
| 异步 launch、页锁定内存 | E-20 | 草案 §10.3；类型规格 §3.7 |
| 设备侧限制 | E-22 | 草案 §10.4；类型规格 §8.2 |
| 执行模型：工作组、共享内存、屏障/栅栏 | E-37 | 草案 §10.1、§10.3、§10.4 |
| 内存空间类型与编译期越界 | E-38 | 草案 §10.3、§10.6；类型规格 §8.2、§11.1 |
| 家族限定内核、设备内联汇编、显式设备 | E-39 | 草案 §10.6；语法 §3.2、§3.12 |
| NPU/TPU 共享语法（设计预览） | E-40 | 草案 §10.7 |
| AOT/JIT 标注与热重载 | E-23、E-25、E-26 | 草案 §11.1；类型规格 §8.1 |
| JIT 特化与 guard | E-24、E-28 | 草案 §11.2 |
| 游戏帧循环 | E-26 | 草案 §6.3、§11、§12 |
| AI 训练/推理 | E-27、E-28 | 草案 §13.3 |
| 高性能计算 | E-29、E-30 | 草案 §12、§13.2 |
| 错误处理与 FFI | E-31–E-33、N-21 | 草案 §7、§9.3；类型规格 §9 |
| `as` 数值语义（模/饱和/NaN/舍入） | E-34 | 草案 §3.5、§13.1；类型规格 §3.1 |
| 求值顺序（左到右、右值先于左值位置） | E-34 | 草案 §6.1 |
| 静态初始化与启动/终止 | E-34、N-20 | 草案 §9.4；类型规格 §5.4 |
| 声明宏：元变量、重复、卫生 | E-35 | 草案 §2.5；语法 §2.8、§3.12 |
| 临时作用域与生命周期延长 | E-36 | 草案 §4.4；类型规格 §3.10 |
| 未定义行为边界（安全子集无 UB） | E-33、§12 | 草案 §18.6；类型规格 §3.9 |
| 目标场景覆盖 | 全部 | HPC、AI、游戏引擎/游戏；非目标不涉及 |

---

## 14. 全文档同步自查（T8 历史记录、T10 基线）

按 `Coral_示例_review_2.md` 第 2 点，对工作区全部规范文档做了逐文件自查。结论：契约负向后置保证子句已统一使用 `break`，与循环控制共用同一关键字、按出现位置区分；独立契约关键字无残留，版本引用与示例同步。

### 14.1 版本基线

| 文档 | 版本 | 本次同步要点 |
|---|---|---|
| `Coral_草案.md` | 0.3.7 | §2.3 关键字表只保留一个 `break`；§8.3 契约标题、规则与示例；§17 速查；附录 `Clause` 产生式；页脚版本说明 |
| `Coral_语法.md` | 0.4.3 | §2.4 严格关键字表；§3.5 函数契约说明；§4.3 `Clause` 产生式；页脚版本说明 |
| `Coral_标签系统规格.md` | 0.4.1 | §6.4 调用后效应（映射 `B`）；§7.1 实现方证明义务；§10.2 定理；§10.4 限制；附录 B/C；头部版本说明 |
| `Coral_类型系统规格.md` | 0.5.2 | 签名摘要中的契约子句列表与版本引用；类型规则无变化 |
| `Coral_示例.md` | 0.3 | E-10（循环 `break`）、E-14（契约 `break`）、覆盖矩阵、本自查节与评审请求 |
| `Coral_后续功能.md` | 0.2.1 | 两处路线图条目中的契约子句列表 |
| `Coral_一致性审校报告.md` | 0.3.2 | C-16、C-84、C-95 与 §6 的术语同步；新增 T8 review_2 附记 |
| `Coral_progress.md` | — | 阶段、任务状态、版本基线与本次自查记录 |

### 14.2 关键字位置审计

| 检查项 | 结论 |
|---|---|
| 严格关键字表 | 草案 §2.3 与语法 §2.4 均只列出一个 `break`；不存在第二个契约专用关键字 |
| 循环控制位置 | `BreakExpression`（语法 §6.3）；`break;` 与 `break expr;` 的语义见草案 §6.3 |
| 契约位置 | `Clause := ( "ensures" \| "preserves" \| "break" ) ContractItem …`；只出现在返回类型之后、`where` 之前的契约区 |
| 出现位置是否重叠 | 不重叠：循环 `break` 位于块表达式内部；契约 `break` 位于函数签名。语法上下文可唯一判定 |
| 语义是否混淆 | 不混淆：前者终止循环并可带值；后者声明调用后标签确定不成立（`−`），不产生控制流 |
| 示例一致性 | E-10 使用 `loop { break value; }`；E-14 使用 `break v: sorted` 并通过 `v#(!sorted)`；两者均为合法 Coral |

### 14.3 交叉引用审计

- 草案 §8.3、语法 §4.3、标签规格 §6.4/§7.1、类型规格签名摘要对契约子句的列举一致，均为 `ensures`、`preserves`、`break`。
- 错误码不变：负向保证无法证明仍报 E-TAG-005；矛盾结论仍报 E-TAG-013。
- 标签状态转移不变：`break place: τ` 仅在 `¬τ` 可化为文字合取时设置确定状态，否则保守保持不确定（精度损失，非健全性损失）。
- 所有**现行**交叉引用与依据已按 §14.1 的基线同步；各文档的“变更记录/历史附记”保留当时版本号，仅用于追溯，不构成现行依据。示例的预期输出不受关键字统一影响（E-10 仍为 `sorted ok`，E-14 仍为 `contracts ok`）。

### 14.4 检索验证

- 对工作区全部规范文档做全文检索：独立契约关键字零残留；命中仅存在于用户提供的评审记录（历史输入，不属于规范文本）。
- 对 `break` 的每处出现做上下文核对：均为循环控制或契约子句，无第三种用法，也无解析歧义。
- 用脚本提取草案 §2.3 与语法 §2.4 的严格关键字表并比较：两表各 47 项、集合完全相同，`break` 在每张表中仅出现一次。
- 对 `Clause` 产生式、关键字表、E-10/E-14 代码块、覆盖矩阵与附录 B/C 做交叉比对，结果一致。

### 14.5 T10 版本基线（v1.1）

T10 末次定稿后的现行版本基线如下；§14.1–§14.4 为 T8 时点的历史自查记录，仅用于追溯。

| 文档 | 现行版本 | T10 同步要点 |
|---|---|---|
| `Coral_草案.md` | 1.1 | Rust Reference 对照：宏语义、临时作用域/生命周期延长、`const`/`static`、UB、仅 `repr(C)`、无 `#[link]`/内联汇编（§2.5、§4.4、§9.3、§9.4、§18.3、§18.6） |
| `Coral_语法.md` | 1.1 | 无 shebang、`\xNN`/行连接、宏重复/`$crate`/后随集/卫生、不收录项清单（§2.1、§2.5、§2.8、§3.12、§9.3） |
| `Coral_类型系统规格.md` | 1.1 | 强转补闭包/裸指针/`Box`、`dyn` 默认对象生命周期、`const` 地址语义、闭包整变量捕获、UB 补全（§3.1、§3.4、§3.9、§3.10、§4.4、§5.4、§9） |
| `Coral_标签系统规格.md` | 1.1 | 无规范变化；仅同步依据版本（v1.1） |
| `Coral_示例.md` | 1.1 | E-35/E-36、覆盖矩阵与本基线表 |
| `Coral_后续功能.md` | 1.1 | 新增 F-29～F-39（内联汇编、原生链接、`if let` 族、解构赋值、闭包字段级捕获等） |
| `Coral_编译器设计.md` | 1.1 | 宏展开算法、临时/析构作用域、特权语法列表同步（§5.4、§7.3.2、§16） |
| `Coral_v1.0审校报告.md` | 1.1 | Rust Reference 覆盖矩阵、T10 review_1 修订清单与验证记录 |

- 复核方式：全文检索旧版本引用（`0.3.7`、`0.4.3`、`0.5.2`、`0.4.1`、`0.2.1`）仅允许出现在变更记录/历史附记中；E-34 的预期输出按草案 §6.1、§13.1、§18.3 推导；E-35 的卫生结论按草案 §2.5/语法 §3.12 推导；E-36 的析构顺序按草案 §4.4 推导；N-20/N-21 的诊断码与类型规格 §5.4、§9 一致。

---

## 15. 评审结果

`Coral_示例_review_3.md`：**Result: Accept**。T8 完成。

v0.3 已按 `Coral_示例_review_2.md` 完成两项修订：

1. 契约子句关键字全局统一为 `break`：与循环控制共用同一关键字，按出现位置区分；草案、语法、标签规格、类型规格、后续功能、审校报告与进度文档均已同步。
2. 完成全文档自查：版本基线、关键字位置、交叉引用与检索验证见 §14；独立契约关键字无残留，示例与规范一致。

评审关注点（覆核记录）：四类目标场景与 HPC/AI/游戏覆盖、代码与各规范版本一致、未混入延期项、负例错误码一致、预期输出完整、§14 自查无遗漏。

T9 已完成：`Coral_编译器设计.md` v0.1 经 review_1 Reject、v0.2 经 review_2 Reject，v0.3 按三项 Reason 修订后经 `Coral_编译器设计_review_3.md` **Accept**。

T10 进行中：首轮 v1.0 经 `Coral_v1.0_review_1.md` **Reject**（要求按 Rust Reference 复查）。v1.1 已完成 Rust Reference 对照修订：新增 E-35（声明宏）与 E-36（临时作用域/生命周期延长），更新覆盖矩阵与 §14.5 基线，并请求 `Coral_v1.0_review_2.md`；校验记录见 `Coral_v1.0审校报告.md`。
