# Coral 编程语言草案

- 版本：1.3
- 日期：2026-12-10
- 状态：v1.3 勘误（2026-12-10，按用户七项要求深化 GPU 交互设计）：§10.1 重写为完整执行模型（主机/设备角色、grid/workgroup/thread 层次、流/事件异步队列、屏障与栅栏及其内存序、索引内建）；§10.3 重写为完整内存模型（主机/全局/工作组共享/线程私有/常量空间，可见性与一致性规则、数据竞争定义）；§10.2/§10.3 增加内存空间类型与编译期越界检查（`DeviceSlice`/`gpu::Shared`/`gpu::Constant`，新增诊断 E-TY-021/E-TY-022）；§10.5 增加后端映射策略（策略 A 直接生成 ISA/IR；策略 B 委托厂商工具链）与性能上限评估；新增 §10.6 底层通道（设备侧内联汇编 `asm!`、家族限定内核 `#[kernel(family = …)]`、显式设备选择、`gpu::raw`）；新增 §10.7 NPU/TPU 设计（策略 A：共享语法、张量子集）；§2.5/§9.3/§14.1/§18.6 同步。v1.2 勘误（2026-12-09，按用户裁定重设计 GPU 交互抽象）：§10 设备模型改为"逻辑设备 + 能力模型"，`gpu::Device` 不再携带后端枚举；后端家族降为部署实现维度，一次构建可包含多个家族并支持跨家族互操作（外部内存/外部事件）；§10.5 重写为"后端家族与多家族共存"；§8.8 中 `gpu_cuda`/`gpu_vulkan` 等配置标签语义改为"部署事实（可同时成立）"，条件编译示例不再用于后端选择；§9.2/§17 示例同步；NPU/TPU 列为 v1 后加速器家族。v1.1 定稿审校（T10 第二轮，Rust Reference 对照）。相对 v1.0：§2.5 补宏元变量/重复片段/卫生/作用域语义并对齐特权语法禁令；§4.4 与 §12 补临时作用域、生命周期延长与析构作用域；§9.4 补 `const` 内联/地址与泛型 `static` 单实例规则；§18.3 明确仅 `repr(C)` 与聚合逆序析构；§18.6 补无效 UTF-8 `str`、空函数指针、无效宽指针元数据等 UB；§9.3 明确 v1.1 无 `#[link]`/`#[export]`/内联汇编。v1.0 为 T10 首轮定稿：新增 §18 规范符合性；§6.1 求值顺序与除法/移位边界；§9.4 启动/终止/静态初始化；§12 C++20 内存模型；§13.1 严格浮点；§2.1/§2.3/§2.4 UTF-8/Unicode；§3.5 `as` 语义。此前 v0.3.7 按 T8 review_2 统一契约关键字 `break`；v0.3.5 按 T7 review_1 纳入 `fragile infectious`；v0.3.4 为 T6 审校收尾。
- 配套文档：`Coral_语法.md`、`Coral_类型系统规格.md`、`Coral_标签系统规格.md`、`Coral_示例.md`、`Coral_后续功能.md`、`Coral_编译器设计.md`、`Coral_v1.0审校报告.md`、`Coral_progress.md`

---

## 目录

1. 定位与设计原则
2. 词法基础
3. 类型系统
4. 所有权与内存管理
5. 函数与闭包
6. 表达式与运算符
7. 错误处理
8. 编译期标签系统
9. 模块与包
10. 原生异构计算
11. 分层编译（AOT + JIT）
12. 并发与并行
13. 数值类型与 AI 支持
14. 标准库与工具链
15. 综合示例
16. 设计取舍与已决问题
17. 语法速查表
18. 规范符合性、可移植性与实现限制
- 附录 A：EBNF 节选（完整语法见 `Coral_语法.md`）

（章节引用写作 §n。）

---

## 1. 定位与设计原则

### 1.1 一句话定位

Coral 是一门**强类型、所有权语义、原生异构计算**的系统级编程语言：以类 Rust 的语法承载显式的所有权与深拷贝语义，以一等公民的**编译期标签系统**替代零散的静态契约，并在语言层面统一 CPU 的 AOT 代码与 GPU/JIT 代码。

### 1.2 目标与非目标

目标应用场景：

| 场景 | 对语言的需求 |
|---|---|
| 高性能计算 | 零成本抽象、SIMD、并行与 GPU、可控的数值语义 |
| AI 训练与推理 | 半精度/低精度类型、张量与矩阵运算、JIT 特化与自动调优 |
| 游戏引擎 | 可预测的性能（无隐式 GC）、C ABI 互操作、热重载（JIT） |
| 电子游戏开发 | 快速迭代的脚本层（JIT）、确定性的发布构建（AOT） |

非目标应用场景及影响：

| 非目标 | 设计后果 |
|---|---|
| 网站/Web 前端 | 不提供 DOM/JS 互操作；不提供 WASM 编译目标（可导出 C ABI 供引擎宿主使用） |
| 嵌入式/裸机 | 运行时假设存在线程与动态内存；不承诺 `no_std` 裸机支持（GPU 设备侧代码是受控的例外） |
| JVM/CLR 等虚拟机生态 | 不提供托管互操作、不兼容其 GC 模型；不做字节码目标 |

### 1.3 设计信条

1. **显式优于隐式，但省略琐碎**：所有权转移必须写 `<-`；深拷贝与移动在源码层面永远可区分；生命周期可标注 `'a`，无歧义处可省略（Rust 式省略规则）；函数签名类型必须显式（函数体内的绑定与泛型实参可省略）。
2. **语义与编译策略正交**：AOT 与 JIT 只决定代码何时生成，不改变程序的可观察语义；分层的存在是为了性能，不是为了语义。
3. **编译期能证明的，绝不留给运行时**：所有权、借用、标签契约、内核调用合法性全部静态检查，运行期零成本。
4. **安全默认，逃逸显式**：安全代码中无数据竞争、无悬垂引用；`unsafe` 是唯一的不安全边界，且必须醒目。
5. **为性能牺牲开发体验的部分**（学习曲线、编译速度、编译器复杂度）是可接受的代价；但**源码的冗余**（重复类型、生命周期、样板代码）尽力消除。

### 1.4 与 Rust 的主要差异

| 维度 | Rust | Coral |
|---|---|---|
| 非 `Copy` 类型的赋值 | 隐式移动 | `=` 深拷贝（要求 `Copy`/`Clone`，否则报错）；`place <- expr` 显式移动赋值 |
| 所有权转移 | 隐式 | 显式 `<-`（绑定、赋值、实参、返回） |
| 生命周期标注 | 需要（可部分省略） | 支持 `'a` 标注；Rust 式省略 + 函数体内区域推断 |
| 函数签名类型标注 | 必须（`fn`） | 必须（`fn`）；仅 `proc` 可省略（Q9） |
| 编译期静态信息 | 无通用机制（`cfg` 仅布尔） | 一等公民标签系统（集合代数、fragile/infectious） |
| 异构计算 | 生态库（如 rust-gpu） | 语言内建 kernel、内存空间、流 |
| JIT | 无内建 | 分层 AOT + JIT 一等支持 |
| 矩阵乘 / 幂 | 无运算符 | 内建 `@` 与 `**`（trait 驱动） |
| 小函数内联 | `#[inline]` 提示 | `proc`：保证内联、禁止递归 |

---

## 2. 词法基础

### 2.1 源文件

- 源文件编码为 UTF-8（BOM 可选并忽略），后缀 `.coral`；无法按 UTF-8 解码的文件是编译错误，不按本地代码页回退。
- 读入时把 CRLF 与孤立 CR 统一为 LF；字符串字面量中的换行按规范化后的 LF 保留，源码行号按规范化后的行计算。
- 标识符按 Unicode UAX #31 的 `XID_Start`/`XID_Continue` 识别，并在比较前做 NFC 规范化；字符串与字符字面量的内容不做 Unicode 规范化，逐码点保留（转义按 §2.4 解释）。
- 语言语义不依赖 locale；数字、标识符与运算符的解析在任何 locale 下相同。诊断文本的本地化见 §18.1。
- 文件即模块（§9.1）；文件首部可声明文件标签（§8.8）。

### 2.2 注释

```coral
// 行注释
/* 块注释，/* 可嵌套 */ */
/// 文档注释（作用于下一项）
//! 模块级文档注释
```

### 2.3 标识符与关键字

标识符为 UTF-8 文本：首字符满足 `XID_Start` 或为 `_`，后续字符满足 `XID_Continue`；单个 `_` 不是标识符。允许非 ASCII（如中文标识符）但推荐 ASCII。标识符区分大小写，比较前做 NFC 规范化；关键字与内置标签名只使用 ASCII，匹配区分大小写。风格约定：类型 `UpperCamelCase`，值/函数 `snake_case`，常量 `SCREAMING_SNAKE_CASE`。

关键字（含保留）：

```
fn      proc    let     mut     const   static  mod     use     pub
struct  enum    trait   impl    for     in      where   type    tag
assert  ensures preserves trust    if      else    match   loop    while
do      continue break    return  unsafe   async   await   move    dyn     as      self
Self    super   crate   extern  union   macro   launch  true    false
```

上下文关键字（仅在特定位置有意义）：`with`、`without`、`fragile`、`infectious`、`when`、`try`。

`break` 有两个使用位置：循环（`loop`/`while`/`for`/`do`）中的控制表达式，以及函数签名契约位置的负向后置保证子句（§8.3）。两处出现位置不重叠，由语法上下文区分，语义无关。

`@`、`<-`、`**` 是独立 token（不是关键字），语义见 §6。

### 2.4 字面量

```coral
// 整数：十进制/十六进制/八进制/二进制（进制前缀大小写不敏感）；下划线分隔；后缀指定宽度
42        0xFF      0XFF      0o755     0b1010_1011
42u8      100usize  9_000i64
// 浮点：支持类型后缀；AI 场景的一等类型见 §13
3.14      1.0e-9    2.0f32    1.0f64   0.5f16   0.25bf16
// 复数：虚部后缀 j；实部与虚部共同构成复数字面量（§13.1）
2j        1+2j      1.5-2.5j    2.0f32j   1.5f32-2.5f32j
// 布尔、字符、字符串、字节字符串
true false
'a' '\n' '\u{1F980}'
"hello"  "多行字符串
跨行原样保留"
"转义：\n \t \\ \" \u{1F600}"
r"原始字符串，不转义 \n"
// 宏形式字面量由库提供
vec![1, 2, 3]          // Vec 字面量
```

- `j` 后缀表示虚数字面量：`2j` 为 `Complex<{float}>`（实部 0）；`1+2j`、`1.5-2.5j` 为复数字面量。组件类型由显式后缀统一（整型或浮点后缀均可，如 `2u8j`），缺省 `{float}` → `f64`；实例化约束由 `std::math` 与类型检查裁决；仅限字面量参与，不对一般值做隐式转换（§13.1、类型规格 §3.2）。
- `char` 表示一个 Unicode 标量值（`0..=0x10FFFF`，排除代理对），固定 4 字节；`bool` 固定 1 字节，仅 `0`/`1`。二者都不是 FFI-safe（§9.3）。
- 字符串字面量的类型为 `&'static str`，内容是合法 UTF-8；`\u{...}` 只接受 Unicode 标量值。`str` 保证 UTF-8，`String` 为拥有所有权的 UTF-8 字符串；任意字节序列使用 `[u8]`/`Vec<u8>`；`b"…"` 的源码直写字符限 ASCII，任意字节用 `\xNN` 表达（语法 §2.5、§9.3）。
- 源文件中的换行在词法分析前统一为 LF；多行字符串因此保留 LF，而不是 CRLF。

### 2.5 宏（首版：声明宏 + 派生）【提案 Q11】

首版仅支持卫生声明宏与内置派生：

```coral
macro square {
    ($x:expr) => { $x * $x };
}

let y = square!(1 + 2);        // 宏调用带 `!`

#[derive(Clone, Debug, PartialEq)]
struct Point { x: f64, y: f64 }
```

- 声明宏：基于 token tree 的模式匹配，卫生（hygiene），思路与 `macro_rules!` 同类；不能执行任意编译期代码。元变量写作 `$name:kind`（首版片段种类：`expr`、`ident`、`ty`、`pat`、`stmt`、`tt`），重复写作 `$( … ) sep *|+|?`，`$crate` 指定义宏的包。卫生为混合式：宏定义内的局部变量、循环标签与 `$crate` 按定义处解析（调用点不可见、不可捕获），其余名称按调用处解析；宏位于独立宏命名空间，按路径解析并由 `use` 导入导出（完整规则见语法 §2.8、§3.12）。
- 派生：`Clone`/`Copy`/`Debug`/`PartialEq`/`Eq`/`Hash`/`Default` 等由编译器内置实现。
- 过程宏（自定义 derive、属性宏、函数式宏）列入后续路线，不进入首版规范。
- **纯展开**：声明宏只做 token 变换；不能读取文件、网络、环境变量、时钟或随机数，也不能执行任意编译期代码。相同宏定义、token 输入与配置必须产生相同输出。
- **预算与诊断**：递归深度、展开次数、输出 token 数与编译期资源由工具链统一设限，包与属性不能提高；超限是编译错误，并给出展开链。
- **特权语法禁入**：用户宏的展开结果不得包含 `unsafe`、`trust`、`#[trusted]`、`extern` 声明或 `#[no_mangle]`；`#[link]`、`#[export]` 与 CPU 侧内联汇编不在语法中（后续功能），设备侧 `asm!` 为内置宏（§10.6），用户宏同样不得生成。展开后的项仍经过名称、类型、借用、标签与设备检查。内置宏与内置派生不经过用户宏路径，其名称不可被用户宏遮蔽。
- **配置隔离**：宏不能添加或覆盖配置标签；文件标签只作用于本文件，包清单标签只作用于本包（§8.8）。

---

## 3. 类型系统

### 3.1 类型总览

| 类别 | 类型 | 说明 |
|---|---|---|
| 数值 | `i8`–`i128`、`u8`–`u128`、`isize`、`usize`、`f16`、`bf16`、`f32`、`f64`；低精度扩展 `Float<F>`、块格式 `BlockFloat<F, N>` | §13.1 |
| 布尔/字符 | `bool`、`char` | `char` 为 Unicode 标量值 |
| 单元/永不 | `()`、`!` | `!` 可强制转换为任意类型 |
| 字符串 | `String`（owned）、`str`（切片元素类型） | UTF-8 |
| 序列 | `[T; N]`（数组）、`[T]`（切片）、`Vec<T>` | |
| 复合 | `(T, U, ...)`（元组）、`struct`、`enum`、`union`（FFI） | |
| 复数 | `Complex<f32>`、`Complex<f64>`（std::math，库类型） | 字面量见 §2.4、§13.1 |
| 指针 | `&T`、`&mut T`、`*const T`、`*mut T`（仅 `unsafe`） | |
| 函数 | `fn(A, B) -> C`（函数指针）、闭包（匿名类型） | |
| 特征对象 | `dyn Trait`、`impl Trait`（参数/返回位置） | |
| 张量 | `Tensor<T, Shape, Space>`（std::tensor） | §13 |
| SIMD | `Simd<T, N>`（std::simd） | §13 |
| 设备 | `gpu::Buffer<T, Space>`、`DeviceSlice<T>` | §10 |

### 3.2 类型语法与标签附着

类型可携带标签子句（§8.3）：

```coral
&[i32] with sorted          // 引用指向的有序切片
String without dirty        // 不带 dirty 标签的字符串（等价 with !dirty）
&mut Vec<f32> with sorted
```

语法：

```
Type        := BaseType [ ("with" | "without") TagExpr ]
BaseType    := "&" [ Lifetime ] ["mut"] BaseType | "[" Type (";" ConstExpr)? "]" | "(" TypeList ")"
             | Path ["<" GenericArgs ">"] | "fn" "(" TypeList ")" "->" Type
             | "dyn" TraitBounds | "impl" TraitBounds | "!" | "_"
Lifetime    := "'" IDENT | "'static" | "'_"
```

标签作用于"值"而非"类型构造器"：`&[T] with sorted` 表示该引用所借用的切片值满足 `sorted`。生命周期参数可标注在函数、结构体/枚举、trait/impl 与类型别名上（§4.3）。

### 3.3 签名检查与局部类型推断【Q4=B】

- **签名必须显式**：`fn` 的参数与返回类型必须书写（Rust 式）；跨包一致，接口摘要直接记录签名。
- **`proc` 例外**：`proc` 因强制内联，参数/返回类型可省略；编译器在每个调用点按实参推断并实例化（Q9 补充，§5.2）。
- **函数体内推断**：局部绑定、闭包参数、泛型实参、常量泛型实参可省略；Hindley–Milner 风格约束生成 + trait 义务求解。
- **数值字面量**：初始为 `{integer}`/`{float}`，由约束决定，歧义时默认 `i32`/`f64`。
- **生命周期**：签名可标注 `'a`；省略处按 §4.3 的省略规则补全。函数体内借用区域仍逐函数推断（NLL，含闭包），跨函数关系由签名中的生命周期参数确定。
- **失败模式**：推断歧义或约束不可满足 → 编译错误，错误信息给出最小标注建议。

代价：函数体内推断仍需约束求解，错误信息依赖求解质量（§16）。

### 3.4 trait 与泛型

trait 是一等接口设施，泛型采用**单态化**，`dyn Trait` 采用 vtable，二者均为零成本抽象（单态化的代价是编译时间与代码体积，见 §16）。

```coral
trait Area {
    fn area(&self) -> f64;
}

trait Container {
    type Item;                          // 关联类型
    fn get(&self, index: usize) -> Option<&Self::Item>;
    fn is_empty(&self) -> bool {        // 默认方法
        self.len() == 0
    }
    fn len(&self) -> usize;
}

struct Circle { radius: f64 }

impl Area for Circle {
    fn area(&self) -> f64 {
        std::f64::consts::PI * self.radius ** 2.0
    }
}
```

- 泛型参数支持类型、生命周期与常量：`struct Slice<'a, T> { data: &'a [T] }`、`struct Mat<T, const R: usize, const C: usize> { data: [T; R * C] }`。
- 约束书写：`fn max_of<T: Ord + Clone>(a: T, b: T) -> T` 或 `where` 子句。
- 一致性（coherence）：同 Rust 的孤儿规则——`impl Trait for Type` 要求 trait 或 type 至少一方在本地包。
- 对象安全（object safety）：同 Rust 基本规则；不满足者不可用于 `dyn`。
- 自动 trait：`Send`、`Sync`、`Copy`、`Unpin` 由编译器自动推导。

### 3.5 类型转换

- 无隐式数值转换；`as` 显式转换（§6）。无用户自定义 `as`；需要用户定义转换时使用 `From`/`Into` 等 trait。
- 引用/智能指针的自动再借用与 Deref 强制转换（如 `&String` → `&str`，`&Vec<T>` → `&[T]`）。
- 无损提升（如 `f16` → `f32`）仍须显式 `as` 或 `.into()`；不设隐式数值提升，避免重载歧义。
- 数值 `as` 的语义（详见类型规格 §3.1）：
  - 整数→整数：按目标宽度截断或符号扩展，结果按二进制补码解释（模 $2^N$）。
  - 整数→浮点：按目标格式最近偶数舍入；超出范围得 ±∞。
  - 浮点→整数：向零截断；NaN → 0；超出目标范围饱和到最小/最大值。
  - 浮点→浮点：按目标格式最近偶数舍入；溢出得 ±∞，下溢按目标格式的次正规规则。
  - `bool`/`char` → 整数：分别得 0/1 与 Unicode 标量值；反向转换不使用 `as`，须显式检查（如 `char::from_u32`）。
  - 引用→裸指针、裸指针之间的转换不改变地址；裸指针→整数与整数→裸指针允许，但来源（provenance）可能丢失，解引用须在 `unsafe` 中且满足类型规格 §3.9 的来源规则。
- `as` 永不触发用户代码、永不 panic；浮点→整数不做未检查的位重解释。

---

## 4. 所有权与内存管理

### 4.1 移动（`<-`）与深拷贝（`=`）【提案 Q3】

Coral 把 Rust 的隐式移动反转为**显式的移动 + 默认的深拷贝**：

```coral
fn main() {
    let a = String::from("reef");

    let b = a;        // 深拷贝：a 与 b 各自拥有独立数据，a 仍可用
    let c <- a;       // 所有权转移：a 此后失效
    // println!("{}", a);   // 编译错误：a 已被移动

    println!("{} {}", b, c);

    let mut slot = String::from("old");
    slot <- c;       // 移动赋值：slot 的旧值释放，c 此后失效
}
```

语义规则：

- **R1 深拷贝（且强制）**：`=` 作用于"有所有者的存储位置（place）"时执行深拷贝（绑定或赋值），类型须实现 `Copy`（按位复制）或 `Clone`（用户定义深拷贝）；源保持有效。**未实现二者的类型使用 `=` 是编译错误**（不会隐式移动）；此类类型只能用 `<-` 移动或移动赋值。
- **R2 临时值接管**：`=` 作用于无主临时值（构造表达式、函数返回值、`?` 结果等）时直接接管所有权，不发生复制。临时值不可再被观察，接管不违背"`=` 即深拷贝"的直觉。
- **R3 实参绑定**：传参按绑定规则执行——`f(x)` 深拷贝、`f(<- x)` 移动、`f(&x)` / `f(&mut x)` 借用（§4.2）。
- **R4 返回与尾表达式**：`return x;` 深拷贝，`return <- x;` 移动；函数尾表达式同理。
- **R5 复合赋值**：`a += b` 等经 `AddAssign` 等 trait 执行，接收者为 `&mut a`（隐式可变借用），不产生接收者拷贝；右操作数按 R6 绑定。
- **R6 运算符绑定**：运算符是 trait 方法调用的语法糖，按方法签名的绑定模式传参——按值参数：左/右操作数为位置时深拷贝（要求 Copy/Clone），写 `(<- a)` 则显式移动，临时值直接接管；引用参数（如 `PartialEq::eq(&self, &Self)`、`Index::index(&self, Idx)`）：编译器对位置操作数自动插入 `&`/`&mut` 借用。自动借用仅限运算符/索引/复合赋值语法，普通函数调用仍需显式 `&`（R3，§4.2）。
- **R7 移动赋值**：`place <- expr;` 将 `expr` 的所有权转移进 `place`，源位置失效，目标旧值被析构；不需要 `Copy`/`Clone`。索引与字段同理：`v[i] <- e`、`s.f <- e`。**绝不写 `place = <- expr`**——移动赋值本身就是一个 `<-`。

因此**任何移动在源码中都以 `<-` 出现**，任何可能拷贝的地方都可从 `=` 或缺少 `&` 识别出来。这是 Coral 的核心可观察承诺。

构造与绑定的完整示例：

```coral
#[derive(Clone)]
struct Frame { pixels: Vec<u8>, timestamp: u64 }

fn main() {
    let f1 = Frame { pixels: vec![0; 1920 * 1080], timestamp: 0 };  // 临时值接管
    let f2 = f1;          // 深拷贝：整帧复制（调用者自愿的代价）
    let f3 <- f2;         // 移动：零拷贝转交
    // f2.pixels 已失效
    let px <- f3.pixels;  // 部分移动：结构体字段可单独移动
}
```

`Copy` 类型（基本数值、`bool`、`char`、只含 `Copy` 字段的元组/数组/结构体）的 `=` 是平凡的按位复制，不产生可见代价。

### 4.2 借用

与 Rust 相同的借用规则：

- 任意时刻：多个 `&T`，或恰好一个 `&mut T`，二者不共存。
- 引用不得比被借用值活得久（由生命周期标注/省略规则与函数体内区域推断共同保证，§4.3）。
- 方法调用自动借用：`self`（消耗）、`&self`、`&mut self`；调用点无需写 `&`（自动引用）。
- 常见方法：`clone()` 等价于一次显式深拷贝；`copy()` 仅 `Copy` 类型。

```coral
// 多个输入引用使返回生命周期有歧义：必须显式标注
fn longest<'a>(x: &'a str, y: &'a str) -> &'a str {
    if x.len() >= y.len() { x } else { y }
}

// 单一输入引用可省略：省略规则补全为 fn first<'a>(x: &'a str) -> &'a str
fn first(x: &str) -> &str { x }
```

### 4.3 生命周期与区域推断

Coral 支持 Rust 风格的生命周期参数，并对常见情形提供省略规则；函数体内仍做区域推断（NLL）。

- **语法**：`&'a T`、`&'a mut T`；生命周期参数在 `<>` 中声明，可与类型/常量参数混排：`fn longest<'a, T: 'a>(x: &'a T) -> &'a T`；`'static` 为内建生命周期。
- **可标注位置**：函数签名、结构体/枚举定义、trait/impl、类型别名。含引用的结构体必须声明生命周期参数，如 `struct Parser<'a> { src: &'a str }`。
- **省略规则**（Rust 式）：
  1. 每个省略的输入生命周期各成为一个独立生命周期参数；
  2. 若恰有一个输入生命周期（无论是否省略），全部省略的输出生命周期取该生命周期；
  3. 若方法接收者为 `&self` 或 `&mut self`，全部省略的输出生命周期取 `self` 的生命周期；
  4. 其余情形（多个输入且无 `self`）必须显式标注，否则编译错误。
- **函数体内**：区域推断（NLL，含闭包）求解每个借用的存活区间；签名中的生命周期约束函数间关系，体内区域可短于签名区域。诊断给出延长/缩短借用或调整签名的建议。
- **接口摘要**：记录生命周期参数与约束（如 `'a: 'b`、`T: 'a`）；跨包调用按显式签名检查，不做跨包推断。
- `'_` 占位符表示"由省略规则推断的生命周期"；在无法唯一确定处报错。
- **与循环标签的区别**：二者共享 `'name` 词法，但属于不同命名空间——`'a` 是类型级生命周期，`'outer:` 是循环标签（§6.3）。
- 内部可变性（`Cell`、`RefCell`、`Mutex`）属于运行时借用，编译器按保守规则处理（§8.9）。

### 4.4 析构

- 所有权模型保证每个值恰好析构一次：所有者离开作用域时调用 `Drop::drop`。
- 析构顺序：结构体按字段声明序逆序；枚举按活动变体的载荷声明序逆序；元组、数组与切片元素按位置逆序；局部变量按声明逆序；模式绑定按模式中声明顺序逆序。函数参数按位置逆序析构，参数模式引入的绑定先于该参数本身析构。闭包按值捕获的变量析构顺序未指定。
- **析构作用域**：函数体、每个语句、每个块、每个 `match` 臂各为一个析构作用域；离开多个作用域时由内向外析构。`match` 的守卫与臂体属于臂作用域；被匹配表达式的临时值在 `match` 所在语句结束处析构。
- **临时作用域**：临时值在其**临时作用域**结束时析构。临时作用域是包含该表达式且为下列边界中最小者：语句；`if`/`while`/`do-while` 条件表达式的求值结束；`match` 守卫条件；`match` 臂（守卫与臂体）；惰性布尔 `&&`/`||` 的每个操作数。完整的 `match` 被匹配表达式不是临时作用域边界。块尾表达式的临时值在尾表达式求值后、块内局部变量之前析构。
- **生命周期延长**：`let` 语句的初始化器若为借用表达式，或经字段访问、索引、解引用、元组/数组/结构体构造（含元组结构体与枚举变体构造实参）、块尾表达式、`if`/`match` 臂传播的借用，则被借用操作数的临时作用域延长到包含该 `let` 的块；普通函数调用实参与运算符操作数不传播延长。`const`/`static` 初始化器中的借用临时值延长到 `'static`。v1 无显式 `ref`/`&` 绑定模式，match ergonomics 的隐式引用绑定不触发模式延长；需要更短生命周期时用显式块限制。
- 临时值不作为独立变量参与"按声明逆序"；同一完整表达式内创建的多个临时值按创建的逆序析构（操作数未完成求值而中途退出时，已求值操作数按逆序析构）。
- `std::mem::forget` 等泄漏手段存在于 `unsafe`/特殊模块中，属可控泄漏。

### 4.5 JIT 代码的内存管理【提案 Q1】

草案推荐方案（统一所有权 + 热重载 arena）：

1. **语义统一**：所有权与借用规则适用于全语言，与代码生成时机（AOT/JIT）无关。JIT 代码与 AOT 代码可互相传递任意 Coral 值，无序列化边界、无跨堆成本。
2. **热重载 arena**：标注 `#[hot_reload]` 的模块（隐含 JIT，§11.1），其模块内分配默认来自**模块专属 arena**；模块卸载时 arena 整体释放。为防悬垂，跨模块导出的值须走受限 ABI：导出句柄由运行时登记，卸载前检查外部句柄计数（动态守卫），并在语言层建议"热重载接口只暴露可版本化的句柄类型"。
3. **无隐式 GC**：语言不提供追踪式 GC，保证性能可预测（游戏帧预算、HPC 尾延迟）。
4. **共享所有权**：需要共享时使用 `Rc<T>`/`Arc<T>`（含 `Weak`），与 Rust 同构，全部显式。
5. **JIT 特化的内存影响**：JIT 特化不改变分配行为，只改变代码生成（§11.2）。

备选方案（已否决，Q1=A）：JIT 堆独立 GC、混合 GC 托管区、RC + 循环收集。详见 Q1。

### 4.6 共享所有权与 arena

- `Rc<T>`/`Arc<T>`：引用计数；`Weak` 打破环；`Arc` 可跨线程（要求 `T: Send + Sync` 视操作而定）。
- `arena::Arena<T>`：批量分配，整体释放；适合关卡/帧/请求作用域。
- 设备内存所有权见 §10.3。

---

## 5. 函数与闭包

### 5.1 `fn`

```coral
fn add(a: i32, b: i32) -> i32 { a + b }

fn load(path: &str) -> Result<Config, ConfigError> { … }   // §7

#[test]
fn test_add() { assert_eq!(add(1, 2), 3); }                 // 运行期断言宏
```

- 参数模式解构：`fn dist((x1, y1): (f64, f64), (x2, y2): (f64, f64)) -> f64 { … }`。
- 尾表达式即返回值；`return` 提前返回。
- `main` 允许两种签名：`fn main()` 与 `fn main() -> Result<(), E> where E: Error`（运行期打印错误并设置退出码）。
- 函数是值：`let f: fn(i32, i32) -> i32 = add;`。

### 5.2 `proc`【提案 Q9】

`proc` 是**保证内联、禁止递归**的函数：

```coral
proc lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

proc clamp01(x: f32) -> f32 {
    if x < 0.0 { 0.0 } else if x > 1.0 { 1.0 } else { x }
}
```

语义约束：

- **保证内联**：每个调用点必须被内联展开（语义上等价于宏展开式的推导执行）；`proc` 不生成独立函数符号，不可取函数指针，不可作为 trait 方法。
- **禁止递归**：`proc` 的调用图必须无环——直接递归、proc 之间的环、以及"proc → fn → … → 同一 proc"的间接环均为编译错误。
- 不可被 `#[no_inline]` 覆盖；需要普通函数请用 `fn`。
- 与标签系统协同：因内联，`proc` 体内的标签转移对调用点"透明"，有利于 §8 的确定性推断。
- **类型标注可省略**（Q9 补充）：`proc` 的参数/返回值可不写类型；因强制内联，编译器在每个调用点按实参推断并实例化。若某调用点无法唯一确定类型 → 编译错误（E-TY-012，类型规格 §6.6）并要求标注。跨包使用 `proc` 时，包需随接口摘要发布其函数体（MIR）。
- 适用场景：数学内核、小工具函数、GPU 设备端内联辅助函数。

### 5.3 闭包

```coral
let inc = |x: i32| x + 1;
let add_n = |n| move |x: i32| x + n;   // 外层捕获 n 的所有权，返回新闭包

let squares: Vec<i32> = (0..10).map(|x| x ** 2).collect();
```

- 捕获默认按借用；`move` 闭包按所有权捕获（内部按绑定规则：需要拷贝时须显式 `=` 或 `clone()` 建立新绑定）。
- 闭包是匿名类型；作 trait 对象用 `Box<dyn Fn(i32) -> i32>`；单态化路径为零成本。
- 三个调用 trait：`Fn`、`FnMut`、`FnOnce`。

---

## 6. 表达式与运算符

### 6.1 运算符与优先级【提案 Q6】

由紧到松：

| 优先级（高→低） | 运算符 | 结合性 | 说明 |
|---|---|---|---|
| 1 | `expr.field` `expr(args)` `expr[index]` `expr?` `expr.await` `expr#tag` | 左 | 后缀（`#` 为标签检查，§8.5） |
| 2 | `**` | 右 | 幂（指数侧可带一元前缀） |
| 3 | `-x` `!x` `*x` `&x` `&mut x` `<- x` | 右 | 取负/按位非/解引用/借用/移动 |
| 4 | `expr as T` | 左 | 显式转换 |
| 5 | `*` `/` `%` `@` | 左 | 乘/除/余/矩阵乘 |
| 6 | `+` `-` | 左 | |
| 7 | `<<` `>>` | 左 | 移位 |
| 8 | `&` | 左 | 位与 |
| 9 | `^` | 左 | 位异或 |
| 10 | `\|` | 左 | 位或 |
| 11 | `==` `!=` `<` `<=` `>` `>=` | 无 | 比较（不可链写） |
| 12 | `&&` | 左 | 短路与 |
| 13 | `\|\|` | 左 | 短路或 |
| 14 | `..` `..=` | 无 | 区间（不可链写） |
| 15 | `=` `<-` `+=` `-=` `*=` `/=` `%=` `**=` `@=` `&=` `\|=` `^=` `<<=` `>>=` | 右 | 赋值（值为 `()`，通常作语句） |

注意：

- `**` 优先于一元负号：`-2.0 ** 2.0 == -(2.0 ** 2.0) == -4.0`。
- `**` 右结合：`2 ** 3 ** 2 == 2 ** (3 ** 2) == 512`。
- 布尔表达式短路求值；比较运算不满足结合律，禁止 `a < b < c`（写 `a < b && b < c`）。
- 整数的 `/` 向零截断，`%` 符号随被除数；整数溢出：debug 构建 panic，release 构建回绕（与 Rust 一致），显式检查用 `checked_add` 等。

**求值顺序（v1.0 定稿，v1.1 沿用）**：

- 子表达式按源码从左到右求值；函数调用先求被调表达式，再按书写顺序求实参；方法调用先求接收者，再求实参；索引先求基址再求索引；二元运算先左后右。
- 结构体、元组、数组字面量按书写顺序求值；`if`/`while` 先求条件；`match` 按分支顺序测试，守卫在模式绑定后求值；`&&`、`||`、`?` 与 `if` 只求值被选中的部分。
- `p = e` 与 `p <- e` 先求右值 `e`，再求左值位置 `p`；`p <- e` 在移动前析构 `p` 的旧值（R7）。复合赋值 `p op= e` 先求 `p` 的位置一次，再求 `e`，最后读-改-写。
- `do { … } while cond;` 先执行循环体，再在循环体作用域内求 `cond`；`continue` 跳到条件求值。
- 所有求值都有确定的先后顺序；语言不存在“未指定顺序”的表达式。优化可以重排不影响可观察行为的操作；原子操作、易失访问与 `unsafe` 代码的同步语义不得被重排。
- 整数除零与整数余零总是 panic（debug 与 release 相同）；整数 `MIN / -1` 与 `MIN % -1` 总是 panic。浮点除零遵循 IEEE 754（§13.1），产生 ±∞ 或 NaN，不 panic。移位量大于等于位宽时 debug 构建 panic，release 构建按位宽取模后移位（结果确定）。
- `#[fast_math]` 只放宽浮点运算，不改变求值顺序、整数语义或内存副作用顺序（§13.1）。

### 6.2 `@` 与 `**`

- `@`：矩阵/张量乘法，由 `MatMul` trait 定义；`*` 是逐元素乘法，两者严格区分：

```coral
let c = a @ b;    // 矩阵乘（形状检查见 §13）
let d = a * b;    // 逐元素乘
```

- `**`：幂运算，由 `Pow` trait 定义；标量为数值幂，张量/矩阵为**逐元素幂**（NumPy 惯例）；矩阵幂使用 `std::linalg::matrix_power(a, n)`。

```coral
let r = x ** 2.0;          // 标量平方
let t = tensor ** 0.5;     // 逐元素开方（广播规则见 §13）
```

- 复数：`Complex<F>` 支持同格式算术（std::math 的 trait 实现）；复数字面量与数值字面量之间的 `+`/`-` 按 §13.1 的字面量定型规则处理，其余混合运算须显式构造或转换。
- 运算符的操作数绑定遵循 §4.1 R6：按值接收的操作数深拷贝（或 `<-` 移动），引用接收的操作数由编译器自动借用（如 `==` 不复制操作数）。
- 运算符重载：算术/位/比较/索引运算符均可通过标准 trait 重载；`&&`、`||` 不可重载。

### 6.3 控制流表达式

一切控制流都是表达式：

```coral
let kind = if x > 0 { "pos" } else { "neg" };

let value = loop {
    let candidate = next();
    if candidate.is_valid() { break candidate; }
};

match shape {
    Shape::Circle(c) => c.area(),
    Shape::Rect { w, h } => w * h,
}

'outer: for y in 0..h {
    for x in 0..w {
        if blocked(x, y) { continue; }
        if found(x, y) { break 'outer; }
    }
}

// do-while：条件在 body 作用域内求值，可引用 body 局部变量
do {
    let frame = render_frame();
    present(&frame);
} while !frame.needs_reset();
```

- `if`/`match`/块均为表达式，块的值是尾表达式。
- `for pat in iterable`：迭代器协议（`Iterator`/`IntoIterator`）。
- 循环标签 `'outer:` 与生命周期共享 `'name` 词法，但属于不同命名空间（标签仅出现在 `loop`/`while`/`for`/`do` 前及 `break`/`continue` 后，无类型含义）。
- **`do { … } while cond;`**：语句形式，body 至少执行一次。条件在 **body 的词法作用域内**求值——body 的局部变量在条件中可见，且其析构发生在条件求值之后；这解决了 C++ `do { A } while (B);` 中 B 看不到 A 内局部变量、难以封装循环状态的问题。
- do-while 的条件必须是 `bool` 表达式，不允许在条件中声明新绑定；`continue` 跳到条件求值，`break` 退出；循环标签可写在 `do` 前（`'outer: do { … } while cond;`）。条件中引用的变量必须在所有到达条件的路径上确定初始化。
- 循环控制 `break` 与契约负向后置保证子句的 `break`（§8.3）是同一个关键字；前者只出现在块表达式的循环体内，后者只出现在函数签名，按出现位置区分。
- 语句以 `;` 分隔；块表达式作语句时可省略 `;`（与 Rust 一致）。

### 6.4 模式匹配

- `match` 必须穷尽（编译器检查）。
- 模式：字面量、绑定、`_`、元组、结构体、枚举变体、切片模式、或模式 `p1 | p2`、守卫 `if cond`、`@` 绑定（`n @ 1..=5`；与矩阵乘运算符不冲突，二者处于模式/表达式不同上下文）。
- 匹配采用 Rust 式绑定模式（值匹配移动/借用，`ref` 语义自动推导）。

```coral
fn describe(x: Option<i32>) -> &'static str {
    match x {
        Some(n @ 0..=9) => "digit",
        Some(_) => "number",
        None => "nothing",
    }
}
```

---

## 7. 错误处理

### 7.1 CPU 端：`Option` / `Result` / `?`（模仿 Rust）

```coral
use std::fs;

enum ConfigError {
    Io(fs::IoError),
    Parse { line: u32, message: String },
}

fn load_config(path: &str) -> Result<Config, ConfigError> {
    let text = fs::read_to_string(path)?;      // IoError 经 From 自动转换为 ConfigError
    let cfg = parse_config(&text)?;
    Ok(cfg)
}
```

- `Result<T, E>`、`Option<T>`、`?` 运算符（错误自动 `From` 转换）、`Error` trait（`source()` 链）。
- `?` 只能用于返回类型匹配的函数（`Result`/`Option`）；也支持 `try { … }` 块把 `?` 收敛到局部。
- 无异常、无隐式错误吞并。

### 7.2 进程级失败：panic【提案 Q10】

```coral
fn assert_ready(state: &State) {
    if !state.ready {
        panic!("engine not ready: {}", state.stage);
    }
}
```

- `panic!`、`assert!`、`debug_assert!` 是运行期断言（区别于 §8.5 的编译期常量断言 `assert`）。
- 默认策略 unwind（可被宿主 catch 的边界由运行时定义）；可按模块/构建配置切换 `#[panic(abort)]` / `panic = "abort"`；游戏 release 模板默认 abort（确定性、无 unwind 表）。
- unwind 在栈展开过程中执行局部值的析构；`panic = "abort"` 直接终止，不执行析构。析构函数在展开期间再次 panic 导致进程 abort。
- panic 不得跨越 `extern "C"` 边界；运行时在该边界 abort（或由宿主显式捕获，见 §9.3）。
- 托管环境的 panic 退出码为非零实现定义值（运行库文档记录，建议 101）；GPU trap 不终止进程，只在同步点返回 `gpu::Error::Trap`（§7.3）。
- GPU 内核中 panic 一律 trap（§7.3）。

### 7.3 GPU 端错误处理【提案 Q2】

推荐方案：Result + 线程提前退出 + launch 错误槽。

```coral
#[kernel]
fn normalize(data: &DeviceSlice<f32>, out: &mut DeviceSlice<f32>) -> Result<(), gpu::KernelError> {
    let i = thread::global_id(0);
    if i >= data.len() { return Ok(()); }

    let v = data[i];
    if !v.is_finite() {
        return Err(gpu::KernelError::NonFinite { index: i });   // 线程提前退出，错误写入 launch 错误槽
    }
    out[i] = v;
    Ok(())
}
```

语义：

- 内核可返回 `Result<(), E>`；`?` 在当前线程内提前退出并把错误记入该 launch 的错误槽（**首个错误保留**，错误类型须实现 `gpu::DeviceError`）。类型侧约束见类型规格 §8.2。
- 错误类型层次：`gpu::DeviceError` 是内核/设备错误须实现的 trait；`gpu::KernelError` 是其标准实现（示例）。主机侧 `gpu::Error` 为 launch/流的错误枚举，至少含 `Kernel(gpu::KernelError)`、`Trap`、`DeviceLost`；`sync()` 与 `.await` 均返回 `Result<(), gpu::Error>`。
- 错误不中断其他线程（无栈展开、无全局 abort）；主机在 `sync`/`await` 处得到 `Err`：

```coral
let job = launch normalize[grid: (n / 256 + 1, 1, 1), block: (256, 1, 1)](&stream, &data, &mut out);
job.sync()?;        // 此处汇合错误
```

- 内核内 `panic!` → trap → `gpu::Error::Trap`（附带调试信息；在启用行号调试构建中可定位线程）。
- 错误集合不承诺确定性（线程调度相关），只承诺"若有错误，同步时必得 Err"；调试构建可开启确定性的错误收集模式。
- CPU 调用方看到的是普通 `Result`，与 §7.1 一致。

备选（已否决，Q2=A）：sticky 标志、整核 abort、主机回调，详见 Q2。

---

## 8. 编译期标签系统

### 8.1 总览与动机【提案 Q5】

标签系统为值附加**可编译期证明的性质**，并允许函数声明**契约**（前提/保证）。它统一了传统语言中零散的特性：`cfg` 条件编译、pure/const 标注、污点分析、单位系统、API 前置条件校验等。

典型场景（来自需求）：

- 二分查找要求数组"有序"：`sorted` 标签。
- 交换元素后数组失去"有序"：`fragile` 标签的失效。
- 外部输入字符串"脏"且拷贝后仍脏：`infectious` 标签的传染。
- 文件级标签驱动条件编译。

设计目标：**零运行时开销**（全部静态检查）、**可判定**（有限集合代数 + 单调数据流）、**可组合**（集合运算）。

### 8.2 标签声明与集合代数

```coral
tag ascending fragile infectious;            // 非降序：写入失效，深拷贝保留
tag descending fragile infectious;           // 非升序
tag sorted fragile infectious = ascending | descending; // 有序 = 升序 ∪ 降序
tag dirty infectious;                        // 污点原子：二值 may，沿值传递传播
tag aligned;                                 // 保证原子：稳定（写入不失效）、非传染（深拷贝不保留）
```

> 上例中 `ascending`/`descending`/`sorted`/`dirty` 为 prelude 预声明的内置标签，此处仅展示声明形态；用户代码直接使用，重复声明报 E-TAG-001（标签规格 v1.1 §3.3）。`aligned` 是用户自定义稳定保证原子的示例。

语法：

```
TagDecl := "tag" IDENT { TagMod } [ "=" TagExpr ] ";"    // { } = 零或多次
TagMod  := "fragile" | "infectious"
TagExpr := TagOr
TagOr   := TagAnd { "|" TagAnd }          // 并
TagAnd  := TagDiff { "&" TagDiff }        // 交
TagDiff := TagNot { "-" TagNot }          // 差（A - B ≡ A & !B）
TagNot  := "!" TagNot | TagAtom           // 非
TagAtom := IDENT | "(" TagExpr ")"
```

语义模型：

- **原子标签**：无定义式的标签（`ascending`、`descending`、`dirty`、`aligned`）。值携带的标签集合 $S$ 是原子标签的子集。原子分两类：**保证原子**（三值 must：`fragile`、`fragile infectious` 或无修饰）与**污点原子**（二值 may：仅 `infectious`）。
- **复合标签**：定义式是原子标签上的布尔组合。值满足复合标签 τ 当且仅当在 $S$ 上对定义式求值为真。例如 $S=\{\text{ascending}\}$ 满足 `sorted`（因为 `ascending | descending` 为真）。
- **要求求值**：调用点、`#` 检查点用同一套 `TagExpr` 求值，式中可含 `!`、`&`、`-`。
- 标签定义必须无环（定义图必须是 DAG；自引用或环报错）。

修饰符语义：

| 修饰 | 含义 |
|---|---|
| 无修饰 | **稳定**：值被修改时，标签不因"内容可能变化"而失效；**非传染**：深拷贝不保留（副本置 `?`），移动保留 |
| `fragile` | **脆弱**：对值的任何潜在修改操作都会使其失效，除非该操作声明保持（§8.6）；非传染（深拷贝不保留） |
| `fragile infectious` | **脆弱且传染**：写入失效；性质属于值内容，深拷贝/移动后保留（§8.6、§8.7） |
| `infectious`（单独） | **污点原子**：二值 may 分析；沿深拷贝、移动、传参、返回、容器构造、字符串拼接与写入传播（§8.7） |

修饰符组合规则：`fragile` 与 `infectious` 可同时声明；`fragile` 不得用于污点原子；污点原子以 `infectious` 单独声明。首版不提供"稳定 + 传染"的保证原子（`infectious` 单独出现已被污点原子占用）；需要"写入不失效且深拷贝保留"时，以污点原子近似，或声明 `fragile infectious` 并接受写入失效。

**内置标签与自动推断**：用户可定义任意标签，但编译器只对下列**内置原子标签**提供构造/转移规则；其他标签的状态只能由契约、`trust` 与对已有标签的公式推理建立。

| 内置原子 | 修饰 | 编译器特殊规则 |
|---|---|---|
| `ascending` | `fragile infectious` | 常量序列字面量可证明相邻 `<=`；空序列；`sort` 等标准库契约；深拷贝保留 |
| `descending` | `fragile infectious` | 常量序列字面量可证明相邻 `>=`；空序列；深拷贝保留 |
| `dirty` | `infectious`（污点） | 干净构造（`String::new`、无插值 `format!`）为 `−`；外部输入/FFI 默认为 `+`；拷贝/写入传播 |

- `sorted` 是**普通复合标签**（`ascending | descending`，修饰与成员一致：`fragile infectious`），编译器不对它做独立推断；它由内置原子的状态与契约事实推出（§8.4）。`ascending`/`descending` 的 `infectious` 使 `sorted` 在赋值/深拷贝后保留——这正是"有序"作为值内容性质的体现。
- 用户自定义标签（包括 `tag my_sorted fragile infectious = ascending | descending;`）不会获得新的自动推断规则；其状态来自契约、`trust` 或对已有标签的公式推理。
- 首版不提供"用户注册编译器推断规则"的机制；新增内置标签需要修改语言规范。

**标签附着对象**（Q5 补充 f）：

- **可以**：任何值类型的位置（局部变量、参数、字段、唯一可变借用解引用）；函数参数与返回值（经契约）；表达式产生的值（构造推断）；文件（条件编译，§8.8）。
- **不可以**：类型本身（标签是值属性，不是类型的一部分；签名中的 `with` 描述的是值契约）、模块/trait/impl、容器元素（按整体粒度跟踪；元素级标签不进入首版）。
- `#` 检查可用于任意表达式；`trust` 声明只作用于位置。

### 8.3 契约：`with` / `without` / `ensures` / `preserves` / `break`

```coral
// 前提：参数必须有序（caller 须证明；callee 可假设）
fn binary_search<T: Ord>(arr: &[T] with sorted, key: &T) -> Option<usize> { … }

// 前提 + 保证：入参带 dirty，返回值不带 dirty
fn sanitize(s: String with dirty) -> String without dirty { … }

// 保证：对 &mut 参数的后置条件
fn sort<T: Ord>(v: &mut Vec<T>) ensures v: ascending { … }

// 负向前提：要求参数"干净"
fn exec_sql(query: &str without dirty) -> Result<Rows, DbError> { … }

// 保持：若调用前 ascending 成立，则调用后仍成立
fn stable_append(v: &mut Vec<i32>, x: i32) preserves v: ascending { … }

// 一定不保持：调用后 sorted 确定不成立
fn scramble(v: &mut Vec<i32>) break v: sorted { … }
```

规则：

- **参数 `with τ`**：调用点义务——实参的标签集合必须满足 τ；函数体内可假设 τ 成立。
- **参数 `without τ`**：即 `with !τ`；调用点义务——实参必须确定地不满足 τ（不确定也报错）。
- **返回 `with τ`**：函数体义务——每个返回点必须证明 τ 成立。
- **`ensures place: τ`**：对 `&mut` 参数的后置义务；调用点据此更新实参的标签状态。可写多条，用 `;` 分隔。首版契约目标仅参数名（语法 §9.3），`ensures v.field` 等字段路径列入路线图。
- **`preserves place: τ`**：条件后置保证——若调用前 τ 成立，则调用后仍成立；用于声明操作不破坏 fragile 标签。实现方在"入口 τ 成立"的假设下证明出口 τ；调用方在调用前为 `+` 时调用后保持 `+`，否则按默认规则。
- **`break place: τ`**：负向后置保证——调用后 τ 确定不成立（`−`）；实现方须在每个返回点证明 `!τ`（或用 `trust` 承担）。调用方可据此通过 `v#(!τ)`。
- `ensures` / `preserves` / `break` 可组合，但必须一致；矛盾（如同时保证 `ascending` 与 `!sorted`）报知识不一致（§8.4）。
- **保证写在函数签名上，调用方自动获得**；不需要（也不应）在每次调用后手写 `trust`。`trust` 只用于实现内部的局部事实，或无函数体（`#[trusted]`）函数的整体契约（§8.9）。
- 契约对 trait 方法生效：impl 必须满足 trait 声明的契约；`dyn` 调用点使用声明契约（动态分派的静态近似）。
- 外部函数（`extern "C"`、其他包）的契约由声明给出，编译器信任声明——错误声明会导致语义保证失效（不是内存安全问题；内存安全的信任边界由 `unsafe`/FFI 规则另行界定）。
- 无函数体（`#[trusted]`）或无法静态验证的实现，其声明的契约整体被信任；这是 `#[trusted]` 的唯一用途，仍须遵守类型、借用与内存安全规则（§8.9）。

### 8.4 标签状态与确定性

编译器为每个存储位置维护原子标签的三值状态，并记录契约引入的复合公式事实：

| 状态 | 含义 |
|---|---|
| 存在（+） | 该标签确定成立 |
| 缺席（−） | 该标签确定不成立（仅由构造或契约证明产生） |
| 不确定（?） | 取决于运行时路径 / 无法分析 / 被操作显式失效 |

（污点原子只取 `+` / `−` 两态，采用二值 may 分析，见下。）

- **分支合流**（保证原子，must 分析）：各路径一致则保留，否则为 `?`。
  例：`if cond { v.swap(0, 1); }` 之后，`v` 的 `ascending` 在一支被失效（`?`）、另一支仍为 `+`，合流为 `?`——此时 `v#sorted;` 报“标签不确定”。
- **污点原子（二值 may 分析）**：任一路径可能带污即记 `+`，仅当所有路径都确定干净才记 `−`；不存在"不确定"态，安全性优先。
- **深拷贝与移动**：移动保留全部标签；深拷贝仅保留 `infectious` 保证原子与污点原子，非传染保证原子在副本上置 `?`，涉及非传染保证原子的契约事实（复合公式）在副本上丢弃。该规则由 §8.6/§8.7 细化，标签规格 §6.2 形式化。
- **契约事实**：编译器同时记录由契约（返回 `with`、`ensures`）引入的**复合公式事实**；断言与需求检查在"原子状态 + 事实集"上做布尔推理。因此 `with sorted` 这类析取性保证可被下游 `sorted` 需求直接使用，而无需确定 `ascending`/`descending` 究竟是哪一个。
- **确定性**：`#` 检查与契约检查要求标签公式的结论**确定**（可确定为真或可确定为假）；无法确定时编译错误"标签状态不确定"。
- **循环**：以不动点迭代计算；跨迭代不一致的标签状态收敛为 `?`。

### 8.5 `#`：主动请求的编译期标签检查

标签检查使用后缀 `#`，读作"该值具有该标签"：

```coral
fn main() {
    let v = [1, 3, 5, 7, 9];   // 数组字面量：常量可比较 → 推断 ascending（进而满足 sorted）
    v#sorted;                  // 通过
    let checked = v#sorted;    // 检查并取得值（数组为 Copy，深拷贝）
    checked#sorted;

    let mut w = vec![2, 4, 6, 8];
    if some_condition() {
        w.swap(0, 3);          // fragile：该分支上 sorted 被失效（→ ?）
    }
    // w#sorted;              // 编译错误：w 的标签状态不确定（须重建标签）

    let raw = read_user_input();   // fn read_user_input() -> String with dirty
    let copy = raw;                // 深拷贝，dirty 按传染规则传播
    copy#dirty;                    // 通过
    let raw_copy = raw#dirty;      // 检查并深拷贝，可用于赋值

    let clean = sanitize(<- raw);  // 契约：-> without dirty；移动实参
    clean#(!dirty);                // 通过
}
```

语法与语义：

1. `e#T` 是**带检查的恒等表达式**：求值为 `e` 本身，类型与值类别同 `e`（位置仍是位置、临时值仍是临时值），因此可直接用于赋值、传参、返回。`T` 为标签名或括号内标签表达式：`v#sorted`、`v#(ascending | descending)`、`v#(!dirty)`。
2. 判定：可确定为真 → 通过；可确定为假 → 编译错误（标签不成立）；无法确定 → 编译错误（标签不确定）。
3. `#` 是纯编译期检查，不改变值、不引入新知识、不生成运行时代码；作为语句时丢弃结果。后缀 `#` 的优先级高于一元前缀；与 `&` 组合时按 `&(x#T)` 解析，必要时加括号。
4. 需要"凭空证明"时使用 `trust` 声明（§8.9）；判定在"原子状态 + 契约事实"上进行布尔推理（§8.4）：例如某函数返回 `with sorted`，调用方随后 `v#sorted;` 可通过，即使 `ascending`/`descending` 的原子状态未知。
5. **传统数值断言**：`assert <expr>;` 用于编译期可求值的布尔表达式（如 `assert N % 2 == 0;`，`N` 为常量泛型参数）。表达式必须可编译期求值；否则报错并提示改用运行期宏 `assert!(cond)`。
6. 语法区分：`#` 用于标签检查；`assert` 用于编译期常量布尔断言；`assert!`/`debug_assert!` 用于运行期检查。

### 8.6 `fragile`：脆弱标签

规则：**任何潜在修改都会使 fragile 标签失效，除非操作声明 `preserves` 或 `ensures`；操作也可以声明 `break`，表示调用后该标签确定不成立。失效 = 状态转为不确定（`?`），它表示"不再有保证"，而非断言运行期一定不成立。**

```coral
fn main() {
    let mut v = vec![1, 2, 3];
    v#ascending;                // 字面量推断

    v.push(9);                  // 无 ensures 的可变调用 → ascending/sorted 失效（?）
    // v#sorted;                // 编译错误：标签状态不确定（已失效）

    v.sort();                   // std 契约：ensures v: ascending
    v#sorted;                   // 通过（ascending ⇒ sorted）

    let s = &v;                 // 共享借用：只读，fragile 标签保持
    s#ascending;                // 通过
}
```

失效与保持的判定：

- 直接写操作（字段赋值、索引赋值、`&mut` 方法调用）且无 `ensures`/`preserves`/`break` → fragile 标签失效为 `?`。
- `&mut` 调用声明了 `ensures place: τ` → 调用后按声明更新（如 `sort`）。
- 声明 `preserves place: τ` → 若调用前 τ 为 `+`，调用后保持 `+`；否则按默认规则。
- 声明 `break place: τ` → 调用后 τ 置 `−`（确定不成立）；实现方须证明 `!τ` 或用 `trust` 承担。
- 共享借用（`&`）不能修改，fragile 标签保持。
- **移动保留全部标签**（值本身转移）；**深拷贝仅保留 `infectious` 保证原子**（性质属于值内容），非传染保证原子在副本上失效为 `?`；污点原子总是随拷贝传播。详见 §8.7。
- 内部可变性类型（`Cell`/`RefCell`/`Mutex` 等）通过 `&` 暴露修改能力：编译器把其修改方法视同 `&mut` 修改，使所借值上的 fragile 标签失效（`?`，除非 API 声明 `ensures`）。

### 8.7 `infectious`：传染标签

规则：**`infectious` 表示标签沿值传递保留/传播。按原子类别有两种表现：**

- **污点原子**（`infectious` 单独声明，如 `dirty`）：二值 may 属性；沿深拷贝、移动、传参、返回、容器构造、字符串拼接与写入传播，只能被显式"清洗"契约移除。
- **保证原子**（`fragile infectious`，如 `ascending`/`descending`）：性质属于值内容；深拷贝与移动后保留（赋值不改变顺序），写入仍按 `fragile` 失效。容器构造不从元素标签推导容器级保证（§8.2 附着对象；标签规格 §6.1）。

```coral
fn read_user_input() -> String with dirty { … }
fn sanitize(s: String with dirty) -> String without dirty { … }

fn main() {
    let raw = read_user_input();   // dirty +
    let dup = raw;                 // 深拷贝 → dirty 传染到 dup
    dup#dirty;                     // 通过

    let mut buf = String::new();
    buf.push_str(&dup);            // 容器/字符串拼接：dirty 传染到 buf
    buf#dirty;                     // 通过

    let safe = sanitize(<- raw);   // 显式清洗：返回值声明 without dirty
    safe#(!dirty);                 // 通过
    // exec_sql(&safe);            // OK
    // exec_sql(&dup);             // 编译错误：dup 带 dirty
}
```

保证原子的深拷贝：

```coral
fn copy_keeps_order(v: Vec<i32>) {
    // 前提：v#sorted 已建立（常量构造或 sort 契约）
    let w = v;      // ascending/descending 为 fragile infectious：深拷贝保留
    w#sorted;       // 通过
    // 写入 w 仍会使 ascending/descending 失效（fragile）
}
```

合并规则：

- 污点原子是二值 may 属性（§8.4）：多个来源合并时任一带污则带污，仅当全部来源确定干净才干净（不存在"不确定"态）。
- 写入传播：把带污点标签的值写入某位置（集合插入、字符串拼接、字段赋值等），该位置获得对应标签（取更脏者）。
- 派生不传播：通过算术、解析等运算产生的新值不自动继承污点标签；新值的标签由构造来源与契约决定。
- 函数未声明返回契约时，污点标签保守传播：输入并集 ∪ 返回值声明；外部（FFI）调用同理。
- `without` 只能由函数契约声明（或 `trust` 声明，§8.9）；对无法分析的外部函数（`extern`、`#[trusted]`），声明即信任。
- **"清洗"义务的形式化**：`fn sanitize(s: String with dirty) -> String without dirty` 的义务是：在每个返回点，返回值表达式的污点状态 `τ_dirty = −`。这不是对字符串内容的语义检查，而是标签格上的证明：
  - `−` 只能由"干净构造"（`String::new`、无插值 `format!`、不嵌入污点数据的派生数值）、返回 `without dirty` 的调用、或 `trust` 产生；
  - 对带 `dirty` 的值做拷贝、移动、写入、拼接等普通操作，污点状态不会自行消失（拷贝/写入保持或传播 `+`）；
  - 若实现直接 `return s;`，返回状态为 `+`，编译失败。因此"清洗"= 在标签系统中把 `dirty` 从 `+` 变为 `−` 的可证明数据流。
- 编译器**不验证消毒的语义充分性**（例如是否真正移除了注入内容），只验证标签契约。需要更强保证时，应定义更强的标签（如 `sql_safe`）并由库提供受信任的清洗函数；标签系统是语义保证的载体，不是完整的功能规范。

### 8.8 条件编译与文件标签

文件是一等标签载体：

```coral
// src/precision/fp8_native.coral
#![tags(precision, target_has_fp8)]   // 文件标签（内层属性）

#[when(target_has_fp8)]               // 条目级条件编译：仅在配置标签满足表达式时参与编译
pub fn format_name() -> &'static str { "fp8-native" }
```

```coral
// src/precision.coral
#[when(target_has_fp8)]
mod fp8_native;
#[when(!target_has_fp8)]
mod fp8_emulated;
```

规则：

- 配置标签空间由构建系统与编译器共同提供：`target_windows`、`target_linux`、`arch_x86_64`、`profile_release`、`gpu_cuda`、`gpu_vulkan`、`target_has_f16`、`target_has_bf16`、`target_has_fp8`、`target_has_fp4` 等内置标签，以及 `Coral.toml` 的 `[tags]` 表与命令行 `--tag` 引入的自定义标签（§9.2）。
- 其中 `gpu_cuda`/`gpu_vulkan` 等设备家族标签是**部署事实**：表示本次构建/部署包含该后端家族，可同时成立；它们不构成"选择哪个后端"，也不参与可移植代码的语义，仅用于可选厂商特化代码（如 FFI 到厂商库）的条件编译与工具按家族裁剪（§10.5）。
- `#[when(E)]` 对标签表达式 E 做编译期布尔求值（与值标签同一套集合代数，作用于"配置标签集合"）。
- 文件标签用于工具与包管理（如按后端选择性打包），并可被 `#[when]` 引用。
- 条件编译在解析后、名称解析前进行，被排除的条目不参与类型与标签检查。

### 8.9 与其他特性的交互

| 特性 | 交互规则 |
|---|---|
| `proc` | 强制内联 → 过程间标签转移"透明"，有利确定性；proc 内 `#` 检查直接生效 |
| `fn` | 跨函数只通过契约传播标签；无契约的函数调用会使实参上的 fragile 标签失效（`?`，经 `&mut`）并保守传播污点标签 |
| `trust` | 语句级逃生舱 `trust place: <TagExpr>;`：局部事实，程序员承担证明责任；编译器记录 W-TAG-001。**不属于 `unsafe`**——标签错误是语义保证问题，不是内存安全问题 |
| `#[trusted]` | 函数级信任：标注无函数体或无法验证的实现（asm/FFI/外部内核），其声明的标签契约整体被信任，调用方自动获得；记录 W-TAG-002。不绕过类型、借用与内存安全检查 |
| `unsafe` | 与标签正交：`unsafe` 不自动关闭标签检查，也不提供标签逃生舱（用 `trust`）；内存安全与语义保证各自有独立的逃逸通道 |
| `extern "C"` | 声明可携带契约（信任）；未声明时：污点标签按输入并集传播、fragile 失效为 `?`、其他置 `?` |
| `dyn Trait` | 使用 trait 方法声明的契约；impl 编译时校验其函数体满足契约 |
| 内部可变性 | `Cell`/`RefCell`/`Mutex` 等经 `&` 修改 → 视同 `&mut` 调用处理（fragile 失效为 `?`） |
| 线程 | 移动跨线程保留全部标签；join 返回值的保证原子置 `?`、污点取并（标签规格 §6.8） |
| 闭包 | `<-` 移动捕获转移全部标签；Copy 按值捕获按深拷贝规则；闭包值作为聚合，保证原子 `?`、污点取捕获之并（标签规格 §6.8） |
| 反序列化/网络 | 外部数据进入安全代码时必须经过声明契约的解析/清洗函数；`unsafe` 之外的边界不可绕过 |

`trust` 与 `#[trusted]` 示例（保证由函数给出，调用方无需手写信任）：

```coral
// 推荐：保证写在函数签名上，调用方自动获得
fn my_sort(v: &mut Vec<i32>) ensures v: ascending {
    quicksort_impl(v);
    trust v: ascending;    // 实现内部的一次性证明占位；记录 W-TAG-001
}

fn caller(v: &mut Vec<i32>) {
    my_sort(v);
    v#ascending;           // 来自 my_sort 的契约，无需 trust
}

// 外部/汇编实现：整体信任其声明的契约
#[trusted]
fn asm_sort(v: &mut Vec<i32>) ensures v: ascending;
```

### 8.10 可判定性与开销

- 标签表达式是有限布尔组合，求值 $O(|\text{expr}|)$。
- 标签数据流是有限格（普通原子三值、传染原子二值）上的单调分析，不动点必然收敛；分析在借用检查结果之上进行（借用区域已确定）。
- 编译开销与程序规模近似线性～平方之间，接受为"较慢编译"代价的一部分（§16）。
- 运行期开销为零：标签不进入机器码。

---

## 9. 模块与包

### 9.1 模块系统

- 一个 `.coral` 文件 = 一个模块；目录 + `mod` 声明组织树；`mod name;` 加载 `name.coral` 或 `name/mod.coral`。
- `use` 引入路径；`pub` 导出；默认私有。

```coral
// std::collections 风格
mod engine;
mod render {
    pub mod vulkan;
    pub fn init() { … }
}

use engine::scene::Scene;
use render::vulkan as vk;
```

- 可见性：`pub`、`pub(crate)`、`pub(super)`、`pub(self)`（等价私有）、私有。
- 文件级标签（§8.8）随模块参与编译决策。

### 9.2 包（package）、依赖与构建

- 包 = `Coral.toml` + 源码树；编译单元为包（类型推断以函数体为边界，见 §3.3）。
- 首版包管理器范围（Q18=A）：清单、锁文件、语义化版本 + 最小版本选择（MVS）、git/path 依赖、离线构建；公共注册表、发布、审计与签名留到生态阶段。

```toml
[package]
name = "reef-engine"
version = "0.1.0"
edition = "2026"

[workspace]
members = ["crates/render", "crates/audio"]

[tags]                      # 自定义配置标签（§8.8）；设备家族标签（如 gpu_cuda）由构建系统按部署注入，不在此手写
experimental = []           # 由 coral build --tag experimental 启用

[dependencies]
coral-tensor = { path = "../coral-tensor" }           # 首版无公共注册表（§9.2）
coral-math = { git = "https://example.com/coral-math", rev = "9f2c1a" }
engine-utils = { path = "../engine-utils" }

[profile.game]
opt-level = 3
panic = "abort"
jit-default = false          # 发布包默认 AOT

[jit]
cache-dir = ".coral/jit-cache"
```

- 依赖解析：语义化版本 + 最小版本选择；解析结果写入 `Coral.lock`（精确版本、git rev、校验和），提交到版本库；`coral build --locked` 强制不更新锁文件。
- git 依赖固定 `rev`（或 `tag`）；path 依赖用于工作区与本地开发；发布包不得依赖工作区外的相对路径。
- 离线构建：`coral fetch` 预取依赖到本地缓存；`coral build --offline` 禁止网络；`coral vendor` 生成 `vendor/` 源码副本，适配 HPC 集群与隔离环境。
- 标签与 profile 在构建时确定；`--tag` 追加/覆盖配置标签（§8.8）。
- 构建工具 `coral`（§14）：`coral build --profile game --tag experimental --locked`。

### 9.3 FFI 与外部接口

```coral
#[repr(C)]
pub struct Mat4 { m: [f32; 16] }

extern "C" {
    fn engine_log(level: i32, msg: *const u8);
}

#[no_mangle]
pub extern "C" fn coral_update(dt: f32) { … }
```

- C ABI 是引擎/宿主集成的主路径；跨边界调用置于 `unsafe` 块，所有权转移须显式 `<-` 或深拷贝；标签契约按 §8.9 信任声明。
- 不提供 C++/JVM/CLR 的直接互操作（非目标）；C ABI 为唯一稳定边界。
- 无 `#[link]`/`#[export]` 属性与 CPU 侧内联汇编：`extern "C"` 符号由构建计划链接的 C 运行库/系统库/GPU 运行时提供；额外原生库链接声明列入后续功能 F-30，CPU 侧内联汇编列入 F-29。设备侧 `asm!` 为内置宏，仅限家族限定的设备代码（§10.6）。宏展开不得引入链接属性或 `asm!`（§2.5）。

### 9.4 程序启动、终止与静态初始化

Coral 只定义 **hosted** 执行环境：宿主操作系统提供线程、堆与文件/进程接口；不提供 C 的 freestanding 环境（非目标，§1.2）。设备代码是 hosted 程序内的受限片段（§10）。

- **入口**：运行库 `coralrt` 初始化运行时后调用 `main`。`main` 只有两种签名：`fn main()` 与 `fn main() -> Result<(), E> where E: Error`（§5.1）。程序参数与环境变量由标准库的环境接口提供，`main` 不接收 `argc/argv`。
- **静态初始化**：`const` 与 `static` 的初始化器必须是可编译期求值的常量表达式；编译器在构建期求值并写入只读数据（`static mut` 除外）。不存在运行期静态初始化、模块级执行代码或 `main` 之前的用户代码（与语法 §3.1、§9.3 一致）。
- **静态存储期**：`static` 值贯穿整个进程，只初始化一次，且**从不执行析构**；`static` 类型必须是 `Sync`（`static mut` 除外，其访问在 `unsafe` 中）。需要运行期初始化或析构的全局状态使用标准库的同步原语（如 `OnceLock`）显式管理，其 API 由标准库规范定义。定义于泛型函数或泛型 `impl` 内的 `static` 不参与单态化复制：全程序恰好一个实例，与类型实参无关。`static` 初始化器中的借用临时值生命周期延长到 `'static`（§4.4）。
- **`const` 语义**：`const` 是不带稳定地址的内联值，每次使用按值内联（允许编译器按任意次数重新物化）；对 `const` 取引用得到指向临时副本的引用，其生命周期遵循临时作用域规则，不会被隐式提升为 `'static`。含 `Drop` 类型的 `const` 允许，使用处构造的值按普通规则析构。语言不做隐式常量提升；需要 `'static` 借用时使用具名 `static` 或显式泄漏。
- **自动与临时存储期**：局部变量在声明处初始化，离开作用域按逆声明序析构（§4.4）；临时值按 §4.4 的临时作用域与生命周期延长规则析构（默认在所在语句结束时，特定借用初始化器延长到所在块）。堆分配由所有权类型管理；热重载 arena 的回收规则见 §4.5。
- **终止**：`main` 正常返回等价于退出码 0；返回 `Err(e)` 时运行库把 `e` 以 `Debug` 格式写入 stderr 并以退出码 1 结束。`main` 返回后进程终止，其他线程被终止且不执行析构；`main` 内局部值在返回前正常析构。
- **panic**：unwind 策略执行析构后以非零实现定义退出码结束；abort 策略直接终止（§7.2）。`std::process::exit(code)`（若标准库提供）立即终止，不执行析构；需要可靠清理时从 `main` 返回或使用显式作用域。
- **JIT/热重载**：不改变上述生命周期；热重载模块的卸载按 §4.5/§11 的 arena 与句柄规则回收，不触发用户静态析构。

---

## 10. 原生异构计算

### 10.1 执行模型：主机与设备

- 主机（host）：运行普通 Coral 代码的主机线程；持有设备、流、缓冲区、常量缓冲与事件，是唯一可以发起传输、launch 与同步的角色。设备代码不得调用宿主函数、进行宿主 IO 或分配宿主内存（§10.4）。
- 设备（device）：执行 kernel 的逻辑设备。kernel 按**线程（thread，一次调用实例）**并行执行；线程组成**工作组（workgroup）**，工作组组成**网格（grid）**。launch 配置给出 `grid` 与 `block` 维度；维度与工作组尺寸上限属于设备能力，launch 时按能力检查，超限报 `gpu::Error::NoSuitableDevice`（不静默截断）。v1 不支持设备侧再发起 launch（无动态并行）。
- 逻辑设备：`gpu::Device` 是执行设备的句柄，不携带厂商或后端身份；默认可移植源码中不出现后端名。
- 能力模型：`device.caps()` 返回结构化能力集合（内存空间与统一内存、工作组/分块上限、原生浮点与低精度格式、原子与异步拷贝、外部内存/事件互操作等）。能力是跨后端一致的可移植契约；具体后端家族（CUDA/ROCm/Metal/Vulkan，未来的 NPU/TPU 等）是部署实现细节（§10.5）。
- 能力需求：编译器从 kernel 使用的设备内建、数值格式、工作组配置与内存空间推导其能力需求集合；launch 时由运行期在可用设备中选择满足需求的设备，无满足者报 `gpu::Error::NoSuitableDevice`，不静默降级。工作组维度为运行期时，相应上限在 launch 时检查。
- 流（queue）：`gpu::Stream` 是设备上的 FIFO 异步命令队列；上载/下载、launch、事件记录/等待按入队顺序执行。**流内全序；不同流之间无顺序**，须经事件建立顺序。
- 事件（event）：`gpu::Event`；`let ev = stream.record_event()?; other_stream.wait_event(&ev)?;` 用于跨流与跨家族同步（§10.5 外部事件）。
- 主机-设备同步点：只有 `stream.sync()`、launch 的 `.await`（`gpu::Launch: Future`）与显式拷贝的完成点构成主机-设备同步；不存在隐式同步。流级 `sync()` 汇合其上所有命令的错误。
- 设备侧同步原语：
  - `thread::sync()`：工作组屏障，包含工作组作用域内存栅栏（release-acquire 语义），使屏障前的共享/全局写对同工作组所有线程可见；
  - `thread::fence(scope, order)`：内存栅栏，`scope ∈ {Workgroup, Device, System}`，`order ∈ {Relaxed, Acquire, Release, AcqRel, SeqCst}`；
  - `gpu::atomic::*`：原子读/写/读改写均带 `order`。顺序语义沿用 §12 的 C++20 内存模型。
  - 屏障与工作组一致操作要求控制流在工作组内一致；可静态判定的发散用法报编译错误，其余发散行为未定义（§10.4、§18.6）。
- 索引内建：`thread::global_id(axis)`（网格内全局线程号）、`thread::local_id(axis)`（工作组内线程号）、`thread::block_id(axis)`、`thread::block_dim(axis)`、`thread::grid_dim(axis)`。轴取 `0..3`，维度上限由设备能力给出。
- 运行时自动选择默认设备与默认流（按能力满足与确定性规则）；显式设备/家族选择属于底层通道（§10.6）。

### 10.2 kernel 与 launch【提案 Q8】

```coral
#[kernel]
fn vec_add(a: &DeviceSlice<f32>, b: &DeviceSlice<f32>, out: &mut DeviceSlice<f32>) {
    let i = thread::global_id(0);
    if i < out.len() {
        out[i] = a[i] + b[i];
    }
}
```

```coral
let stream = gpu::default_stream();
let n = 1 << 20;
let a = gpu::upload(&vec![1.0f32; n])?;      // 主机 → 设备
let b = gpu::upload(&vec![2.0f32; n])?;
let mut out = gpu::alloc::<f32>(n)?;
launch vec_add[grid: (4096, 1, 1), block: (256, 1, 1)](&stream, &a, &b, &mut out);
stream.sync()?;
let host = out.to_host()?;                    // 设备 → 主机
```

规则：

- `#[kernel]` 标记 GPU 入口函数：按线程执行，返回 `()` 或 `Result<(), E>`（`E: gpu::DeviceError`，§7.3；类型规格 §8.2）。
- `launch` 是关键字：可作语句（`launch 路径[grid: …, block: …](stream, args…);`，句柄被丢弃，错误在流同步时汇合），也可作表达式返回 `gpu::Launch` 句柄。`gpu::Launch` 实现 `core::future::Future<Output = Result<(), gpu::Error>>`，故 `.await` 仅在 async 上下文可用（类型规格 §3.7、§8.2）；`sync()` 为同步阻塞版本；流级 `sync` 汇合其上所有 launch 的错误。
- 设备可调用函数以 `#[device]` 标注；编译期检查调用图——内核与设备函数只允许调用 `#[device]` 函数、内联 `proc` 与设备前奏内建（含内建方法；复用标签基础设施的调用图分析）。
- 内核内可用内建：`thread::global_id(axis)`、`thread::local_id(axis)`、`thread::block_id(axis)`、`thread::block_dim(axis)`、`thread::grid_dim(axis)`、`thread::sync()`（工作组屏障兼工作组作用域栅栏，§10.1）、`thread::fence(scope, order)`（内存栅栏，§10.1）、`gpu::atomic::*`（带 `order`）。这些内建由**设备前奏（device prelude）**提供，与主机侧 `std::thread` 互不干扰。
- 家族限定内核（`#[kernel(family = …)]`）、家族限定设备函数与设备内联汇编见 §10.6。

### 10.3 内存模型与内存空间

内存空间与可访问性：

| 空间 | 主机访问 | 设备访问 | 表示（主机侧 / 设备侧） |
|---|---|---|---|
| 宿主（host） | 是 | 否 | 普通宿主内存与宿主堆；设备代码不可引用（DeviceSafe，§10.4） |
| 全局（global） | 仅经传输/映射 | 是 | `gpu::Buffer<T, Device>` / `DeviceSlice<T>` |
| 统一（unified） | 是 | 是 | `gpu::Buffer<T, Unified>`；迁移由驱动/运行时处理，语义一致，须在同步点后访问 |
| 页锁定（pinned） | 是 | 仅作传输源 | `gpu::Buffer<T, Pinned>`；用于异步传输，不映射进设备地址空间 |
| 工作组共享（shared） | 否 | 工作组内 | 内核内 `gpu::shared::<T>()` → `&mut gpu::Shared<T>`；尺寸须编译期可知 |
| 线程私有（private） | 否 | 单线程 | 普通局部变量；设备代码中的 `&T`/`&mut T` 默认为私有空间引用 |
| 常量（constant） | launch 前写 | 是（只读） | `gpu::ConstantBuffer<T>` / `&gpu::Constant<[T]>` |

类型与编译期空间检查：

- 设备引用类型携带空间：`DeviceSlice<T>`（全局）、`&gpu::Shared<T>`（工作组共享）、`&gpu::Constant<T>`（常量）；设备代码中的 `&T`/`&mut T` 默认为私有空间引用。
- 内核形参只允许设备安全类型（标量、`Copy` 聚合、`Simd`、张量视图、`DeviceSlice`、`&gpu::Constant`）；宿主引用出现在 kernel/`#[device]` 签名中报 E-TY-013。
- **主机侧不得解引用设备引用**，也不得构造 `Shared`/`Constant` 引用；`gpu::shared()` 仅可在 kernel/`#[device]` 函数内使用。违规报 E-TY-021（内存空间违规）。
- 常量内存在设备侧只读；设备代码写入报 E-TY-021。主机侧只能在 launch 前写 `ConstantBuffer`；launch 借用期内的写入由借用检查拒绝。
- 空间之间不存在隐式转换；跨空间转换仅经传输 API 或 `unsafe` 裸指针（后者正确性由程序员负责）。

可见性与一致性（顶层规则；顺序模型见 §10.1、§12）：

1. **主机 → 设备**：传输/映射操作按流序执行；同一流上随后的操作可见；跨流须事件同步。
2. **设备 → 主机**：下载完成、或统一内存上经 `System` 作用域栅栏与同步点后可见；内核执行期间主机侧直接访问被借用的缓冲区由借用检查拒绝（E-TY-020）。
3. **设备内**：同一线程访问顺序一致；工作组内经 `thread::sync()` 建立 happens-before（含共享内存）；不同工作组之间仅能经 `Device` 作用域的原子/栅栏建立 happens-before；launch 边界结合流序构成全序。
4. **常量**：launch 启动后对所有线程可见且不可变。
5. **私有**：线程私有；经 `unsafe` 裸指针跨线程传递为未定义行为（§18.6）。
6. **数据竞争**：按 §12 的 C++20 内存模型定义；冲突且无 happens-before 的并发访问是未定义行为；安全子集不可构造（仅 `unsafe` 裸指针可达）。

所有权与传输：

- 所有权适用：缓冲区的所有者析构时释放设备内存；若仍有未完成操作引用它，借用检查禁止析构（借用延伸至同步点）。
- 异步借用：launch/拷贝借用设备缓冲与常量缓冲，借用期延伸至对应 `sync`/`await`；编译器静态追踪，跨流使用时须显式同步。借用期内的主机侧直接读写由借用检查拒绝。
- 统一内存（Unified）：CPU/GPU 共享可寻址内存，迁移由驱动/运行时处理；语义一致，性能提示可用 `prefetch`。
- 页锁定主机内存：

```coral
let mut staging: gpu::Buffer<u8, Pinned> = gpu::pinned_alloc(len)?;   // 页锁定主机内存
```

### 10.4 设备侧限制（编译期强制）

内核/设备函数内**禁止**：

- 堆分配（`Box`/`Vec`/`String` 等）——仅允许共享内存与设备分配器原语；
- 动态分派（`dyn Trait`）、函数指针间接调用（受限内联场景例外见 proc）；
- 栈展开（panic → trap）、宿主侧 IO 与系统调用；
- 深拷贝（§4 的 `=` 在设备代码中仅适用于 `Copy` 类型；`Clone` 深拷贝禁止）；
- 递归（直接/间接均禁止，保证固定栈）；
- 访问未标记的设备不可达内存（如原生 CPU 堆引用）。

编译器在设备代码编译期检查以上约束（错误信息指明违规调用的来源）。此外：

- 屏障与工作组一致操作（`thread::sync()`、工作组作用域的栅栏/原子）必须由工作组内全部线程一致到达；可静态识别的发散调用报编译错误，其余发散行为未定义（§18.6）。
- `gpu::shared()` 仅内核/`#[device]` 函数内可用，尺寸编译期确定；v1 无动态共享内存。
- 常量内存在设备侧只读，写入报 E-TY-021。
- v1 不支持设备侧 launch（动态并行）。
- 家族限定设备代码与设备内联汇编的放置规则见 §10.6。

### 10.5 后端家族与多家族共存

后端是部署实现维度，不是编程接口：

- 家族映射（实现层，源码不可见）：CUDA → PTX；ROCm → AMDGPU；Vulkan → SPIR-V；Metal → AIR。面向 AI 加速器的 NPU/TPU 家族不在 v1 范围，后续扩展沿用同一能力模型（§10.7；`Coral/环境支持矩阵.md` §3.3）。
- 代码生成策略（实现层）：**策略 A**——有稳定公开 ISA/IR 路径的家族由编译器直接生成设备代码（CUDA 经 LLVM NVPTX 生成 PTX；ROCm 经 LLVM AMDGPU 生成 HSACO；Vulkan 经 LLVM SPIR-V 后端生成 SPIR-V）；**策略 B**——无公开稳定 ISA/IR 路径的家族生成厂商源码/IR 并调用厂商工具链（Metal 生成 MSL 交平台工具链，NPU/TPU 交厂商 SDK）。两种策略均由厂商运行时 API 装载与调度；策略不改变语言语义，可移植代码不感知。
- 性能上限：该模型不封顶设备性能。官方数学库可按家族/能力发布多份镜像变体（如张量核路径与通用路径），由能力索引与 JIT 形状特化选择；设备内联汇编（§10.6）与显式设备/家族选择作为受控逃逸阀保留，供库与调优代码使用。设计评估见 `Coral_编译器设计.md` §10.5。
- 构建：部署配置声明设备家族集合（`Coral.toml [device] families`、profile 或命令行），每个 kernel 为该集合内每个家族各编译一份设备镜像；AOT 产物携带镜像束并按能力索引，JIT 按实际设备补充或特化。
- 选择：主机侧只经逻辑设备、流与能力工作（§10.1）；镜像与设备按能力匹配，可移植代码无需也不应引用任何家族名。
- 多家族共存：同一进程可同时使用不同家族的设备与镜像（例如科学计算用 CUDA 家族做计算、Vulkan 家族做绘图），家族之间通过互操作资源共享数据：
  - `gpu::Buffer::export() -> gpu::ExternalResource` 导出外部内存句柄；`ExternalResource::import(&device) -> gpu::Buffer` 导入到另一家族（导入期间源缓冲的借用被持有，禁止提前释放）；
  - `gpu::Event::export() -> gpu::ExternalEvent` 提供跨家族同步（外部信号量）；未经事件同步的跨家族访问由借用检查拒绝。
- 部署事实标签：配置标签 `gpu_cuda`/`gpu_vulkan` 等表示本次构建/部署包含该家族，可同时成立；仅用于可选厂商特化代码（如 FFI 到厂商库）与工具裁剪，不构成后端选择（§8.8）。
- 跨家族数值语义一致（浮点严格模式默认）；能力差异只能通过能力查询或 `#[require_native]` 观察到。
- GPU 代码的 AOT/JIT：内核可 AOT 预编译进二进制（多家族镜像束），也可 JIT 特化（§11）。

### 10.6 底层通道与内联汇编

可移植代码不应使用本节设施；它们为性能调优、厂商库互操作与平台特性保留，且不绕过类型、借用与标签检查（显式 `unsafe` 契约除外）。

- **显式设备/家族选择**：`gpu::devices()` 枚举全部设备；`device.family() -> gpu::Family`（`Cuda`、`Rocm`、`Vulkan`、`Metal`，后续家族扩展）返回部署家族；`gpu::require_family(gpu::Family) -> Result<gpu::Device>` 按家族取设备。显式选定的设备不做跨设备自动回退；能力不满足时返回错误。家族名出现在该选择 API 与家族限定代码中，属于非可移植用法。
- **家族限定项**：`#[kernel(family = <name>)]` / `#[device(family = <name>)]` 将内核或设备函数限定到单一部署家族，仅为该家族生成镜像与参与匹配。家族限定项等价于以部署事实标签（§8.8）门控：构建集合不含该家族时该项不参与编译，引用它报名称解析错误。跨家族共存的构建可同时包含多个家族限定变体，由主机侧按 `device.family()` 选择。
- **设备侧内联汇编 `asm!`**：
  - 仅允许在家族限定的 kernel/`#[device]` 函数及其内联 `proc` 中，且必须位于 `unsafe` 块；汇编文本按该家族方言解释（CUDA→PTX、ROCm→AMDGPU 汇编；其他家族由能力表声明方言，无声明者不支持）。
  - 操作数约束（`in`/`out`/`inout`/`const`、寄存器类）与选项（`volatile` 等）由内置宏语法定义；操作数类型须满足 DeviceSafe。`asm!` 可作语句或产出值。
  - 家族能力表不声明 `inline_asm` 时，`asm!` 在该家族构建中报编译错误（E-TY-022），不静默忽略。
  - 用户宏不得生成 `asm!`（特权语法，§2.5）。
- **原生句柄**：`gpu::raw` 提供 `unsafe` 原生句柄访问（设备/流/缓冲的原生对象），家族专属转换经部署事实标签门控；不承诺可移植性。
- **厂商 FFI**：经 `#[when(gpu_cuda)]` 等部署事实标签门控的 `extern "C"` 声明直接调用厂商库；标签契约按信任规则处理（§9.3）。

### 10.7 NPU/TPU 加速器家族（策略 A：共享语法）

- **决策**：NPU/TPU 与 GPU **共享** kernel/launch/设备抽象语法（策略 A），不引入平行的"张量语言"或第二套设备语法；它们是设备家族，仅能力表与可接受内核子集不同。策略 B（按矩阵运算特点单独设计语法）被否决：会造成双前台、类型系统/DeviceSafe/标签/工具链重复，且割裂 AI 生态。
- **约束**：NPU/TPU 内核限于张量子集——`@`、`**`、逐元素算子、归约与格式转换；不使用任意指针算术、工作组屏障、异步原子等 GPU 特有构造。家族能力表声明其可接受的操作子集与张量格式/分块上限；编译器按能力推导与匹配，launch 时无满足设备报 `NoSuitableDevice`，构建期无法出镜像时给出诊断。
- **映射**：代码生成采用策略 B（厂商 SDK 工具链消费厂商 IR/源码），运行时经厂商运行时；语言接口不变。
- **范围**：NPU/TPU **不属 v1 支持计划**；SDK 选型、能力表与镜像格式在 D9 后加速器工作中冻结（`Coral/环境支持矩阵.md` §3.3、`Coral_编译器设计.md` §19）。

---

## 11. 分层编译（AOT + JIT）【提案 Q7】

### 11.1 标注

```coral
#[aot]
fn physics_step(dt: f32) { … }        // 必须 AOT

#[jit]
#[hot_reload]
mod gameplay {                        // 整个模块 JIT + 热重载
    pub fn on_tick(world: &mut World) { … }
}

#[auto]                               // 默认：由配置/剖析决定
fn ai_infer(x: &Tensor<f32>) { … }
```

- 三个属性：`#[aot]`、`#[jit]`、`#[auto]`（默认）。
- 模块级与函数级均可标注；构建 profile 可覆盖默认（如 `jit-default = true`）。
- **语义不变性**：编译层级不影响可观察语义；热重载 arena 仅适用于 `#[hot_reload]` 模块（隐含 JIT，§4.5），普通 `#[jit]` 模块不继承该约束。

### 11.2 分层与运行时特化

| 层级 | 时机 | 特点 |
|---|---|---|
| AOT | 构建期 | 完整优化、可预测、随二进制分发 |
| JIT-0 | 运行期首次加载 | 快速编译/低优化，供动态模块立即使用 |
| JIT-1 | 运行期热路径 | 优化编译 + 运行时特化 |

- 运行时特化对象：常量泛型参数、张量形状、内存对齐、CPU 特性（AVX-512 等）、分支概率、GPU 工作组尺寸。
- 特化采用 **guard + side-exit**：入口校验运行时条件，失配则跳转到通用 AOT 版本，保证正确性。
- 热重载：文件监视 → 模块重编译 → 新版本原子替换 → 旧版本在安全点（无活跃调用、句柄归零）卸载并回收 arena。
- 预热与磁盘缓存：`coral run --jit-cache` 可将机器码缓存到磁盘（以源码哈希 + 目标特性 + 工具链版本为键）。
- 剖析钩子：运行时可对 AOT 函数采样，结果用于 `#[auto]` 的函数提升为 JIT 特化版本。

### 11.3 元数据与 ABI

- 所有函数共享统一调用约定；AOT 与 JIT 代码通过注册表与 trampoline 互调。
- JIT 需要保留：序列化的 MIR、类型布局、泛型实例化信息、标签契约（供重编译/特化时重新检查；运行期不执行标签检查）、调试信息。
- 不设 GC 元数据（无 GC，§4.5）；保留栈映射与 side-exit 表。

---

## 12. 并发与并行

- 线程：`std::thread::spawn`、作用域线程 `thread::scope`；`Send`/`Sync` 自动推导；安全代码无数据竞争。
- 同步：`Mutex`、`RwLock`、`Condvar`、`Once`、原子类型（`Ordering` 显式）；通道 `mpsc`/`crossbeam` 风格。
- 数据并行：`std::parallel` 提供并行迭代器（工作量窃取调度）；`#[par]` 属性可将无副作用的 `for` 循环请求并行化（编译器验证捕获集合）。
- 异步：`async fn` / `.await`；核心库与执行器解耦；std 提供基础线程池执行器；游戏/引擎可自建帧循环执行器。类型规则（未来类型、跨 `.await` 借用、取消）见类型规格 §3.7。
- GPU 并发：多流并行、事件同步、跨设备拷贝（§10）。
- 移动语义与并发天然配合：线程间传递所有权必须 `<-` 或经共享所有权类型，数据竞争无法通过安全代码构造。

**内存模型（v1.0 定稿，v1.1 沿用）**：

- 原子类型与 `Ordering` 的顺序语义采用 C++20 内存模型（与 Rust 相同）：sequenced-before、synchronizes-with、happens-before、modification order 与 release sequence 按该模型定义；`SeqCst` 提供单一全序。
- 安全代码保证无数据竞争：并发访问同一内存位置且至少一个为写、又无 happens-before 关系，只能出现在 `unsafe` 中，并且是未定义行为（§18.6）。
- 线程创建/加入、`Mutex`/`RwLock`/`Condvar`/通道的获取与释放建立相应的同步关系；`static mut`、裸指针与 `UnsafeCell` 不豁免同步义务。
- 原子宽度的无锁性（`is_lock_free`）与可用宽度由目标决定（§18.4）；语言不保证所有原子类型在所有目标上无锁。
- 语言不提供 `volatile` 类型限定符；需要逐次易失访问时使用 `core::ptr::read_volatile`/`write_volatile`（标准库内建），它们不建立 happens-before，不能替代原子操作。
- v1 不提供 `thread_local` 存储类；线程局部状态通过显式上下文或标准库设施管理（列入 `Coral_后续功能.md` B-11）。

---

## 13. 数值类型与 AI 支持

### 13.1 数值类型

| 类别 | 类型 |
|---|---|
| 有符号整数 | `i8` `i16` `i32` `i64` `i128` `isize` |
| 无符号整数 | `u8` `u16` `u32` `u64` `u128` `usize` |
| 核心浮点 | `f16` `bf16` `f32` `f64`（标量一等类型） |
| 扩展低精度 | `Float<F: FloatFormat>`：由格式描述符参数化（FP8/FP6/FP4/TF32 等） |
| 块格式（MX，浮点） | `BlockFloat<F, N>`：每块共享一个 E8M0 缩放因子（`N` 通常为 32）；MX 整型块不在首版核心 |
| 复数 | `Complex<f32>`、`Complex<f64>`（std::math，库类型） |

**语义固定、实现自适应**：

- 每个 `Float<F>` 的语义（位宽、指数/尾数字段、偏置、舍入、次正规数、NaN/Inf、饱和行为）由格式描述符 `F` 唯一确定，在所有目标上一致；设备差异只影响实现方式，不改变任何可观察结果。
- 默认允许软件模拟：目标有原生指令时生成原生指令，没有时由编译器插入软件模拟序列——更慢，但语义不变；不做逐设备语义适配。
- `#[require_native]`（函数/kernel 级）：被使用的低精度格式在目标上缺少原生支持时编译报错，避免无提示的性能陷阱。
- 能力查询：`core::float::is_native::<F>() -> bool` 是编译期常量，可用于 `assert`（§8.5）；条件编译使用目标能力标签 `target_has_f16`、`target_has_bf16`、`target_has_fp8`、`target_has_fp4`（§8.8）。
- 内置格式描述符（`core::float`）：`f16`、`bf16`、`f32`、`f64`（同时是标量类型，`f32` ≡ `Float<f32>` 等）、`f8e4m3`、`f8e5m2`、`f6e2m3`、`f6e3m2`、`f4e2m1`、`tf32`；MX **浮点**块格式（`mx_fp8e4m3`、`mx_fp6e3m2`、`mx_fp4e2m1`、`mx_bf16` 等）表示为 `BlockFloat<F, 32>`。MX 整型块（`mx_int8`）不属于 `Float<F>`/`BlockFloat` 家族，首版不提供核心支持（列入 `Coral_后续功能.md`）。
- 开放扩展：`FloatFormat` 是普通 trait；尚未收录的新硬件格式可作为库类型实现该 trait，立即用于 `Float<F>`，无需修改编译器。
- 字面量与转换：`f16`/`bf16` 有后缀字面量（`0.5f16`、`0.25bf16`）；扩展格式经 `as` 转换或 `Float::<F>::from_f64` 构造。不同格式间的算术必须显式转换，窄化转换按格式描述符的舍入与饱和规则执行。
- 复数字面量：虚部后缀 `j`（`2j`、`2.0f32j`）；`1+2j`、`1.5-2.5j` 为复数字面量。组件类型由显式后缀统一，缺省 `{float}` → `f64`；`+`/`-` 的字面量定型仅适用于字面量操作数，不对一般值做隐式转换（§2.4、§6.2）。

```coral
use core::float::{Float, f8e4m3, f4e2m1, BlockFloat};

fn quantize_weights(w: &[f32]) -> Vec<Float<f8e4m3>> {
    w.iter().map(|x| *x as Float<f8e4m3>).collect()
}

#[require_native]                      // 目标无 FP8 原生支持则编译报错
fn fp8_kernel(x: &[Float<f8e4m3>]) -> Float<f8e4m3> { … }

type MxBlock = BlockFloat<f4e2m1, 32>; // 每 32 个元素共享一个 E8M0 缩放
```

- `f16`/`f32`/`f64` 采用严格 IEEE-754 语义，`bf16` 与扩展格式严格按其格式描述符；`#[fast_math]`（函数/模块级）显式放宽（允许重结合等），默认关闭，且不改变格式描述符定义的位级表示。
- 整数溢出规则见 §6.1。

**浮点模型（v1.0 定稿，v1.1 沿用）**：

- `f16`/`f32`/`f64` 分别为 IEEE 754 binary16/binary32/binary64；`bf16` 为 1 位符号、8 位指数、7 位尾数的格式描述符。默认舍入为 roundTiesToEven；语言不暴露动态舍入模式、浮点异常标志或陷阱，编译器可以假定默认环境。
- 严格模式（默认）下每个基本运算只舍入一次；不把 `a * b + c` 收缩为 FMA，除非显式调用 `mul_add`；次正规数按格式保留（目标无硬件支持时软件模拟）。`#[fast_math]` 可允许重结合、FMA 收缩、倒数近似与 flush-to-zero，具体集合由工具链文档固定；它只适用于 `f16`/`bf16`/`f32`/`f64`，不适用于 `Float<F>`/`BlockFloat<F, N>`，也不得改变格式描述符的位级表示。
- NaN：任一 NaN 输入产生 NaN；NaN 的符号、负载与传播不承诺；比较除 `!=` 外均为 false。±0、±∞ 与次正规数遵循 IEEE 754。
- 基本算术与转换在同一格式、同一严格模式下要求跨目标位级一致；超越函数（`exp`/`sin` 等）由 `std::math` 规范给出精度上界，不承诺跨实现位级一致。
- 复数为库类型 `Complex<f32>`/`Complex<f64>`；其算术遵循 IEC 60559 的复数约定（含符号零、NaN 与分支割线），细节由 `std::math` 规范定义（§14.1、`Coral_后续功能.md` S-05）。

### 13.2 SIMD

```coral
use std::simd::Simd;

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = Simd::<f32, 8>::splat(0.0);
    // 编译器自动向量化 且在需要时使用显式 SIMD 块
    …
}
```

- `Simd<T, N>`：N ∈ {2,4,8,16,32,64}；逐元素运算与归约；与标量数组互转。
- 自动向量化默认开启（严格浮点模式下保守）；`#[vectorize]` 提示可强制尝试。

### 13.3 张量与矩阵

```coral
use std::tensor::Tensor;

// 形状静态化：编译期检查
fn softmax<const N: usize>(x: &Tensor<f32, [N]>) -> Tensor<f32, [N]> {
    let m = x.max();
    let e = (x - m).exp();
    e / e.sum()
}

fn main() {
    let logits = Tensor::from([2.0f32, 1.0, 0.1]);
    let probs = softmax(&logits);
    println!("{}", probs);
}
```

- `Tensor<T, Shape, Space>`：`Shape` 支持常量维度列表（`[B, C, H, W]`）或动态维度；`Tensor<T>` 是内建简写，等价 `Tensor<T, Dynamic, Host>`（不是用户默认参数）。
- 运算：逐元素（`+ - * / **`，NumPy 广播规则，形状静态或运行期检查）、矩阵乘 `@`（批量化 matmul）、归约、变形（reshape/transpose）、切片视图。
- 混合精度：`matmul` 支持任意浮点输入格式（`f16`/`bf16`/`Float<F>`/`BlockFloat<F, N>`）+ `f32` 或更高精度累加（API 显式指定累加类型）；窄格式遵循 §13.1 的"语义固定、实现自适应"规则。
- 实现：张量算子编译为内建 kernel 或调用库内核；可 JIT 特化（§11.2 形状特化）。
- 自动微分不进入语言草案（生态库范畴）。

---

## 14. 标准库与工具链

### 14.1 库分层

| 层 | 内容 | 备注 |
|---|---|---|
| `core` | 基础类型、trait、`Option`/`Result`、迭代器、数学内建、浮点格式描述符（`core::float`） | **设备安全子集**：可在 kernel 中使用 |
| `std` | 集合、字符串、IO、文件、并发、异步基础、`Error`、`f64` 常量 | 仅主机 |
| `std::math` | 数学函数、`Complex<f32>`/`Complex<f64>`、数值常量 | 复数与标量数学（§13.1） |
| `std::linalg` | 矩阵/向量线性代数、`matrix_power`、`dot` 等 | 与 `@`/张量配合（§6.2、§13） |
| `std::gpu` | 设备发现、缓冲区、流、事件、launch 支持、设备错误、显式设备选择 | §10、§10.6 |
| `std::tensor` | 张量、形状、低精度格式、算子 | §13 |
| `std::simd` | 可移植 SIMD | §13 |
| `std::parallel` | 并行迭代器、任务作用域 | §12 |
| `test` | `#[test]`、断言宏、基准工具 | |

- **规范范围**：本草案固定库分层、命名空间、语言内建类型/算子与安全边界；各库的完整 API 签名与语义由配套《Coral 标准库规范》冻结（S-05，`Coral_后续功能.md` 附录 A）。库 API 不得削弱语言保证：安全 API 必须保持内存安全与标签健全性；`core` 的设备安全子集还必须满足 §10.4。
- 示例中的库 API 为示意；未在标准库规范中出现的项不构成 v1 的兼容性承诺。

### 14.2 工具链【提案 Q13】

| 工具 | 职责 |
|---|---|
| `coralc` | 编译器：解析、签名检查与局部推断、借用检查、标签分析、代码生成（LLVM / Cranelift / GPU 后端） |
| `coral` | 构建与包管理：依赖、profile、标签配置、增量构建、JIT 缓存、热重载运行 |
| `coralfmt` / `coral-lsp` / `coraldoc` | 格式化 / 语言服务 / 文档 |
| `coraltest` | 测试运行器（单元、集成、GPU 测试） |

### 14.3 编译器流水线（概览）

1. 解析 → AST（先做 `#[when]` 条件编译裁剪）
2. 名称解析与模块图
3. 标签声明收集（DAG 校验）
4. 签名检查与函数体局部类型推断（HM 约束 + trait 求解；`proc` 按调用点推断）
5. 借用/生命周期区域推断
6. 标签数据流分析（在 4/5 的结果上进行；`#` 检查与契约在此检查）
7. 单态化决策与 MIR 生成
8. 代码生成：CPU AOT → LLVM；JIT → Cranelift；GPU → PTX/SPIR-V/Metal/AMDGPU
9. 链接、元数据打包（JIT 所需的 MIR/类型信息）

### 14.4 运行库

`coralrt`：启动、panic 运行时、线程与异步基础、GPU 设备管理、JIT 引擎与热重载加载器、剖析钩子。无 GC。

---

## 15. 综合示例

### 15.1 示例：带标签校验的图像处理管线

```coral
// main.coral
use std::gpu;

// ascending / descending / sorted / dirty 为 prelude 内置标签，无需（也不可）在此声明

fn read_user_input() -> String with dirty { /* 宿主绑定：信任边界处声明契约 */ }

fn parse_dims(input: String with dirty) -> (u32, u32) without dirty {
    let cleaned = input.trim();
    let parts: Vec<&str> = cleaned.split('x').collect();
    if parts.len() != 2 { panic!("bad dims: {}", input); }
    (parts[0].parse().unwrap(), parts[1].parse().unwrap())
}

// 设备可调用小函数：proc + device
#[device]
proc clamp_u8(x: f32) -> u8 {
    let v = x.max(0.0).min(255.0);
    v as u8
}

#[kernel]
fn sobel(gray: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<u8>, w: u32, h: u32) {
    let x = thread::global_id(0);
    let y = thread::global_id(1);
    if x >= w || y >= h { return; }
    if x == 0 || y == 0 || x + 1 >= w || y + 1 >= h {
        out[(y * w + x) as usize] = 0;
        return;
    }
    let at = |xx: u32, yy: u32| (yy * w + xx) as usize;
    let gx = -gray[at(x - 1, y - 1)] + gray[at(x + 1, y - 1)]
             - 2.0 * gray[at(x - 1, y)] + 2.0 * gray[at(x + 1, y)]
             - gray[at(x - 1, y + 1)] + gray[at(x + 1, y + 1)];
    let gy = -gray[at(x - 1, y - 1)] - 2.0 * gray[at(x, y - 1)] - gray[at(x + 1, y - 1)]
             + gray[at(x - 1, y + 1)] + 2.0 * gray[at(x, y + 1)] + gray[at(x + 1, y + 1)];
    out[at(x, y)] = clamp_u8((gx * gx + gy * gy).sqrt());
}

#[aot]
fn main() -> Result<(), gpu::Error> {
    let input = read_user_input();            // dirty +
    let (w, h) = parse_dims(<- input);        // 移动并解析；数值为派生新值，不携带 dirty

    let stream = gpu::default_stream();
    let gray = gpu::upload(&vec![0.0f32; (w * h) as usize])?;
    let mut edges = gpu::alloc::<u8>((w * h) as usize)?;

    let job = launch sobel[grid: ((w + 15) / 16, (h + 15) / 16, 1), block: (16, 16, 1)]
        (&stream, &gray, &mut edges, w, h);
    job.sync()?;
    let host = edges.to_host()?;

    println!("{} edge pixels", host.iter().filter(|e| **e > 0).count());
    Ok(())
}
```

要点：`parse_dims` 消耗字符串并声明返回 `without dirty`（数值为派生值，不携带污点）；设备代码仅用 `#[device]`/`proc` 内联函数；launch 语法与错误汇合；发布构建下整条管线 AOT。

### 15.2 标签系统的单元测试风格示例

```coral
#[test]
fn fragile_sorted_is_invalidated_by_swap() {
    let mut v = vec![1, 2, 3, 4];
    v#ascending;
    v.swap(0, 3);
    // v#sorted;            // 反例：此处应编译失败（测试运行器可用 compile_fail 指令标注）
}

#[test]
fn infectious_dirty_spreads_on_copy() {
    // 假设存在 fn tainted_input() -> String with dirty;
    let src = tainted_input();
    let dst = src;          // 深拷贝 → dirty 传染
    dst#dirty;
}

#[test]
fn sorted_survives_deep_copy() {
    let v = [1, 2, 3, 4];
    let w = v;              // ascending/descending 为 fragile infectious → 深拷贝保留
    w#sorted;
}
```

---

## 16. 设计取舍与已决问题

### 16.1 已知取舍

| 取舍 | 理由与代价 |
|---|---|
| 默认深拷贝（`=`），移动须 `<-` | 语义显式、性能代价可见；代价是源码更啰嗦（与 Rust 相反）。临时值接管规则缓解常见初始化场景 |
| 生命周期标注可省略（Rust 式） | 签名可标注 `'a`，无歧义处按省略规则不写；函数体内区域推断。代价是编译器与错误信息更复杂（可接受） |
| 低精度"语义固定、实现自适应" | 一套代码跨设备结果一致；代价是无原生支持的目标走软件模拟（更慢，可用 `#[require_native]` 拒绝） |
| 签名显式 + 函数体局部推断（Q4=B） | 接口自文档、错误定位稳定；代价是签名比全推断略啰嗦（可接受） |
| 单态化 | 零成本抽象；代价是编译时间与二进制膨胀 |
| 标签系统为一等公民 | 强大且可组合；代价是学习曲线陡峭、实现复杂（可接受） |
| 无 GC | 性能可预测；代价是共享所有权需显式 `Rc/Arc` |
| 非目标明确 | 不分散精力；代价是 Web/嵌入式生态缺席 |

### 16.2 问答裁定（question_1 / question_2）

| 编号 | 问题 | 裁定 |
|---|---|---|
| Q1 | JIT 内存管理 | 统一所有权 + 热重载 arena（§4.5） |
| Q2 | GPU 错误处理 | Result + 线程退出 + 错误槽（§7.3） |
| Q3 | `=`/`<-` 细则 | 见 §4.1 R1–R7（`=` 对无 Copy/Clone 报错；复合赋值经 `*Assign`；R6 运算符绑定；R7 移动赋值） |
| Q4 | 生命周期/推断范围 | 签名显式、函数体内推断、生命周期可标注并按 Rust 式规则省略（§3.3、§4.3） |
| Q5 | 标签系统细则 | 后缀 `e#φ` 检查表达式、编译期 `assert`、`trust`/`#[trusted]`；内置标签表见 §8.2（§8 全章） |
| Q6 | 运算符约定 | `**` 右结合优先于负号；`@` 逐元素/矩阵严格区分（§6） |
| Q7 | AOT/JIT 标注 | `#[aot]`/`#[jit]`/`#[auto]`（§11） |
| Q8 | GPU 语法 | `#[kernel]` + `launch` 语句/表达式（§10.2） |
| Q9 | proc 语义 | 强制内联、不可递归、类型标注可省略（§5.2） |
| Q10 | panic 策略 | unwind 默认、可配置 abort（§7.2） |
| Q11 | 宏系统 | 仅声明宏 + 派生（首版） |
| Q12 | 标准库范围 | core/std/gpu/tensor/simd/parallel/test（§14） |
| Q13 | 命名与语言 | 中文草案、`coralc`/`coral`/`.coral`（§14） |
| Q14 | fragile 失效后的状态 | 失效为不确定 `?`（§8.4、§8.6） |
| Q15 | 标签检查与 trust | 后缀 `e#φ` 表达式、编译期 `assert`、非 unsafe `trust`、可打标签对象白名单（§8.2–§8.5、§8.9） |
| Q16 | proc 类型标注省略 | 调用点推断 + 单态化 + E-TY-012（§5.2） |
| Q17 | R6 运算符绑定 | 运算符为方法糖；按值参数深拷贝/显式移动；引用参数自动借用；移动赋值写 `A <- B`（§4.1、§6.2） |
| Q18 | 包管理器范围 | A：最小包管理器；git/path 依赖 + 离线构建（§9.2） |

### 16.3 路线图

1. v0.1 草案 + 第 1 轮问答（已完成）。
2. v0.2：按第 1 轮答复修订草案；标签规格 v0.2（已完成）。
3. v0.3–v0.3.2：按 review_1 与第 2 轮答复修订草案，并完成两处勘误（已完成；类型规格 v0.3、语法 v0.2 均已通过评审）。
4. v0.3.3–v0.3.7（当前）：全文档一致性审校（`Coral_一致性审校报告.md`）、后续功能清单（`Coral_后续功能.md`）与示例程序集（`Coral_示例.md`）；v0.3.5 按 T7 review_1 将 `fragile`+`infectious` 组合提前纳入 v1（标签规格 v0.4）；v0.3.6 按 T8 review_1 在关键字表补入 `break`；v0.3.7 按 T8 review_2 将契约子句关键字统一为 `break`（与循环控制共用，按位置区分）。
5. v0.4：示例程序集（`Coral_示例.md`）。
6. v0.5：编译器架构细化（`Coral_编译器设计.md`）与原型骨架。
7. v1.0：语言规范冻结；v1.1：按 Rust Reference 复查修订（当前评审基线）。

---

## 17. 语法速查表

```coral
// —— 声明 ——
fn f(a: i32) -> i32 { a }                 // 普通函数
fn longest<'a>(x: &'a str, y: &'a str) -> &'a str { ... }  // 生命周期标注（可省略）
proc g(x: f32) -> f32 { x * 2.0 }         // 保证内联、禁递归
#[kernel] fn k(...) { ... }               // GPU 内核
#[device] fn d(...) { ... }               // 设备可调用
#[aot] #[jit] #[auto]                     // 编译分层（默认 auto）
#[hot_reload]                             // 模块热重载（隐含 JIT）
macro square { ($x:expr) => { $x * $x }; }    // 声明宏（首版）
tag sorted fragile infectious = ascending | descending;  // 内置标签的预声明形态：写入失效 + 深拷贝保留
tag dirty infectious;                                     // （内置标签由 prelude 预声明，用户重定义报 E-TAG-001）
const N: usize = 16;
static LIMIT: u32 = 1024;
struct S { x: f64 }
enum E { A, B(i32) }
union U { i: u32, f: f32 }                // 仅 FFI 场景
trait T { fn m(&self); }
impl T for S { fn m(&self) { ... } }
type Alias = Vec<f64>;
mod m;  use m::x;
extern "C" { fn host_fn(x: i32); }

// —— 绑定与移动/拷贝 ——
let a = expr;      // 深拷贝或临时值接管
let b <- a;        // 移动
let mut c = expr;  // 可变绑定
a <- b;            // 移动赋值
a = b;             // 深拷贝赋值
a += 1;            // 复合赋值（经 *Assign 的 &mut self，不复制接收者）

// —— 类型与标签 ——
let v: Vec<i32> with sorted = ...;
let q: Float<f8e4m3> = x as Float<f8e4m3>; // 扩展低精度：语义固定、实现自适应
let z = 1.0 + 2.5j;                        // 复数字面量（Complex<f64>；j 为虚部后缀）
fn bs(arr: &[i32] with sorted) -> Option<usize> { … }
fn clean(s: String with dirty) -> String without dirty { … }
fn sort(v: &mut Vec<i32>) ensures v: ascending { … }
fn stable_append(v: &mut Vec<i32>, x: i32) preserves v: ascending { … }  // 条件保持
fn scramble(v: &mut Vec<i32>) break v: sorted { … }                      // 保证不保持
let checked = v#sorted;                    // 编译期标签检查，返回操作数本身
assert N % 2 == 0;                         // 编译期常量断言（N 为常量泛型）
assert!(v.len() > 0);                      // 运行期断言宏
trust v: sorted;                           // 标签信任声明（非 unsafe，局部）
#[trusted] fn asm_sort(v: &mut Vec<i32>) ensures v: ascending;  // 整体信任声明的契约

// —— 控制流 ——
do {
    let frame = render_frame();
    present(&frame);
} while !frame.needs_reset();              // 条件在循环体作用域内求值（可见 frame）

// —— 运算符 ——
a @ b      // 矩阵乘（点积用 std::linalg::dot）
a ** b     // 幂（右结合；标量幂 / 张量逐元素）
a * b      // 逐元素乘
&x &mut x  // 借用
*x         // 解引用
<- x       // 表达式内移动

// —— 异构 ——
launch k[grid: (gx, gy, gz), block: (bx, by, bz)](&stream, &a, &mut out);
let id = thread::global_id(0);
thread::sync();

// —— 条件编译 ——
#![tags(experimental)]
#[when(experimental & !profile_release)]
mod preview;

// —— 错误处理 ——
let v = fallible()?;                       // CPU：From 转换
return Err(gpu::KernelError::Bad);         // GPU 内核：线程退出 + 错误槽
```

---

## 附录 A：EBNF 节选

> 本附录仅示意语言形状；完整、权威的产生式（含 `mut`、内层属性、`UnionDecl`、模式等）见 `Coral_语法.md`。

```ebnf
Program      := { Item } ;
Item         := { Attr } ( FnDecl | ProcDecl | StructDecl | EnumDecl
                | TraitDecl | ImplBlock | ModDecl | UseDecl | TagDecl | ConstDecl
                | StaticDecl | TypeAlias | ExternBlock | MacroDecl ) ;

Attr         := "#" "[" AttrBody "]" | "#!" "[" AttrBody "]" ;
AttrBody     := IDENT [ "(" TokenTree ")" ] ;

FnDecl       := "fn" IDENT [ Generics ] "(" [ Params ] ")" [ "->" Type ]
                [ Contract ] [ WhereClause ] Block ;
ProcDecl     := "proc" IDENT [ Generics ] "(" [ Params ] ")" [ "->" Type ]
                [ Contract ] [ WhereClause ] Block ;
Params       := Param { "," Param } [ "," ] ;
Param        := [ "mut" ] Pattern ":" Type ;

Generics     := "<" GenericParam { "," GenericParam } ">" ;
GenericParam := Lifetime | IDENT [ ":" TraitBounds ] | "const" IDENT ":" Type ;
Lifetime     := "'" IDENT | "'static" | "'_" ;

Contract     := Clause { ";" Clause } ;
Clause       := ( "ensures" | "preserves" | "break" ) ContractItem { "," ContractItem } ;
ContractItem := IDENT ":" TagExpr ;

TagDecl      := "tag" IDENT { TagMod } [ "=" TagExpr ] ";" ;
TagMod       := "fragile" | "infectious" ;
TagExpr      := TagOr ;
TagOr        := TagAnd { "|" TagAnd } ;
TagAnd       := TagDiff { "&" TagDiff } ;
TagDiff      := TagNot { "-" TagNot } ;
TagNot       := "!" TagNot | TagAtom ;
TagAtom      := IDENT | "(" TagExpr ")" ;

MacroDecl    := "macro" IDENT "{" MacroArm { MacroArm } "}" ;
MacroArm     := "(" TokenTree ")" "=>" "{" TokenTree "}" ;

Type         := BaseType [ ( "with" | "without" ) TagExpr ] ;
BaseType     := "&" [ Lifetime ] [ "mut" ] BaseType
              | "[" Type [ ";" ConstExpr ] "]"
              | "(" [ Type { "," Type } ] ")"
              | "fn" "(" [ Type { "," Type } ] ")" [ "->" Type ]
              | "dyn" TraitBounds
              | "impl" TraitBounds
              | "!" | "_"
              | Path [ "<" GenericArgs ">" ] ;

Stmt         := LetStmt | AssignStmt | ConstAssertStmt | TrustStmt | LaunchStmt
              | DoWhileStmt | ExprStmt | Item | Block | ReturnStmt | BreakStmt | ContinueStmt ;
LetStmt      := "let" Pattern [ ":" Type ] ( "=" | "<-" ) Expr ";" ;
AssignStmt   := Place ( "=" | "<-" | CompoundOp ) Expr ";" ;
DoWhileStmt  := [ "'" IDENT ":" ] "do" Block "while" Expr ";"  (* 条件在循环体作用域内求值 *) ;
ConstAssertStmt := "assert" Expr ";"             (* 编译期可求值布尔 *)
TrustStmt    := "trust" Place ":" TagExpr ";"    (* 标签信任声明，非 unsafe *)
LaunchStmt   := "launch" Path "[" LaunchConfig "]" "(" [ Expr { "," Expr } ] ")" ";" ;
LaunchConfig := "grid" ":" Expr "," "block" ":" Expr ;

Expr         := AssignExpr ;
AssignExpr   := RangeExpr [ ( "=" | "<-" | CompoundOp ) AssignExpr ] ;
                (* 禁止 "= <-"：移动赋值本身写作 "<-"（R7） *)
RangeExpr    := OrExpr [ ( ".." | "..=" ) OrExpr ] ;
OrExpr       := AndExpr { "||" AndExpr } ;
AndExpr      := CmpExpr { "&&" CmpExpr } ;
CmpExpr      := BitOrExpr { CmpOp BitOrExpr } ;
BitOrExpr    := BitXorExpr { "|" BitXorExpr } ;
BitXorExpr   := BitAndExpr { "^" BitAndExpr } ;
BitAndExpr   := ShiftExpr { "&" ShiftExpr } ;
ShiftExpr    := AddExpr { ( "<<" | ">>" ) AddExpr } ;
AddExpr      := MulExpr { ( "+" | "-" ) MulExpr } ;
MulExpr      := CastExpr { ( "*" | "/" | "%" | "@" ) CastExpr } ;
CastExpr     := UnaryExpr [ "as" Type ] ;
UnaryExpr    := ( "-" | "!" | "*" | "&" | "&" "mut" | "<-" ) UnaryExpr | PowExpr ;
PowExpr      := PostfixExpr [ "**" UnaryExpr ] ;     (* 右结合；指数侧允许一元前缀 *)
PostfixExpr  := Primary { "." IDENT | "(" [ ExprList ] ")" | "[" Expr "]"
                | "?" | ".await" | "#" TagNot } ;
TagAtom      := IDENT | "(" TagExpr ")" ;
Primary      := Literal | Path | "(" Expr ")" | Block | IfExpr | MatchExpr
              | LoopExpr | ClosureExpr
              | "launch" Path "[" LaunchConfig "]" "(" [ ExprList ] ")" ;

(* 词法：注释 // 与 /* */；标识符含非 ASCII；字面量见 §2.4 *)
```

---

## 18. 规范符合性、可移植性与实现限制

### 18.1 实现符合性与诊断

- 符合 Coral v1.1 的实现必须：
  1. 接受所有满足本规范静态规则、未超出 §18.5 最低限制且资源充足的程序，并按本规范执行；
  2. 对任何违反语法或静态语义规则的程序产生至少一条诊断，不静默接受；
  3. 保证安全子集（不含 `unsafe`）不产生未定义行为（§18.6），所有运行期错误以 panic、`Result` 或设备错误槽报告；
  4. 诊断使用稳定的 `code` 与 `message_id` + 类型化参数；本地化文本不是规范的一部分，由语言包渲染（与编译器设计 §15.1/§15.2 一致）。
- **执行环境 profile**：Coral 仅定义 hosted 环境（§9.4）。AOT 是必备能力；JIT 与 GPU 后端是可选的实现能力。缺少 JIT 的实现必须拒绝 `#[jit]`/`#[hot_reload]`（报构建错误），不得静默改为 AOT；缺少 GPU 后端的实现必须拒绝 `#[kernel]`/launch（报构建错误）。
- **扩展**：实现可增加库、属性或内建，但不得改变符合程序的可观察行为；扩展属性必须使用带命名空间的 `AttrPath`（如 `#[vendor::hint]`），未在本规范列出的无命名空间属性是错误（语法 §3.2）。程序不得依赖扩展才能符合本规范。
- **严格符合程序**：只使用 v1 规范特性、不依赖 §18.4 的实现定义行为（除非通过显式目标标签/查询选择）、不超出 §18.5 最低限制、且不包含会违反 §18.6 的 `unsafe` 代码。严格符合程序在同一目标 ABI/profile 的符合实现上具有相同的可观察行为；调度、地址、诊断文本以及库 API 明确声明为不确定的结果除外。
- 诊断的分类与严重级别由实现决定，但静态错误不得降级为警告；`-Z` 等实验开关不承诺稳定，不进入发布构建的符合性声明。

### 18.2 翻译模型与独立编译

1. 源文件按 UTF-8 解码并规范化换行（§2.1），做词法分析。
2. 语法分析构建 AST；语法错误必须诊断。
3. 条件编译：按文件标签、`#[when]` 与构建配置裁剪项（§8.8）；配置在编译开始时确定，不读取宏展开结果。
4. 声明宏展开：纯 token 变换、受预算约束（§2.5）；展开结果重新解析并接受全部检查。
5. 名称解析、模块图、类型/借用/标签/设备检查、单态化、MIR 与代码生成。
6. 链接与运行时装配；AOT/JIT/GPU 只影响代码生成时机，不改变语义（§11）。

- **独立编译**：包是独立编译与分发的单位；跨包接口以显式签名摘要传递（类型规格 §6.7），不依赖文本包含或预处理器。函数体类型推断是局部的（Q4=B），因此包可分别编译；跨包 `proc`/泛型/`#[inline]` 通过摘要携带 MIR 体实现优化（编译器设计 §11.2）。
- **确定性**：同一源码、依赖、配置与工具链必须产生相同的诊断集合与可观察行为；代码布局、JIT 缓存与并行调度不得改变程序语义（编译器设计 §4.4）。
- 条件编译裁剪掉的项不参与名称解析、类型/标签检查或代码生成；其源码仍保留供 IDE 与诊断使用（编译器设计 §5.3）。

### 18.3 对象表示、布局与存储期

- **标量表示**：`i8`…`i128`/`u8`…`u128` 为固定宽度的二进制补码整数；`isize`/`usize` 为指针宽度（32 或 64 位，§18.4）。`bool` 1 字节（0/1）；`char` 4 字节 Unicode 标量值。`f16`/`f32`/`f64` 为 IEEE 754 binary16/32/64；`bf16` 为格式描述符。
- **字符与字符串**：`str`/`String` 保证合法 UTF-8；`char` 是 Unicode 标量值；任意字节使用 `[u8]`/`Vec<u8>`。语言不依赖 locale；源码标识符在比较前 NFC 规范化（§2.3）。
- **布局**：除 `#[repr(C)]` 与外设/设备接口外，字段顺序、填充、判别式大小、niche 优化与枚举布局均不承诺；`size_of`/`align_of` 反映实现布局。`#[repr(C)]` 结构体/联合体按目标 C ABI 布局；`#[repr(C)]` 且无负载的枚举映射为 C `int`，带负载枚举不是 FFI-safe（类型规格 §9）。零大小类型大小为 0、对齐为 1。v1.1 仅定义 `#[repr(C)]`；`repr(transparent)`/`repr(packed)`/`repr(align)`/`repr(u8)` 等修饰与枚举判别式语法均不提供（后续功能 F-06/F-36），写出即报错。
- **字节序**：多字节标量的内存字节序由目标定义（§18.4）；语言算术与比较与字节序无关；跨 FFI 或按字节解释内存时必须匹配目标字节序。
- **存储期**：自动（局部/临时）、静态（`static`）、分配（堆）与热重载 arena（§4.5）。v1 无线程局部存储期（B-11）。静态值只初始化一次且从不析构（§9.4）。
- **指针与胖指针**：引用、裸指针、切片（ptr+len）与 `dyn`（ptr+vtable）的表示由目标 ABI 定义；裸指针解引用须满足对齐、来源、生命周期与别名规则，否则是未定义行为（§18.6）。
- **可变性与初始化**：安全代码中不存在未初始化读取、悬垂引用或无效 `bool`/`char`/枚举值；这些只能通过 `unsafe` 构造，且必须由程序员保证有效。`union` 仅用于 FFI，字段访问须在 `unsafe` 中。v1 不支持 C 位域与柔性数组成员；C 互操作使用显式访问器或字节缓冲（类型规格 §9）。
- **易失访问**：语言无 `volatile` 限定符；`core::ptr::read_volatile`/`write_volatile` 提供逐次访问，不建立同步（§12）。

### 18.4 实现定义行为

实现必须在可移植性文档中记录以下选择；程序依赖这些选择时属于目标相关程序，不是严格符合程序：

| 项目 | 说明 |
|---|---|
| `isize`/`usize` 与指针宽度 | 32 或 64 位 |
| 目标字节序 | 大端/小端/其他 |
| 非 `repr(C)` 布局 | 字段顺序、填充、判别式、niche、枚举大小 |
| `repr(C)` 枚举的判别式 | 目标 C ABI 的 `int` 宽度与符号 |
| 原生低精度格式 | 哪些 `Float<F>` 有原生指令；软件模拟的精度必须符合描述符 |
| 原子无锁性 | 各宽度 `is_lock_free`；是否提供 128 位原子 |
| panic 退出码 | 非零值；运行库文档记录（建议 101） |
| 栈与递归 | 默认线程栈大小、栈溢出行为（abort/trap）、递归深度上限 |
| OOM | 分配失败默认 abort；可失败分配 API 由标准库规范定义 |
| 符号与链接 | 内部 mangling、`#[no_mangle]` 符号名、动态库搜索规则 |
| JIT/热重载 | 是否可用、缓存位置、调试支持；不影响语义 |
| GPU | 可用后端、设备限制、工作组大小、内存空间大小、错误收集模式 |
| 环境接口 | 程序参数/环境变量的编码与可用性（标准库） |
| 文件与时间 | 文件系统、时钟、随机源的错误与精度（标准库） |
| 诊断渲染 | 语言包、回退语言、终端宽度与颜色；不影响诊断的 code/message_id |
| 目标标签 | `target_*` 配置标签的取值集合（§8.8） |

### 18.5 最低实现限制

符合实现至少保证以下限制；超出时必须以诊断拒绝，不得静默截断或产生不确定结果。实现可以提高限制并在文档中记录。

| 构造 | 最低保证 |
|---|---|
| 标识符长度 | 255 个 Unicode 标量值 |
| 字符串字面量 | 65,535 字节 UTF-8 |
| 块/表达式嵌套 | 256 层 |
| 函数参数 | 256 个 |
| 元组元素 | 256 个 |
| 结构体字段/枚举变体 | 4,096 个 |
| 每项泛型参数 | 64 个 |
| 每项 trait 约束 | 64 个 |
| 模块路径段 | 256 段 |
| 标签表达式原子 | 256 个 |
| 每个值/类型携带的标签 | 256 个 |
| 宏展开嵌套深度 | 128 层 |
| 每项宏展开次数 | 10,000 次 |
| 常量求值 | 1,000,000 步（或等价的燃料） |

- 单态化实例数、trait 求解深度、借用区域与标签分析规模的上限由实现设定；超限必须给出具体实例链或依赖链的诊断（E-TY-010、E-TY-007 等），不得崩溃。
- 资源耗尽（内存、磁盘、时间）导致的失败不是语言错误；编译器必须报告失败原因，且不产生可分发产物。

### 18.6 未定义行为

- **安全子集无未定义行为**（不含 `unsafe` 块）。安全操作都有定义：整数溢出按 §6.1（debug panic/release 回绕），整数除零/余零与 `MIN / -1` panic，浮点运算按 §13.1 的 IEEE 语义（含 ±∞/NaN），越界索引 panic，`?`/`unwrap` 等按库语义，UTF-8 与枚举值由类型系统保证有效。
- `unsafe` 代码可以产生未定义行为；编译器可假定程序不包含 UB 并进行优化。以下为使程序无效的典型行为（类型规格 §3.9 给出完整清单）：
  1. 解引用空、悬垂、越界、未对齐或来源无效的裸指针；
  2. 创建/持有不满足对齐、生命周期或别名规则的引用；在 `&T` 存在时修改其指向内存（`UnsafeCell` 除外），或同时持有冲突的 `&mut T`；
  3. 非原子并发访问发生数据竞争（§12）；
  4. 读取未初始化内存，或通过 `unsafe` 构造无效的 `bool`/`char`/枚举/引用/`NonZero` 值、无效 UTF-8 的 `str`/`String`，以及元数据与指针不匹配的宽指针（切片长度、`dyn` vtable）；
  5. 用错误的签名或 ABI 调用函数；通过空或悬垂函数指针调用；在 `extern "C"` 边界展开 panic（运行时必须 abort；绕过运行时的展开是 UB）；
  6. 违反指针来源规则（在分配之外做指针算术或解引用）；写入不可变 `static`（无内部可变性时）；
  7. 违反 `MaybeUninit`/`assume_init`、内建函数或运行时接口的前置条件；
  8. 设备侧发散控制流中的屏障、跨工作组访问共享内存、经 `unsafe` 把私有内存地址传给其他线程，或内联汇编违反家族方言与操作数契约（§10.4、§10.6）。
- 违反 `trust`/`#[trusted]`/`extern` 的标签契约不直接构成内存 UB，但会使标签健全性失效；此类程序不再享有 §8 的编译期保证（标签规格 §10.4）。
- 编译器诊断可以指出潜在 UB，但不要求检测所有 UB；`unsafe` 的正确性由程序员负责。

### 18.7 标准库的范围

- 本规范定义语言内建类型/算子、库分层与安全边界；标准库 API 的完整签名与语义由《Coral 标准库规范》冻结（S-05）。在该规范发布前，示例中的库 API 是示意，不构成兼容性承诺。
- 安全标准库函数必须保持内存安全、UTF-8/类型不变量与标签契约；`core` 的设备安全子集还必须满足 §10.4。库可以用 `unsafe` 实现，但必须向调用者提供安全抽象。
- 标准库不得引入语言级未定义行为作为“性能选项”；`#[fast_math]` 的放宽必须显式选择。

---

（草案 v1.3 结束。v1.3 为设备章节深化勘误（2026-12-10，按用户七项要求）：§10.1 执行模型、§10.3 内存模型与空间类型、§10.2 内建补充、§10.5 映射策略与性能上限、§10.6 底层通道（`asm!`、家族限定内核、显式设备）、§10.7 NPU/TPU 设计；§2.5/§9.3/§14.1/§18.6 同步。v1.1 为 T10 review_1（Rust Reference 对照）修订：§2.5 宏语义补全并与语法 §2.8/§3.12 对齐；§4.4 补析构/临时作用域与生命周期延长；§9.4 补 `const` 内联/地址与泛型 `static` 单实例；§18.3 明确仅 `repr(C)`；§18.6 补 UB 条目；§9.3 明确无 `#[link]`/`#[export]`/内联汇编。v1.0 为 T10 定稿：新增 §18 规范符合性、可移植性与实现限制；§6.1 补求值顺序与算术边界；§9.4 补启动、终止与静态初始化；§12 补内存模型；§13.1 补浮点模型；§2.1/§2.3/§2.4 补 UTF-8/Unicode/字符语义；§2.5 回写宏安全约束；§3.5 补 `as` 数值语义。此前 v0.3.7 按 T8 review_2 统一契约关键字 `break`；v0.3.5 按 T7 review_1 纳入 `fragile infectious`；v0.3.4 为 T6 审校收尾。）
