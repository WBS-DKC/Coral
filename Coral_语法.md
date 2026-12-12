# Coral 语法定义（完整 EBNF）

- 版本：1.2
- 日期：2026-12-10
- 依据：`Coral_草案.md` v1.3（§2、§3.2、§4.3、§5–§10、§12、§17、§18、附录 A；v1.3 设备章节深化新增 `#[kernel(family = …)]`/`#[device(family = …)]` 属性参数与 `asm!` 内置宏）；`Coral_标签系统规格.md` v1.1；`Coral_类型系统规格.md` v1.2（§3.7、§5.4、§8.2、§9、附录 A）
- 地位：Coral 首版语法规范。本文件定义**语法形状**；类型、借用、生命周期省略、标签判定、设备约束等语义由对应文档定义，语法只在必要处注明"语义阶段检查"。

**v1.2 变更（设备章节深化勘误）**

1. §3.2 属性清单：`#[kernel]`/`#[device]` 允许 `family = <标识符>` 参数（家族限定设备代码，草案 §10.6）；参数按 token tree 保存，语义阶段检查。
2. §3.12/§9.3 第 7 条：设备侧 `asm!` 作为内置宏纳入语法（普通宏调用形状，不新增产生式）；CPU 侧内联汇编仍不收录（F-29）；第 15 条特权语法同步——用户宏不得生成 `asm!`。

**v1.1 变更（T10 review_1：Rust Reference 对照）**

1. §2.1 明确不支持 shebang：`#!` 开头但不是 `#![` 的文件按词法错误处理，不跳过任何首行。
2. §2.5 补 `\xNN` 转义与字符串行连接（`\` + 换行）；明确 C 字符串 `c"…"`/`cr"…"`、raw 字节字符串 `br"…"`、raw identifier 不收录。
3. §2.8/§3.12 宏文法补重复片段 `$( … ) SepRep` 与 `$crate`、按片段种类的后随集限制；明确宏卫生（定义处局部名/调用处路径名）、模块路径作用域与调用位置（项/表达式，不含类型/模式位置）。
4. §9.3 第 7 条补不收录项：`if let`/`while let`/`let … else`、解构赋值、带标签块、`_` 表达式、`pub(in path)`、`&raw`、内联常量 `const {}`、内联汇编；第 15 条特权语法列表与 §3.12 同步。

**v1.0 变更（T10 定稿）**

1. §2.1 明确 UTF-8 严格解码、BOM 忽略、CRLF/孤立 CR 规范化为 LF、字符串字面量中的换行保留规范化结果；语言语义不依赖 locale。
2. §2.3 标识符按 UAX #31 `XID_Start`/`XID_Continue` 识别，比较前做 NFC 规范化；大小写敏感。
3. §3.2 扩展属性必须使用带命名空间的 `AttrPath`（草案 §18.1）；未列出的无命名空间属性报错。
4. §3.8 `const`/`static` 初始化器必须常量可求值；无运行时静态初始化（草案 §9.4、类型规格 §5.4）。
5. §3.12 声明宏为纯 token 展开，受展开预算与特权语法禁令约束（草案 §2.5、§18.1）。
6. §9.3 补 T10 裁定（`thread_local` 不收录、`repr(C)` 载荷枚举、C 位域/柔性数组）。

**v0.4.3 变更（T8 review_2）**

1. 契约子句关键字统一为 `break`：§2.4 严格关键字表移除独立契约关键字；`break` 同时用于循环控制（§6.3 的 `BreakExpression`）与契约负向后置保证子句（§4.3 的 `Clause`），按出现位置区分。
2. 版本引用同步：草案 v0.3.7、标签规格 v0.4.1、类型规格 v0.5.2。

**v0.4.2 变更（T8 review_1）**

1. §2.4 严格关键字表补入 `break`（循环控制）。
2. 版本引用同步：草案 v0.3.6。

**v0.4.1 变更（T7 review_1）**

1. §3.11 允许 `fragile` 与 `infectious` 组合修饰（`fragile infectious`）；`infectious` 单独声明表示污点原子；`fragile` 不得用于污点原子。文法产生式不变（`{ TagModifier }`），仅更新语义说明与一致性检查引用（标签规格 v0.4 §3.1、§3.3）。
2. 版本引用同步：草案 v0.3.5、标签规格 v0.4、类型规格 v0.5.1。

**v0.4 变更（T6 一致性审校收尾）**

1. `DoWhileStatement` 升为正式产生式（§5；此前仅在说明列表中给出）。
2. 关联类型不接受自身泛型参数：`AssocTypeDef` 移除 `[ Generics ]`，与类型规格"无 GAT"一致（§3.5、§9.3 第 7 条）。
3. §2.8 注明 `KEYWORD` 为 §2.4 的关键字集合。
4. 语法审计 18 项修订：词法辅助符定义（§2.2）、`BYTE_LIT`（§2.5）、属性表补 `#[inline]`/`#[no_inline]`/`#[doc]` 与 `#[derive(Ident,…)]`（§3.2）、无体函数限定符限制（§3.5）、元组结构体空字段（§3.6）、`CastExpression` 左结合链（§6.2）、区间表达式右端（§6.2）、`#` 操作数为 `TagNot`（§6.2/§6.3）、闭包空参数（§6.2）、`MatchArm` 逗号约束注记（§6.2）、模式字面量补全（§7）、`PathPattern` 限制（§7）、`assert!` 紧邻规则（§5/§8.6）、`a < -b` 与 `= <-` 说明（§8.7/§8.8）、`'static` 词法（§8.9）、结构体字面量 `ExprPath`（§8.4）、块尾与块类语句消歧（§5/§8.13）、§3.11 交叉引用修正。

**v0.3 变更（T6 一致性审校）**

1. `#[trusted]` 无体函数形式：`Function` 的尾部允许 `Block | ";"`（§3.5；草案 §8.9 的 `#[trusted] fn …;`）。
2. §9.2 跨文档勘误状态更新：标签规格 v0.3 已补差集 `-`，类型规格 v0.4 已采用 `ConstArg` 并同步整型后缀虚数字面量。
3. 版本元数据与页脚修正（此前页脚停留在 v0.1）。

**v0.2 变更（依据 `Coral_语法_review_1.md`）**

1. 整数进制前缀大小写不敏感：`0x`/`0X`、`0o`/`0O`、`0b`/`0B` 均可（§2.5）。
2. 虚数字面量允许整型后缀：`2u8j` 等与 `2.0f32j` 同为合法虚数字面量（§2.5、§9.3 裁定 3）。

**v0.1 说明（相对草案附录 A 的勘误与补全）**

1. 补全草案附录 A 节选未覆盖的产生式：词法（字面量、标点、TokenTree）、路径（含限定路径与 turbofish）、模式、`use`/`mod`、`extern` 块、宏声明与调用、属性参数、`#` 标签检查的完整文法。
2. 修正草案 §6.1 表中区间运算符优先级（与草案附录 A 及 Rust 惯例一致：区间低于 `||`、高于赋值，不可链写）。草案已同步（v0.3.2）。
3. `try` 列为上下文关键字（草案 §7.1 的 `try { … }` 块；草案 §2.3 已同步）。
4. 类型规格附录 A 的 `GenericArg := … | ConstExpr | …` 细化为 `ConstArg`（字面量、常量路径、`[Shape]` 列表、`{ Expr }`），与类型规格 §5.3 的常量泛型规则一致。
5. 语法填充裁定见 §9.3（`extern` 默认 ABI、浮点字面量小数点规则、`unsafe` 仅块形式、首版不收录的语法等）。

---

## 1. 约定

### 1.1 EBNF 记号

| 记号 | 含义 |
|---|---|
| `::=` | 产生式定义 |
| `X Y` | 连接 |
| `X \| Y` | 选择 |
| `{ X }` | `X` 零或多次 |
| `[ X ]` | `X` 零或一次 |
| `( X )` | 分组 |
| `"…"` | 终结符（字面 token，见 §2） |
| `X`（大写名） | 非终结符 |
| `(* … *)` | 说明性注释，不属于语言 |

### 1.2 规范层次

- **词法层**（§2）：源文件 → token 序列。词法只依赖最长匹配与少量前瞻，不依赖语法上下文（例外：`>` 关闭泛型实参列表时的切分，见 §8.1；`assert!` 的紧邻判定，见 §8.6）。
- **短语层**（§3–§7）：token 序列 → 语法树。所有语法歧义由 §8 的规则消解。
- **语义阶段**：名称解析、类型检查、借用检查、标签分析、设备片段检查。本文件对需要语义判定的位置标注"语义检查"。

### 1.3 词法约定

- 空白与注释可出现在任意两个 token 之间，不改变语法。
- **最长匹配**：输入按最长 token 切分；无法形成更长 token 时回退到较短者。特别注意 `<-`、`**`、`&&`、`..=`、`**=`、`<<=`、`>>=` 均为单 token（§8.7 列出由此产生的书写注意事项）。
- 宏体（`macro` 声明内部）按 **token tree** 处理（§2.8），其中空白仍被忽略。
- 文档注释按其脱糖规则成为属性（§2.2），在属性位置参与语法。

---

## 2. 词法

### 2.1 源文件与编码

```
SourceFile  := [ BOM ] { InnerAttribute } { Item } EOF ;
```

- 编码 UTF-8（BOM 可选并忽略）；无法按 UTF-8 解码的文件是编译错误，不按本地代码页回退。后缀 `.coral`；文件即模块（草案 §9.1）。
- 读入时把 CRLF 与孤立 CR 统一为 LF；字符串字面量中的换行按规范化后的 LF 保留。语言语义不依赖 locale（草案 §2.1）。
- **无 shebang 处理**：首行形如 `#!` 但不是内层属性开头 `#![` 的字节序列不跳过，按词法错误处理。脚本入口统一经 `coral run <file>` 调用；可执行打包由构建工具生成启动器。
- `BOM`、`EOF` 为词法辅助符，定义见 §2.2 末尾；`EOF` 是文件结束伪 token。
- 文件首部可声明内层属性（如文件标签 `#![tags(…)]`，草案 §8.8）。

### 2.2 空白、注释与文档注释

```
WHITESPACE    := " " | "\t" | "\r" | "\n" | "\f" ;
LineComment   := "//" { not_newline } ;
BlockComment  := "/*" { BlockComment | not_close } "*/" ;   (* 可嵌套 *)

(* 词法辅助符：仅用于描述字符集合，不产生 token *)
BOM    := "\u{FEFF}" ;
EOF    := (* 文件结束，伪 token *) ;
not_newline := (* 除 "\n"、"\r" 外的任意 Unicode 标量值 *) ;
not_close   := (* 不构成 "*/" 的任意字符；嵌套 "/*" 由 BlockComment 自身递归处理 *) ;
any_char_except_quote := (* 除 '"' 外的任意 Unicode 标量值 *) ;
```

- `///`（非 `////`）为外层文档注释，脱糖为 `#[doc = "…"]`；
- `//!` 为内层文档注释，脱糖为 `#![doc = "…"]`；
- 其他 `//` 与 `/* */` 为普通注释，不产生语法。

### 2.3 标识符

```
IDENT := ( XID_Start | "_" ) { XID_Continue } ;   (* 完整 token 不得为单个 "_" *)
```

- `XID_Start` / `XID_Continue` 采用 Unicode UAX #31；允许非 ASCII 标识符（草案 §2.3），风格约定：类型 `UpperCamelCase`、值与函数 `snake_case`、常量 `SCREAMING_SNAKE_CASE`。
- 标识符比较前做 NFC 规范化；大小写敏感。外观相同但规范化不同的两个标识符若规范化后相等，视为同一标识符（草案 §2.3）。
- 单个 `_` 是通配 token（模式 `_`、类型 `_`），不是标识符。
- 首版不支持 raw identifier（`r#type`），列入 §9.3。

### 2.4 关键字

**严格关键字**（保留；不能作标识符）：

```
fn       proc     let      mut      const    static   mod      use      pub
struct   enum     trait    impl     for      in       where    type     tag
assert   ensures  preserves trust    if       else     match    loop
while    do       continue break    return   unsafe   async    await    move     dyn
as       self     Self     super    crate    extern   union    macro    launch
true     false
```

`break` 在 §6.3 的 `BreakExpression` 中作循环控制，在 §4.3 的 `Clause` 中作契约负向后置保证子句；两处出现位置不重叠，由语法上下文区分。

**上下文关键字**（仅在下述位置有特殊含义，其余位置可作标识符）：

| 词 | 生效位置 | 说明 |
|---|---|---|
| `with`、`without` | 类型中的标签子句（§4.3） | `Type with TagExpr` |
| `fragile`、`infectious` | `tag` 声明（§3.11） | 标签修饰 |
| `when` | 属性参数（§3.2） | `#[when(TagExpr)]` 条件编译 |
| `try` | 表达式起始处的 `try {`（§6.2） | `try` 块；其他位置可作标识符 |

`@`、`<-`、`**` 是独立 token，不是关键字（草案 §2.3）。`grid`、`block` 在 launch 配置中只是标签名，不是关键字。

### 2.5 字面量

```
Literal      := INT_LIT | FLOAT_LIT | IMAG_LIT | BOOL_LIT | CHAR_LIT | BYTE_LIT
              | STRING_LIT | RAW_STRING_LIT | BYTE_STRING_LIT ;

INT_LIT      := ( DEC_LIT | HEX_LIT | OCT_LIT | BIN_LIT ) [ INT_SUFFIX ] ;
DEC_LIT      := DIGIT { DIGIT | "_" } ;
HEX_LIT      := "0" ( "x" | "X" ) HEX_DIGIT { HEX_DIGIT | "_" } ;
OCT_LIT      := "0" ( "o" | "O" ) OCT_DIGIT { OCT_DIGIT | "_" } ;
BIN_LIT      := "0" ( "b" | "B" ) BIN_DIGIT { BIN_DIGIT | "_" } ;
INT_SUFFIX   := "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
              | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" ;

FLOAT_LIT    := DEC_LIT "." DEC_LIT [ EXP ] [ FLOAT_SUFFIX ]
              | DEC_LIT EXP [ FLOAT_SUFFIX ] ;
EXP          := ( "e" | "E" ) [ "+" | "-" ] DIGIT { DIGIT | "_" } ;
FLOAT_SUFFIX := "f16" | "bf16" | "f32" | "f64" ;

IMAG_LIT     := DEC_LIT [ INT_SUFFIX ] "j" | FLOAT_LIT "j" ;   (* 虚部后缀，紧邻书写 *)

BOOL_LIT     := "true" | "false" ;
CHAR_LIT     := "'" ( CHAR | ESCAPE ) "'" ;
BYTE_LIT     := "b" "'" ( ASCII_CHAR | ESCAPE ) "'" ;         (* 语义：单字节 *)
STRING_LIT   := '"' { STRING_CHAR | ESCAPE | LINE_CONT } '"' ; (* 允许字面换行 *)
RAW_STRING_LIT := "r" '"' { any_char_except_quote } '"' ;     (* 不处理转义 *)
BYTE_STRING_LIT := "b" '"' { ASCII_CHAR | ESCAPE } '"' ;      (* 语义：u8 序列；直写字符限 ASCII，转义可达 00–FF *)

ESCAPE       := "\n" | "\r" | "\t" | "\\" | "\0" | "\'" | '\"'
              | "\x" HEX_DIGIT HEX_DIGIT
              | "\u{" HEX_DIGIT { HEX_DIGIT } "}" ;
LINE_CONT    := "\" "\n" { " " | "\t" | "\n" } ;   (* 行连接：移除换行后的全部空白（空格/制表/换行） *)

DIGIT        := "0" … "9" ;
HEX_DIGIT    := DIGIT | "a" … "f" | "A" … "F" ;
OCT_DIGIT    := "0" … "7" ;
BIN_DIGIT    := "0" | "1" ;
CHAR         := any Unicode scalar value except "'", "\", newline ;
STRING_CHAR  := any Unicode scalar value except '"' and "\" ;
ASCII_CHAR   := any ASCII scalar value (0x00–0x7F) except '"' and "\" ;
```

要点：

- 整数溢出、后缀与进制一致性在语义阶段检查（草案 §6.1）。
- **进制前缀大小写不敏感**：`0xff`、`0Xff`、`0xFF`、`0XFF` 均为合法且等价；`0o`/`0O`、`0b`/`0B` 同理。
- **浮点必须带小数点后数字**：`3.14`、`1.0e-9`、`2.0f32` 合法；`1.` 非法（避免 `a..b` 与方法调用的词法歧义，§9.3）。
- **虚数字面量**：十进制数值字面量（整数或浮点，可带整型或浮点后缀）紧邻 `j` 构成一个 token，如 `2j`、`2u8j`、`2.0f32j`。类型为 `Complex<F>`（实部 0）：显式后缀强制组件类型（整型后缀对应整型组件，浮点后缀对应浮点组件），缺省 `{float}` → `f64`；组件类型是否满足 `Complex` 的约束由类型检查裁决（类型规格 §3.2）。`2 j`（含空白）是两个 token（整数与标识符），不是虚数字面量；`0x10j` 非法（仅允许十进制）。
- **复数字面量** `1+2j`、`1.5-2.5j` 不是独立词法形式：它由数值字面量、`+`/`-`、虚数字面量组成的表达式构成，定型按"仅字面量"规则特殊处理（§6.3、类型规格 §3.2）。组件后缀不一致报 E-TY-016。
- `-` 负号不是字面量的一部分；`-1` 是作用于字面量的一元表达式，模式中的负字面量在模式文法中单列（§7）。
- 字符串转义集如上；`\xNN` 在 `char`/`str` 中仅允许 `00`–`7F`（UTF-8 单字节），在字节字面量/字节字符串中允许 `00`–`FF`；`\u{…}` 必须是 Unicode 标量值（排除代理区与超出 `10FFFF`）。违反时报词法错误。
- 字符串行连接：`\` 紧接换行时移除该换行及其后的全部空格/制表符/换行（可跨空行）；`\` 后紧跟其他字符且不构成 ESCAPE 时报词法错误。
- `raw` 字符串仅 `r"…"` 形式，内容中不能出现 `"`；首版不支持 `r#"…"#`、raw 字节字符串 `br"…"` 与 C 字符串 `c"…"`/`cr"…"`（列入 §9.3 与后续功能）。
- `b"…"` 字节字符串的元素类型为 `u8`：源码直写字符限 ASCII，任意字节用 `\xNN` 表达；字面量构造与相关 API 归标准库文档。

### 2.6 标点与分隔符

```
PUNCT := THREE_CHAR | TWO_CHAR | ONE_CHAR ;
THREE_CHAR := "**=" | "..=" | "<<=" | ">>=" ;
TWO_CHAR   := "::" | "->" | "=>" | "<-" | "==" | "!=" | "<=" | ">="
            | "&&" | "||" | "<<" | ">>" | "+=" | "-=" | "*=" | "/="
            | "%=" | "&=" | "|=" | "^=" | "@=" | ".." | "**" ;
ONE_CHAR   := "(" | ")" | "[" | "]" | "{" | "}" | "," | ";" | ":" | "."
            | "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "!" | "<" | ">"
            | "=" | "#" | "@" | "?" | "$" ;
```

- `$` 仅在宏定义的 token tree 中合法（宏片段，§3.12）。
- `'` 不是独立 token：它总是生命周期/循环标签（§2.7）或字符字面量的前缀。
- 最长匹配导致 `a<-b` 是移动赋值而非 `a < -b`；`a**b` 是幂而非 `a * *b`；`a&&b` 是逻辑与而非两个借用。需要其他含义时加空格或括号（§8.7）。

### 2.7 生命周期与循环标签

```
Lifetime      := "'" IDENT | "'static" | "'_" ;   (* 无空白；'static 为内建 *)
LifetimeLabel := Lifetime ":" ;                    (* 循环标签前缀，如 'outer: *)
```

- 生命周期与循环标签共享 `'name` 词法，但属于不同命名空间（草案 §4.3、§6.3）：`'a` 在类型中是生命周期；`'outer:` 在循环/`do`/`break`/`continue` 位置是标签。
- 字符字面量 `'a'` 与生命周期 `'a` 的区别由前瞻解决：`'` 后内容以 `'` 闭合则为字符字面量（§8.9）。

### 2.8 Token 与 TokenTree（宏）

```
Token          := IDENT | KEYWORD | Literal | PUNCT | Lifetime ;
TokenTree      := DelimitedTokenTree | Token | MacroFragment | MacroRepetition ;
DelimitedTokenTree := "(" { TokenTree } ")"
                    | "[" { TokenTree } "]"
                    | "{" { TokenTree } "}" ;
MacroFragment  := "$" ( "crate" | IDENT [ ":" FRAGMENT_KIND ] ) ;
FRAGMENT_KIND  := "expr" | "ident" | "ty" | "pat" | "stmt" | "tt" ;
MacroRepetition := "$" DelimitedTokenTree [ REPEAT_SEP ] REPEAT_OP ;
REPEAT_SEP     := Token ;                 (* 首 token 为 "*" | "+" | "?" 时视为无分隔符 *)
REPEAT_OP      := "*" | "+" | "?" ;
```

- `KEYWORD` 指 §2.4 列出的关键字词法集合；`Literal`、`PUNCT`、`Lifetime` 见 §2.5/§2.7。
- `macro` 声明的每条规则匹配 `DelimitedTokenTree`，其中可含 `$x:expr` 等片段；片段种类首版仅上述六种（Rust 的 `block`/`item`/`literal`/`lifetime`/`vis` 片段不收录，§9.3）。
- `$crate` 是特殊片段，展开为定义该宏的包根路径；不得带 `:kind`。
- 括号必须配对；词法阶段对宏体只做括号平衡与 token 切分，不解析内部的普通语法。
- **重复片段**：`$( … ),*` 表示零或多次、`$( … )+` 至少一次、`$( … )?` 零或一次；分隔符为定界符外的任意单 token。嵌套重复允许，但同一重复内出现多个元变量时各次匹配数量必须一致。匹配按分隔符贪心进行。
- **片段后随集**：宏匹配器的合法性按 Rust Reference 宏附录的三条匹配器不变量检查（后继 token 属于前件跟随集、分隔符属于内部跟随集、无分隔 `*`/`+` 重复满足邻接不变量）；FIRST/LAST、可空重复与复杂重复的跟随集均按该附录定义。首版六种简单片段（及 `$crate`）的跟随集为：
  - `expr`、`stmt`：`,`、`;`、`=>`；
  - `pat`：`,`、`=`、`|`、`=>`、`if`、`in`；
  - `ty`：`,`、`;`、`:`、`=`、`=>`、`>`、`>>`、`|`、`as`、`where`、`{`、`[`；
  - `ident`、`tt`、`$crate`：任意 token。
  宏体闭定界符 `)`、`]`、`}` 与规则边界不计入后随 token。

---

## 3. 程序结构与项

### 3.1 程序与项总览

```
Item        := Function | ProcFunction | Struct | Enum | Union | Trait | Impl
             | TypeAlias | ConstItem | StaticItem | TagDecl | Module | UseDecl
             | ExternBlock | MacroRules | MacroInvocationItem ;
```

- 项可以出现在文件顶层，也可以出现在块内（§5，草案附录 A 的 `Stmt | Item`）。
- 首版无过程宏、无模块级执行代码。

### 3.2 属性

```
OuterAttribute := "#" "[" AttributeBody "]" ;
InnerAttribute := "#" "!" "[" AttributeBody "]" ;
AttributeBody  := AttrPath [ AttrInput ] ;
AttrInput      := "(" { TokenTree } ")" | "=" Literal | "{" { TokenTree } "}" ;
AttrPath       := SimplePath ;
```

- 属性参数按 token tree 解析；具体语义由下表属性定义解释。

**首版属性清单**（按草案章节；未列出的属性名报语法/语义错误）：

| 属性 | 适用对象 | 语义 | 依据 |
|---|---|---|---|
| `#[aot]`、`#[jit]`、`#[auto]` | 模块、函数 | 分层编译标注（`auto` 为默认） | 草案 §11.1 |
| `#[hot_reload]` | 模块 | JIT + 热重载 arena（隐含 JIT） | 草案 §4.5、§11.1 |
| `#[kernel]` | 函数 | GPU 内核入口；可带 `family = <标识符>` 家族限定（草案 §10.6） | 草案 §10.2、§10.6 |
| `#[device]` | 函数 | 设备可调用函数；可带 `family = <标识符>` 家族限定 | 草案 §10.2、§10.6 |
| `#[require_native]` | 函数、`#[kernel]` | 低精度格式缺原生支持时报 E-TY-017 | 草案 §13.1；类型规格 §8.2 |
| `#[fast_math]` | 函数、模块 | 放宽浮点（允许重结合等） | 草案 §13.1 |
| `#[vectorize]` | 函数、循环语句 | 向量化提示 | 草案 §13.2 |
| `#[par]` | 循环语句 | 请求并行化（编译器验证捕获集合） | 草案 §12 |
| `#[when(TagExpr)]` | 项、模块、语句 | 条件编译（配置标签布尔求值） | 草案 §8.8 |
| `#[repr(C)]` | struct/enum/union | C ABI 布局 | 草案 §9.3 |
| `#[no_mangle]` | 函数、静态 | 使用 C 兼容符号名 | 草案 §9.3 |
| `#[inline]`、`#[no_inline]` | 函数 | 内联提示 / 禁止内联（`proc` 不可被 `no_inline` 覆盖） | 草案 §5.2 |
| `#[derive(Ident, …)]` | struct/enum | 内置派生（`Clone`/`Copy`/`Debug`/`PartialEq`/`Eq`/`Hash`/`Default` 等） | 草案 §2.5 |
| `#[doc = "…"]` | 项、字段、变体、模块 | 文档文本（`///`、`//!` 脱糖的结果） | 草案 §2.2、本文 §2.2 |
| `#[test]` | 函数 | 测试项 | 草案 §5.1 |
| `#[trusted]` | 函数及其声明 | 整体信任声明的标签契约（不绕过类型/借用检查） | 草案 §8.9 |
| `#[panic(abort)]` | 模块（构建配置亦可） | panic 策略 | 草案 §7.2 |
| `#![tags(Tag, …)]` | 源文件（内层） | 文件标签（条件编译/打包） | 草案 §8.8 |

属性可出现在：项、模块、语句（§5 的表达式语句，用于 `#[par]` 等）、`match` 分支、结构体字段、枚举变体。

- 实现扩展属性必须使用带命名空间的 `AttrPath`（如 `#[vendor::hint]`，`SimplePath` 含 `::`）；未在本规范列出的无命名空间属性是错误（草案 §18.1）。扩展不得改变符合程序的可观察行为。

### 3.3 可见性

```
Visibility  := "pub" [ "(" ( "crate" | "super" | "self" ) ")" ] ;
```

省略即私有；`pub(crate)`、`pub(super)` 同 Rust 含义（草案 §9.1）。

### 3.4 泛型参数与约束

```
Generics        := "<" GenericParam { "," GenericParam } [ "," ] ">" ;
GenericParam    := { OuterAttribute } ( LifetimeParam | TypeParam | ConstParam ) ;
LifetimeParam   := Lifetime [ ":" LifetimeBounds ] ;
LifetimeBounds  := Lifetime { "+" Lifetime } ;
TypeParam       := IDENT [ ":" Bounds ] ;
ConstParam      := "const" IDENT ":" Type ;

Bounds          := Bound { "+" Bound } ;
Bound           := Lifetime | TypeBound ;
TypeBound       := [ "?" ] TypePath ;          (* 仅 "?Sized" 有语义；其他 ? 约束报错 *)

WhereClause     := "where" WherePred { "," WherePred } [ "," ] ;
WherePred       := Lifetime ":" LifetimeBounds
                 | Type ":" Bounds ;
```

- 生命周期参数与类型/常量参数可混排：`fn longest<'a, T: 'a>(x: &'a T) -> &'a T`。
- `T: 'a`、`'a: 'b` 由 `WherePred`/`Bounds` 覆盖（`Bound` 含 `Lifetime`）。
- `for<'a>` 高阶生命周期首版不支持（类型规格 §13.1）；默认类型/常量参数不支持（类型规格 §5.1）。
- 生命周期省略规则见类型规格 §6.5，不在语法层处理。

### 3.5 函数与 proc

```
FnQualifiers   := [ "async" ] [ "const" ] [ "extern" [ STRING_LIT ] ] ;

Function       := { OuterAttribute } [ Visibility ] FnQualifiers "fn" IDENT
                  [ Generics ] "(" [ Params ] ")" [ "->" Type ]
                  [ Contract ] [ WhereClause ] ( Block | ";" ) ;
ProcFunction   := { OuterAttribute } [ Visibility ] "proc" IDENT
                  [ Generics ] "(" [ Params ] ")" [ "->" Type ]
                  [ Contract ] [ WhereClause ] Block ;

Params         := Param { "," Param } [ "," ] ;
Param          := Receiver | Pattern [ ":" Type ] ;
Receiver       := "&" [ Lifetime ] [ "mut" ] "self"
                | [ "mut" ] "self" ;

Contract       := Clause { ";" Clause } ;
Clause         := ( "ensures" | "preserves" | "break" )
                  ContractItem { "," ContractItem } ;
ContractItem   := ( IDENT | "self" ) ":" TagExpr ;
```

约定：

- `fn` 的参数与返回类型**必须显式**（Q4=B）；语法允许省略（如 `fn bad(x) -> f64`），由语义阶段报 E-TY-003。
- 自由函数的无体形式（`fn …;`）仅允许用于 `#[trusted]` 声明（草案 §8.9；语义检查），且无体形式不得带 `async` 或 `const` 限定符（这两个限定符要求有体）；`extern` 函数仍须有体，`extern` 块内的无体声明用 §3.10 的 `ExternFnDecl`。
- `proc` 可省略参数/返回类型，按调用点推断（Q9，类型规格 §6.6）；`proc` 强制内联、不可递归（语义检查，草案 §5.2）。
- `async` 与 `const` 互斥（语义）；`extern` 可省略 ABI 字符串，缺省 `"C"`（§9.3）。
- 契约子句写在返回类型之后、`where` 之前；`ensures`/`preserves`/`break` 的目标为参数名或接收者 `self`（标签规格 §7；草案 §8.3）；`&mut self` 的 `self` 指被引用位置。
- `proc` 不参与以上 `FnQualifiers`（无 `async`/`const`/`extern` 形式）。
- `main` 的两种签名（`fn main()`、`fn main() -> Result<(), E>`）由语义检查（草案 §5.1）。
- trait/impl 中的方法见 §3.7。

### 3.6 结构体、枚举、联合

```
Struct         := { OuterAttribute } [ Visibility ] "struct" IDENT
                  [ Generics ] [ WhereClause ]
                  ( "{" [ StructFields ] "}"
                  | "(" [ TupleFields ] ")" ";"
                  | ";" ) ;

StructFields   := StructField { "," StructField } [ "," ] ;
StructField    := { OuterAttribute } [ Visibility ] IDENT ":" Type ;
TupleFields    := TupleField { "," TupleField } [ "," ] ;
TupleField     := { OuterAttribute } [ Visibility ] Type ;

Enum           := { OuterAttribute } [ Visibility ] "enum" IDENT
                  [ Generics ] [ WhereClause ]
                  "{" [ EnumVariants ] "}" ;
EnumVariants   := EnumVariant { "," EnumVariant } [ "," ] ;
EnumVariant    := { OuterAttribute } [ Visibility ] IDENT
                  [ ( "(" TupleFields ")" | "{" [ StructFields ] "}" ) ] ;

Union          := { OuterAttribute } [ Visibility ] "union" IDENT
                  [ Generics ] [ WhereClause ]
                  "{" [ StructFields ] "}" ;
```

- `union` 仅用于 FFI；字段访问在 `unsafe` 块内（草案 §9.3、类型规格 §9）。
- 首版不支持显式枚举判别式（`A = 1`）与结构体更新语法 `..base`（§9.3）。
- 空结构体三种形式：`struct S {}`、`struct S();`、`struct S;`。

### 3.7 trait 与 impl

```
Trait          := { OuterAttribute } [ Visibility ] "trait" IDENT
                  [ Generics ] [ ":" Bounds ] [ WhereClause ]
                  "{" { TraitItem } "}" ;
TraitItem      := { OuterAttribute }
                  ( TraitMethod | TraitMethodSig | AssocTypeDecl ) ;
TraitMethod    := "fn" IDENT [ Generics ] "(" [ Params ] ")"
                  [ "->" Type ] [ Contract ] [ WhereClause ] Block ;
TraitMethodSig := "fn" IDENT [ Generics ] "(" [ Params ] ")"
                  [ "->" Type ] [ Contract ] [ WhereClause ] ";" ;
AssocTypeDecl  := "type" IDENT [ ":" Bounds ] [ WhereClause ] ";" ;

Impl           := { OuterAttribute } "impl" [ Generics ]
                  ( TypePath "for" )? Type [ WhereClause ]
                  "{" { ImplItem } "}" ;
ImplItem       := { OuterAttribute } [ Visibility ]
                  ( ImplMethod | AssocTypeDef ) ;
ImplMethod     := FnQualifiers "fn" IDENT [ Generics ] "(" [ Params ] ")"
                  [ "->" Type ] [ Contract ] [ WhereClause ] Block ;
AssocTypeDef   := "type" IDENT [ WhereClause ] "=" Type ";" ;
```

- `impl Trait for Type`：可选的 `TypePath "for"` 前缀决定是否为 trait impl；解析器按"类型后是否跟 `for`"消歧（§8.5）。
- 关联类型首版不接受自身泛型参数（GAT 不支持，见 §9.3 第 7 条）；`AssocTypeDecl`/`AssocTypeDef` 均只允许 `where` 子句。
- trait 方法首版仅 `fn`（无 `const`/`async`/`extern` 方法）；关联常量首版不收录（§9.3）；trait 方法返回 `impl Trait`（RPITIT）不支持（类型规格 §13.1）。
- impl 中方法可写可见性（trait impl 中写可见性属语义错误）；`impl` 无 `unsafe impl` 形式（§9.3）。
- 对象安全、孤儿规则、重叠禁止见类型规格 §4。

### 3.8 常量、静态与类型别名

```
ConstItem      := { OuterAttribute } [ Visibility ] "const" IDENT
                  ":" Type "=" Expression ";" ;
StaticItem     := { OuterAttribute } [ Visibility ] "static" [ "mut" ] IDENT
                  ":" Type "=" Expression ";" ;
TypeAlias      := { OuterAttribute } [ Visibility ] "type" IDENT
                  [ Generics ] [ WhereClause ] "=" Type ";" ;
```

- `const` 参与常量求值（常量泛型实参、`assert`），类型规格 §5.3。
- `const`/`static` 的初始化表达式必须常量可求值：不得读取运行期状态、调用非 `const` 函数或分配堆内存；违反报 E-TY-011（草案 §9.4、类型规格 §5.4）。
- `static` 必须初始化；初始化在加载时完成，语言无运行时静态初始化或 life-before-main（草案 §9.4）。`static mut` 的访问规则归后续安全文档（`unsafe` 块内）。
- 首版无关联常量、无 const 泛型默认值。

### 3.9 模块与 use

```
Module         := { OuterAttribute } [ Visibility ] "mod" IDENT
                  ( ";" | "{" { InnerAttribute | Item } "}" ) ;

UseDecl        := { OuterAttribute } [ Visibility ] "use" UseTree ";" ;
UseTree        := ( SimplePath "::" )? UseTreeKind ;
UseTreeKind    := "*"
                | "{" UseTree { "," UseTree } [ "," ] "}"
                | IDENT [ "as" ( IDENT | "_" ) ] ;
```

- `mod name;` 加载 `name.coral` 或 `name/mod.coral`（草案 §9.1）。
- `use render::vulkan as vk;`、`use engine::scene::Scene;`、`use foo::*;`、`use foo::{a, b as c};`。
- 首版不支持 `use foo::{self, …}`（`self` 引入不收录，§9.3）；`pub use` 由 `[ Visibility ]` 支持。

### 3.10 extern 块

```
ExternBlock    := { OuterAttribute } [ Visibility ] "extern" [ STRING_LIT ]
                  "{" { InnerAttribute | ExternItem } "}" ;
ExternItem     := { OuterAttribute }
                  ( ExternFnDecl | ExternStaticDecl ) ;
ExternFnDecl   := "fn" IDENT "(" [ Params ] ")" [ "->" Type ]
                  [ Contract ] ";" ;
ExternStaticDecl := "static" [ "mut" ] IDENT ":" Type ";" ;
```

- ABI 字符串缺省 `"C"`；首版只定义 C ABI（非目标排除 C++/JVM/CLR，草案 §9.3）。
- extern 声明默认 `unsafe` 调用（类型规格 §9）；跨边界调用置于 `unsafe` 块。
- 带函数体的 `extern "C" fn` 项使用 §3.5 的 `Function`（`FnQualifiers` 的 `extern`）。

### 3.11 标签声明

```
TagDecl        := { OuterAttribute } [ Visibility ] "tag" IDENT
                  { TagModifier } [ "=" TagExpr ] ";" ;
TagModifier    := "fragile" | "infectious" ;

TagExpr        := TagOr ;
TagOr          := TagAnd { "|" TagAnd } ;
TagAnd         := TagDiff { "&" TagDiff } ;
TagDiff        := TagNot { "-" TagNot } ;
TagNot         := "!" TagNot | TagAtom ;
TagAtom        := IDENT | "(" TagExpr ")" ;
```

- 优先级（紧→松）：`!` > `-` > `&` > `|`；括号显式分组。
- 原子标签无 `=`；复合标签的定义式必须是已声明标签的布尔组合，定义图无环（标签规格 §3）。
- 修饰符可组合：`fragile infectious` 表示既脆弱又传染的保证原子；`infectious` 单独声明表示污点原子；`fragile` 不得用于污点原子。修饰分类与一致性检查见标签规格 v1.1 §3.1、§3.3。
- 标签子句中的 `TagExpr` 使用同一产生式（§4.3 的标签子句、§5 的 `trust` 语句、§6.3 的 `#` 检查）。
- 说明：差集 `-` 与其余 TagExpr 运算符的语义、优先级见标签规格 v1.1 §3.1（已与本文一致）。

### 3.12 宏

```
MacroRules     := { OuterAttribute } [ Visibility ] "macro" IDENT
                  "{" { MacroArm } "}" ;
MacroArm       := DelimitedTokenTree "=>" DelimitedTokenTree [ ";" ] ;

MacroInvocationItem := { OuterAttribute } ExprPath "!" DelimitedTokenTree [ ";" ] ;
```

- 声明宏卫生（hygiene），仅 token tree 模式匹配，不能执行任意编译期代码（草案 §2.5）。
- **匹配与转录**：按声明顺序尝试规则；`ident`/`expr`/`ty`/`pat`/`stmt`/`tt` 片段用对应文法解析输入 token 并受 §2.8 后随集约束；匹配成功后把元变量替换为对应 token，重复片段按匹配次数逐次转录；全部规则都不匹配时报调用点错误并列出已尝试规则的失败位置。
- **卫生（混合式）**：宏定义中书写的局部变量绑定、循环标签与 `$crate` 按**定义处**解析——展开引入的局部名以不可见重命名存在，调用点不能命名、捕获或遮蔽它们；宏体中的其他标识符（项、类型、模块路径、函数名）按**调用处**作用域解析。元变量携带的标识符保持调用处卫生，按调用处解析。
- **作用域与命名空间**：`macro` 是模块项，位于独立的宏命名空间，只在 `Path "!"` 调用位置解析；可与同名的类型/函数/变量共存。按路径解析，不存在"必须先定义后使用"的文本顺序要求；`use` 导入/导出宏名。块内 `macro` 对整个块可见（与块内项一致）；同一作用域重名报错。
- **调用位置**：项位置与表达式位置（含语句表达式），定界符可为 `()`/`[]`/`{}`；首版不支持类型位置与模式位置的宏调用（§9.3）。
- **纯展开**：宏展开只重排/复制 token，不执行用户代码、不进行 I/O 或网络访问；展开结果必须可被语法解析。
- **预算与诊断**：宏嵌套深度上限 128、每项展开次数上限 10,000（草案 §18.5）；超出以错误诊断终止，不静默截断。展开产生的错误定位到调用点并保留展开链。
- **特权语法禁令**：宏不得生成 `unsafe`、`trust`、`#[trusted]`、`extern`、`#[no_mangle]`；`#[link]`、`#[export]` 与 CPU 侧内联汇编不在语法中（后续功能 F-29/F-30）；设备侧 `asm!` 为内置宏（草案 §10.6），用户宏不得生成。特权构造只能由源码显式书写（草案 §2.5、§18.1）。
- **配置隔离**：宏展开不读取环境变量、时钟、文件系统或配置标签之外的状态；展开结果只取决于 token 输入与已声明的配置标签（可重现构建）。
- 调用形式 `name!(…)`、`name![…]`、`name!{…}`；表达式位置见 §6.2。
- 内置宏（库提供）：`assert!`、`assert_eq!`、`debug_assert!`、`vec!`、`format!`、`print!`/`println!`、`panic!`（草案 §2.4、§5.1、§7.2）。`assert` 是关键字，故 `assert!` 作为特例由 `MacroName` 识别（§6.2）。内置宏名不可被用户宏遮蔽（草案 §2.5）。
- 首版无过程宏（自定义 derive/属性宏/函数式宏，草案 §2.5）。

---

## 4. 类型

### 4.1 类型产生式

```
Type           := BaseType [ TagClause ] ;
TagClause      := ( "with" | "without" ) TagExpr ;

BaseType       := "&" [ Lifetime ] [ "mut" ] BaseType
                | "*" ( "const" | "mut" ) BaseType
                | "[" Type ( ";" ConstExpr )? "]"
                | "(" [ TupleTypeList ] ")"
                | "fn" "(" [ TypeList ] ")" [ "->" Type ]
                | "dyn" Bounds
                | "impl" Bounds
                | "!" | "_"
                | TypePath ;

TupleTypeList  := Type { "," Type } [ "," ] ;
TypeList       := Type { "," Type } [ "," ] ;
ConstExpr      := Expression ;   (* 语义：必须可编译期求值（类型规格 §5.3） *)
```

- `&'a mut T`、`&mut T`、`&'a T`；裸指针 `*const T`、`*mut T` 仅在 `unsafe` 块内使用（语义）。
- `[T; N]` 数组、`[T]` 切片；`()` 单元；`(T,)` 单元素元组；`(T)` 为括号分组。
- `fn(A, B) -> C` 函数指针；省略 `->` 即返回 `()`。
- `dyn Trait + 'a`、`dyn Iterator<Item = i32>`；`impl Trait` 仅参数/返回位置（语义）。
- `!` 永不类型（可强转任意类型）；`_` 推断占位仅用于局部（语义）。
- **标签子句只能出现在完整 `Type` 的外层**：`&[T] with sorted` 中 `with sorted` 修饰整个引用类型；`&` 内层递归用 `BaseType`，因此 `&(T with τ)` 须显式括号（括号使 `( … )` 内部成为完整 `Type`）。标签作用于值而非类型构造器（草案 §3.2）。
- `ConstExpr` 用于数组长度与常量泛型实参，语义上须可编译期求值（类型规格 §5.3）。

### 4.2 路径与泛型实参

```
SimplePath     := [ "::" ] PathIdent { "::" PathIdent } ;
PathIdent      := IDENT | "self" | "Self" | "super" | "crate" ;

TypePath       := [ "::" ] TypeSegment { "::" TypeSegment }
                | QualifiedPath ;
TypeSegment    := PathIdent [ "<" GenericArgs ">" ] ;

QualifiedPath  := "<" Type [ "as" TypePath ] ">" "::" TypeSegment
                  { "::" TypeSegment } ;

GenericArgs    := "<" GenericArg { "," GenericArg } [ "," ] ">" ;
GenericArg     := Lifetime | Type | ConstArg | IDENT "=" Type ;
ConstArg       := Literal | ExprPath | ShapeLit | "{" Expression "}" ;
ShapeLit       := "[" [ ConstArg { "," ConstArg } [ "," ] ] "]" ;
```

- **凡类型位置**（参数/返回/字段/别名/`dyn`/`impl` 等）使用 `TypePath`，泛型实参直接写 `<…>`：`Vec<T>`、`Tensor<f32, [B, C, H, W]>`、`Float<f8e4m3>`。`Tensor<T>` 是内建简写（等价 `Tensor<T, Dynamic, Host>`），不是用户默认参数（类型规格 §2.1）。
- **表达式位置**使用 `ExprPath`（§6.2），泛型实参必须 turbofish：`Vec::<f32>::new()`、`Simd::<f32, 8>::splat(0.0)`、`Float::<F>::from_f64(x)`。这是 `>` 与比较运算的消歧基础（§8.1）。
- 限定路径：`<T as Container>::Item`、`<T>::Assoc`（类型规格 §12.2）。
- `ConstArg` 分类（类型/常量）由语义依据参数种类裁决：整数/布尔字面量、常量路径、`[Shape]` 列表、`{ Expr }`；**复合常量表达式须用 `{ }` 包裹**（如 `Mat<f32, { R * C }>`），裸写仅限字面量、路径与 Shape 列表。
- `ShapeLit` 的 `[ … ]` 与切片类型 `[T]` 词法相同，按参数种类（`Shape` 常量 vs 类型）区分（类型规格 §5.3）。
- `IDENT "=" Type` 为关联类型绑定（`Iterator<Item = i32>`），仅出现在约束/`dyn` 的实参中（语义）。

### 4.3 标签子句

- `with TagExpr`：要求值满足表达式；`without TagExpr` 等价 `with !TagExpr`（草案 §8.3）。
- 子句可出现在参数类型、返回类型、字段类型、`let`/变量标注的 `Type` 上；标签检查与推断见标签规格。`let x: T with φ = e;` 等价于绑定后检查 `x#φ`（标签规格 §5.5）。

### 4.4 约束与 where

- `Bounds`/`WhereClause` 见 §3.4；`dyn Bounds` 中非自动 trait 至多一个（对象安全，类型规格 §4）。
- 生命周期约束 `'a: 'b` 可写在泛型参数、`where` 与 `dyn`/`impl` 约束中。

---

## 5. 语句与块

```
Block          := "{" { InnerAttribute | Statement } [ Expression ] "}" ;

Statement      := ";"                       (* 空语句 *)
                | LetStatement
                | CompileAssertStatement
                | TrustStatement
                | DoWhileStatement
                | Item
                | ExpressionStatement ;

LetStatement   := "let" Pattern [ ":" Type ]
                  ( "=" Expression | "<-" Expression ) ";" ;
CompileAssertStatement := "assert" Expression ";" ;
TrustStatement := "trust" Place ":" TagExpr ";" ;
DoWhileStatement := [ LifetimeLabel ] "do" Block "while" Expression ";" ;

ExpressionStatement := { OuterAttribute }
                  ( BlockLikeExpression | Expression ";" ) ;
```

- 块的值是末尾的 `Expression`（无则 `()`）；块内可嵌套项（`Item`）。
- 块尾的块类表达式（§6.2 `BlockLikeExpression`，如 `if`/`match`/循环/块）按**尾表达式**解析，其值即块值，即使其后无 `;`；块内非尾部位置的块类表达式按语句解析并丢弃值。块类表达式后接 `;` 亦合法（值被丢弃）。消歧规则见 §8.13。
- `LetStatement` 必须带初始化器（草案 §4.1 的绑定形式 `let x = e;` 与 `let x <- e;`）。
- `assert Expr;` 为**编译期**常量断言（可编译期求值，否则报 E-TAG-014）；仅当 `assert` 与 `!` **紧邻**（无空白/注释）且 `!` 后紧跟定界符 `(`/`[`/`{` 时，按宏调用 `assert!(…)` 解析（运行期断言，§8.6）；否则 `assert` 后的 `!` 按逻辑非解析（`assert !cond;` 为编译期断言）。
- `trust place: TagExpr;` 为标签信任语句（非 `unsafe`，记录 W-TAG-001；草案 §8.9）。
- `DoWhileStatement`：条件在 body 词法作用域内求值；语句形式，类型 `()`（草案 §6.3、类型规格 §3.6）。
- `BlockLikeExpression` 定义于 §6.2：块、`if`、`match`、循环、`unsafe`/`try` 块作语句时可省略 `;`；其他表达式作语句必须带 `;`。尾表达式规则见上条。
- 语句上的属性首版用于 `#[par] for …`（草案 §12）与 `#[when]`。

---

## 6. 表达式

### 6.1 优先级与结合性

由紧到松（与草案 §6.1 修正后的表一致）：

| 级别 | 运算符/形式 | 结合性 | 说明 |
|---|---|---|---|
| 1 | `expr.f` `expr(args)` `expr[i]` `expr?` `expr.await` `expr#φ` | 左 | 后缀 |
| 2 | `**` | 右 | 幂（指数侧允许一元前缀） |
| 3 | `-x` `!x` `*x` `&x` `&mut x` `<- x` | 右（前缀） | 取负/按位非/解引用/借用/移动 |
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
| 15 | `=` `<-` `+=` `-=` `*=` `/=` `%=` `**=` `@=` `&=` `\|=` `^=` `<<=` `>>=` | 右 | 赋值（值为 `()`） |

- `**` 优先于一元负号：`-2.0 ** 2.0` = `-(2.0 ** 2.0)`；`2 ** 3 ** 2` = `2 ** (3 ** 2)`。
- `&&`/`||` 短路；比较与区间不可链写（`a < b < c` 为语法错误）。
- `?` 的优先级高于一元前缀；`e#φ` 为后缀且优先级最高（草案 §8.5）。
- 赋值右结合；LHS 必须是位置（语义）。

### 6.2 表达式产生式

```
Expression     := AssignmentExpression ;

AssignmentExpression := RangeExpression
                      [ AssignOp AssignmentExpression ] ;
AssignOp       := "=" | "<-" | "+=" | "-=" | "*=" | "/=" | "%=" | "**="
                | "@=" | "&=" | "|=" | "^=" | "<<=" | ">>=" ;

RangeExpression := OrExpression ( RangeOp OrExpression | ".." )
                 | ".." [ OrExpression ] ;
RangeOp        := ".." | "..=" ;   (* 两端必有界；`..=` 缺右端非法 *)

OrExpression   := AndExpression { "||" AndExpression } ;
AndExpression  := CompareExpression { "&&" CompareExpression } ;
CompareExpression := BitOrExpression [ CompareOp BitOrExpression ] ;
CompareOp      := "==" | "!=" | "<" | "<=" | ">" | ">=" ;
BitOrExpression := BitXorExpression { "|" BitXorExpression } ;
BitXorExpression := BitAndExpression { "^" BitAndExpression } ;
BitAndExpression := ShiftExpression { "&" ShiftExpression } ;
ShiftExpression := AddExpression { ( "<<" | ">>" ) AddExpression } ;
AddExpression  := MulExpression { ( "+" | "-" ) MulExpression } ;
MulExpression  := CastExpression { ( "*" | "/" | "%" | "@" ) CastExpression } ;
CastExpression := UnaryExpression { "as" Type } ;   (* 左结合链：x as u8 as u16 *)
UnaryExpression := ( "-" | "!" | "*" | "&" [ "mut" ] | "<-" ) UnaryExpression
                 | PowerExpression ;
PowerExpression := PostfixExpression [ "**" UnaryExpression ] ;

PostfixExpression := PrimaryExpression { PostfixOp } ;
PostfixOp      := "." IDENT [ "::" GenericArgs ] "(" [ Arguments ] ")"
                | "." IDENT
                | "." INT_LIT
                | "." "await"
                | "(" [ Arguments ] ")"
                | "[" Expression "]"
                | "?"
                | "#" TagNot ;
Arguments      := Expression { "," Expression } [ "," ] ;

PrimaryExpression := Literal
                | ExprPath
                | StructExpression
                | ParenOrTupleExpression
                | ArrayExpression
                | Block
                | IfExpression
                | MatchExpression
                | LoopExpression
                | WhileExpression
                | ForExpression
                | ClosureExpression
                | UnsafeBlockExpression
                | TryBlockExpression
                | LaunchExpression
                | MacroCallExpression
                | ReturnExpression
                | BreakExpression
                | ContinueExpression ;

BlockLikeExpression := Block | IfExpression | MatchExpression
                | LoopExpression | WhileExpression | ForExpression
                | UnsafeBlockExpression | TryBlockExpression ;

ParenOrTupleExpression := "(" [ Expression { "," Expression } [ "," ] ] ")" ;
ArrayExpression := "[" [ Expression
                    ( ";" Expression
                    | { "," Expression } [ "," ] ) ] "]" ;

StructExpression := ExprPath "{" [ StructExprFields ] "}" ;
StructExprFields := StructExprField { "," StructExprField } [ "," ] ;
StructExprField  := { OuterAttribute } ( IDENT ":" Expression | IDENT ) ;

IfExpression   := "if" Expression Block [ "else" ( IfExpression | Block ) ] ;
MatchExpression := "match" Expression "{" { MatchArm } "}" ;
MatchArm       := { OuterAttribute } Pattern [ "if" Expression ]
                  "=>" Expression [ "," ] ;
                  (* `,` 的可省略性受 §8.12 约束：仅块类体或最后一个分支可省略 *)

LoopExpression := [ LifetimeLabel ] "loop" Block ;
WhileExpression := [ LifetimeLabel ] "while" Expression Block ;
ForExpression  := [ LifetimeLabel ] "for" Pattern "in" Expression Block ;

ClosureExpression := [ "move" ] ( "||" | "|" ClosureParams "|" )
                     ( Expression | "->" Type Block ) ;
ClosureParams  := ClosureParam { "," ClosureParam } [ "," ] ;
ClosureParam   := Pattern [ ":" Type ] ;

UnsafeBlockExpression := "unsafe" Block ;
TryBlockExpression    := "try" Block ;

LaunchExpression := "launch" ExprPath
                    "[" "grid" ":" Expression "," "block" ":" Expression "]"
                    "(" [ Arguments ] ")" ;

MacroCallExpression := MacroName "!" DelimitedTokenTree ;
MacroName      := ExprPath | "assert" ;

ReturnExpression   := "return" [ Expression ] ;
BreakExpression    := "break" [ Lifetime ] [ Expression ] ;
ContinueExpression := "continue" [ Lifetime ] ;

ExprPath       := [ "::" ] ExprSegment { "::" ExprSegment }
                | "<" Type [ "as" TypePath ] ">" "::" ExprSegment
                  { "::" ExprSegment } ;
ExprSegment    := PathIdent [ "::" "<" GenericArgs ">" ] ;

Place          := ExprPath { "." IDENT | "[" Expression "]" }
                | "*" Place ;
```

### 6.3 表达式补充规则

1. **移动与深拷贝**：`place <- expr` 为移动赋值（R7），`place = expr` 为深拷贝赋值；`let x <- expr` 为移动绑定。任何 `=` 后紧邻 `<-` 的 token 序列（`= <-`）为语法错误（R7 的"绝不写 `place = <- expr`"）。
2. **前缀 `<-`**：表达式起始处的 `<-` 是移动前缀（`f(<- x)`、`return <- x;`）；中缀 `<-` 是移动赋值。二者由位置区分（§8.8）。
3. **结构体字面量限制**：`if`/`while` 的条件、`match` 的被匹配表达式、`for` 的迭代表达式中，裸结构体字面量须加括号（`if (Point { x, y }).x > 0`），否则 `{` 会被视为块开头（§8.4）。
4. **`#` 标签检查**：`e#φ` 是带检查的恒等表达式，类型与值类别同 `e`；作为语句时丢弃值；`#{…}` 不是语法形式（`#` 后接受 `TagNot`：原子标签或 `!` 取反；`&`、`|`、`-` 须用括号写成 `#(a & b)`）。`&x#φ` 按 `&(x#φ)` 解析（草案 §8.5）。
5. **`@` 的两种含义**：表达式中为矩阵乘（级别 5）；模式中为绑定（`n @ 1..=5`）；上下文不同，不冲突（草案 §6.4）。
6. **复数字面量**：`a + bj` / `a - bj` 中 `a`、`b` 均为数值字面量时按一个复数字面量定型（仅字面量规则；`bj` 的整型/浮点后缀均可）；组件后缀须一致，否则 E-TY-016（类型规格 §3.2）。`1 + 2j` 的 `+` 与普通加法同形，语义阶段按"字面量操作数"特判；`x + 2j` 中 `x` 为一般值，按普通 `Add` 规则要求显式转换。
7. **`do { … } while cond;`**：语句；条件在 body 词法作用域内求值（可见 body 局部变量），必须为 `bool`，不得在条件中声明绑定；`continue` 跳到条件、`break` 退出；可在 `do` 前加标签（草案 §6.3）。
8. **launch**：`launch k[grid: (gx,gy,gz), block: (bx,by,bz)](args…)` 既是表达式（返回 `gpu::Launch` 句柄）也可作语句（句柄丢弃、错误在流同步时汇合，草案 §10.2）。
9. **`try { … }`**：内建块，把 `?` 收敛到块级（草案 §7.1；类型规格 §13.1）。`try` 仅在表达式起始处紧跟 `{` 时为关键字（§2.4）。
10. **`return`/`break`/`continue`**：其后的 `Expression` 尽可能长地解析，直到所在分隔符（`,` `;` `}` 等）；`break 'label;` 与 `break value;` 均可。`break` 可带标签**或**值，不可同时带两者：语法允许 `break Lifetime [Expression]`，由语义检查禁止同时出现（§9.3 裁定 5）。契约子句中的 `break`（§4.3）与循环控制的 `break` 是同一个关键字，按出现位置区分（§2.4）。

11. **块的值与分号**：块尾表达式无 `;` 时作为块值；有 `;` 时为语句、块值为 `()`。块类表达式（§6.2 `BlockLikeExpression`）作语句可省略 `;`。
12. **闭包**：`|x: i32| x + 1`、`|n| move |x: i32| x + n`；无参数闭包写作 `||`（单个 token，按空参数闭包解析，§8.2）；参数类型可省略（推断）；`move` 按所有权捕获（语义，草案 §5.3）。
13. **`?`**：仅用于返回类型匹配 `Result`/`Option`（或 `try` 块）的上下文；类型规格 §3.6。

---

## 7. 模式

```
Pattern        := OrPattern ;
OrPattern      := [ "|" ] SinglePattern { "|" SinglePattern } ;

SinglePattern  := LiteralPattern
                | IdentPattern
                | WildcardPattern
                | RestPattern
                | ParenOrTuplePattern
                | StructPattern
                | TupleStructPattern
                | SlicePattern
                | RangePattern
                | PathPattern ;

WildcardPattern := "_" ;
RestPattern     := ".." ;

IdentPattern   := [ "mut" ] IDENT [ "@" SinglePattern ] ;

NUMBER_LITERAL := INT_LIT | FLOAT_LIT ;
LiteralPattern := [ "-" ] NUMBER_LITERAL
                | BOOL_LIT | CHAR_LIT | BYTE_LIT
                | STRING_LIT | RAW_STRING_LIT | BYTE_STRING_LIT ;

RangePattern   := RangePatternBound RangeOp RangePatternBound ;
RangePatternBound := [ "-" ] NUMBER_LITERAL | ExprPath ;

ParenOrTuplePattern := "(" [ Pattern { "," Pattern } [ "," ] ] ")" ;
StructPattern  := TypePath "{" [ StructPatternFields ] "}" ;
StructPatternFields := StructPatternField { "," StructPatternField } [ "," ] ;
StructPatternField  := { OuterAttribute }
                     ( IDENT [ ":" Pattern ] | ".." ) ;
TupleStructPattern := TypePath "(" [ Pattern { "," Pattern } [ "," ] ] ")" ;
SlicePattern   := "[" [ Pattern { "," Pattern } [ "," ] ] "]" ;

PathPattern    := [ "::" ] PathIdent { "::" PathIdent }
                  [ "::" "<" GenericArgs ">" ] ;   (* 限定路径 `<T as Trait>::X` 不作模式路径 *)
```

约定：

- 模式仅出现在 `let`、`match` 分支、闭包的参数位置、函数/proc 参数、`for` 的迭代变量；trait 方法接收者 `self` 由 §3.5 的 `Receiver` 单独产生（`self` 不能出现在普通模式中）。
- `OrPattern` 允许前导 `|`（match 分支常见）。
- `IdentPattern` 的裸标识符在语义阶段解析：绑定模式，还是解析为常量/单元结构体/单元变体（`None`）的路径模式（类型规格 §13.1 match ergonomics）。
- 绑定模式自动引用/自动解引用依 Rust 2024 match ergonomics；首版无显式 `ref`/`ref mut` 与 `&` 模式（§9.3）。
- `..` 作为 rest 在元组/结构体/切片模式中至多一次（语义）。
- 负字面量模式 `-1`；浮点字面量模式允许但按语义给出警告（NaN/相等性问题）；虚数字面量不可作模式（`LiteralPattern` 不含 `IMAG_LIT`）。
- `PathPattern` 的路径不含限定形式；不得为接收者关键字 `self`（语义检查）；`Self`、`super`、`crate` 可作为前缀。路径最终须解析为常量、单元结构体或单元变体。
- 区间模式两端为字面量或常量路径；`..=` 闭区间、`..` 开区间，两端都必须给出。
- 模式中的结构体/元组结构体路径不写泛型实参以外的约束（约束由 `match`  scrutinee 类型决定）。

---

## 8. 歧义与消解

### 8.1 `>` 的切分（泛型 vs 比较）

- 类型位置 `Vec<Vec<T>>`：关闭外层实参时，`>>` 按"两个 `>`"切分；`>=`、`>>=` 等同样先关闭泛型再重新切分。
- 表达式位置只有 **turbofish** `::<...>` 引入泛型实参；裸 `<` 恒为比较运算。因此 `a < b` 不会误解析为泛型调用。
- 限定路径 `<T as Trait>::Item` 以 `<` 起始，仅出现在类型/路径允许的位置；与比较运算符的消歧由"位置语法"决定。

### 8.2 闭包的 `|` 与位或

- 表达式起始处的 `|`（含 `move |`）开始闭包参数列表；其他位置 `|` 为位或。`|x| x | 1` 在闭包体内按位或解析，语义上为闭包返回 `x | 1`。
- 词法上 `||` 是单个 token：表达式起始处的 `||` 为无参数闭包（`|| expr`、`|| -> T { … }`），非起始处为逻辑或。空参数闭包不存在 `| |` 写法（两个 `|` 之间须有 token）。

### 8.3 `<` 与泛型声明

- 项声明位置的 `<` 后接泛型参数（§3.4）；类型路径中的 `<` 后接类型实参；表达式中的 `<` 为比较。

### 8.4 结构体字面量与块

- 控制流头部（`if`/`while` 条件、`match` 被匹配表达式、`for` 迭代表达式）中的裸 `ExprPath { … }` 会被优先解释为块；结构体字面量须加括号（§6.3 规则 3）。
- 语句位置以 `ExprPath` 起始且后接 `{` 时按结构体字面量解析；该路径名字是否确为结构体由名称解析阶段检查（语义错误，不是语法歧义）。

### 8.5 `impl` 的 trait/固有形式

- `impl` 后类型若紧跟 `for`，则之前的部分为 trait 路径；否则为固有 impl。`impl Trait for Type` 与 `impl Type` 的区分不需要类型信息。

### 8.6 `assert` 语句与 `assert!` 宏

- `assert` 后紧跟 `!`（两者之间无空白/注释）且 `!` 后为定界符 `(`/`[`/`{` → 宏调用表达式语句（`assert!(cond);`）；否则为编译期断言语句，`assert` 后的 `!` 为逻辑非（`assert !N.is_zero();`）。
- `assert!` 的名称来自关键字特例（`MacroName := ExprPath | "assert"`），其余宏名为普通路径。`assert` 与 `!` 之间有空白/注释时绝不构成宏调用；因此编译期断言的括号取反须写作 `assert !(cond);`（带空白）。

### 8.7 最长匹配的书写注意事项

- `a <- b` 是移动赋值；`a < -b` 是"小于负 b"，`<` 与 `-` 之间必须有空白，否则词法合成 `<-` 而成为移动赋值。
- `a && b` 是逻辑与；`& &b`（两个借用）须写 `& &b`，否则词法合成 `&&`。
- `a ** b` 是幂；`a * *b`（乘解引用）须写 `a * *b`，否则词法合成 `**`。
- `a ..= b` 中 `..=` 是单 token；`a .. = b` 非法。
- `2j`、`2u8j` 是虚数字面量（各为单 token）；`2 j` 是两个 token；`2.0 f32` 是两个 token（后缀须紧邻）。

### 8.8 前缀与中缀 `<-`

- 表达式起始处（`(`、`,`、`return`、`break`、`f(` 的参数位等等）的 `<-` 为一元移动前缀；在两个表达式之间的 `<-` 为移动赋值。赋值 `=` 与 `let` 初始化器的 `=` 之后**不是**一元前缀位置（`= <-` 一律非法）。
- `= <-` 在任何位置都非法（§6.3 规则 1）。

### 8.9 字符字面量与生命周期/标签

- 词法先尝试字符字面量：`'` + 单个字符或转义 + 闭合 `'`（如 `'a'`、`'\n'`、`'\u{1F600}'`）→ 字符字面量；否则 `'` + 标识符 → 生命周期（`'a`、`'static`、`'_`）或循环标签（`'outer:`）。
- `'static` 没有闭合 `'`，只能是生命周期；多字符的 `'static'` 不是合法字符字面量。
- 生命周期与后续 token 无需分隔：`&'a T`、`Foo<'a>`；字符字面量自身的引号已闭合，不产生歧义。

### 8.10 标签表达式与普通表达式

- `with`/`without` 后、`trust` 的 `:` 后、`#` 后的括号内，按 `TagExpr` 解析（`&`、`|`、`!`、`-` 为集合运算而非位运算）。
- `#[when(…)]` 的参数按 token tree 保存，语义阶段按 `TagExpr` 求值。

### 8.11 `try` 与 `do`

- 表达式起始处 `try {` → `try` 块；其他位置 `try` 为普通标识符。
- `do` 仅作为 do-while 语句的起始；`do { … } while cond;` 的 `while` 后按表达式解析至 `;`。

### 8.12 match 分支的分隔

- 分支体为块类表达式（§6.2 `BlockLikeExpression`）时，其后的 `,` 可省略；非块体分支必须以 `,` 结束（最后一个分支的 `,` 可省）。
- 解析器按"块体后看有无 `,`，非块体后必须见 `,` 或 `}`"确定分支边界；非块体缺逗号时报错并提示补 `,`，不做跨分支的表达式吞并。

### 8.13 块尾表达式与块类语句

- 块内最后一个语句之后、`}` 之前的块类表达式（`Block`/`If`/`Match`/循环/`Unsafe`/`Try`）按**尾表达式**解析，其值即块值；例如 `fn f(c: bool) -> i32 { if c { 1 } else { 2 } }`。
- 块内其余位置的块类表达式按**语句**解析，值被丢弃，且可省略 `;`（§6.2 `ExpressionStatement`）。
- 若块尾块类表达式的值应被丢弃，写 `;`：`{ if c { g(); }; }` 的类型为 `()`。无 `;` 时其值参与块类型推导。
- 非块类表达式只有作为块尾时才能省略 `;`；出现在语句位置必须带 `;`。

---

## 9. 与既有文档的对照、勘误与本阶段裁定

### 9.1 与草案附录 A 的对照

本文件是草案附录 A（节选）的超集。主要补充：

| 草案附录 A 缺失/简化 | 本文件 |
|---|---|
| 词法（字面量、标点、注释） | §2 完整定义 |
| `*const`/`*mut` 裸指针类型 | §4.1 |
| 限定路径 `<T as Trait>::Item` | §4.2 |
| `use`、`mod`、`extern` 块、宏声明/调用、属性参数 | §3.9–§3.12 |
| 模式（`Pattern` 未在附录出现） | §7 |
| `#` 标签检查的操作数写作 `TagPrimary` | §6.2 统一为 `"#" TagNot`；草案附录 A 已同步 `TagNot`/`TagAtom` |
| `try` 块、`unsafe` 块、`launch` 表达式 | §6.2 |
| 泛型参数属性、字段/变体属性、语句属性 | §3.4、§3.6、§5 |
| 区间表达式完整形式（`..` 单侧、`a..`） | §6.2 `RangeExpression` |

### 9.2 跨文档勘误与同步记录

| 位置 | 问题 | 处理 |
|---|---|---|
| 草案 §6.1 表 | 区间优先级与附录 A 不一致（表中区间高于比较） | 草案 v0.3.2 已修正：区间低于 `||`、高于赋值；本文件 §6.1 为权威 |
| 草案 §2.3 | 关键字表未含 `try` | 草案 v0.3.2 已补为上下文关键字；本文件 §2.4 |
| 标签规格 §3.1（v0.2） | `TagExpr` 未列差集 `-`，草案 §8.2/附录 A 含 `-` | T6 审校已同步：标签规格 v0.3 补入 `TagDiff`（`A - B ≡ A & !B`），与本文 §3.11 一致 |
| 类型规格附录 A（v0.3） | `GenericArg := … ConstExpr …` 未细化 | 本文 §4.2 细化为 `ConstArg`（字面量/路径/`[Shape]`/`{ Expr }`）；类型规格 v0.4 附录 A 已改用 `ConstArg` 并注明见本文 §4.2 |
| 类型规格 §3.2/§12.8（v0.3） | 虚数字面量写作 `<float-literal>j`，暗示仅浮点后缀 | `review_1` 裁定整型后缀亦合法（`2u8j`）；类型规格 v0.4 已同步为"十进制数值字面量（可带整型/浮点后缀）`j`"，并明确整型组件实例化按 `std::math` 约束 |
| 标签规格 §3.1（v0.3） | 原子至多一个修饰符，`fragile`+`infectious` 组合报 E-TAG-012 | T7 review_1 裁定组合纳入 v1；标签规格 v0.4 支持 `fragile infectious`（`infectious` 单独为污点原子），本文 §3.11 已同步 |

> 本表为历史勘误记录，所列版本为当时版本；当前依据见本文件头部。

### 9.3 本阶段语法填充裁定

以下为草案未明文、但完整语法必须定形的点；本文件给出裁定，供评审确认：

1. **`extern` 省略 ABI** 时默认为 `"C"`（草案示例均写 `"C"`）。
2. **浮点字面量**小数点后必须至少一位数字（`1.` 不接受，写 `1.0`），以避免 `1..2` 与方法调用的词法歧义。
3. **虚数字面量**仅允许十进制数（`0x10j` 不合法）；数值部分可带整型后缀或浮点后缀，`2u8j`、`2.0f32j` 均为合法虚数字面量，组件类型由后缀强制（§2.5、类型规格 §3.2；`review_1` 裁定）。
4. **`unsafe` 仅为块表达式**：首版无 `unsafe fn`、`unsafe impl`（草案未定义其语义；unsafe 块 + extern 声明已覆盖现有需求）。
5. **`break` 可带标签或值，不可同时带两者**（Rust 规则；语法允许，语义检查禁止）。
6. **`do { … } while cond;` 后不加分号以外的形式**；do-while 不返回值、不可作表达式（与草案一致）。
7. **首版不收录**（语义文档未定义或列为路线图）：过程宏、`ref`/`ref mut` 模式、`&` 引用模式、raw identifier、`r#"…"#` 原始字符串、raw 字节字符串、C 字符串、结构体更新语法 `..base`、枚举判别式、关联常量、泛型关联类型（GAT）、`use …::{self}`、`for<'a>`、`async` 块、`async` 闭包、`unsafe fn`/`unsafe impl`、`impl Trait` 于 trait 方法返回（RPITIT）、`dyn*`、`if let`/`while let`/`let … else`、解构赋值、带标签块、`_` 表达式、`pub(in path)`、`&raw`、内联常量 `const {}`、类型/模式位置的宏调用、CPU 侧内联汇编。设备侧 `asm!` 为内置宏，语法形状同普通宏调用（草案 §10.6；类型规格 §8.2）。
8. **属性参数**用 token tree 保存，按属性名语义解析；未知属性名报语义错误（首版属性清单见 §3.2）。
9. **字节字面量与字节字符串** `b'x'`、`b"…"` 元素类型 `u8`；源码直写字符限 ASCII，任意字节用 `\xNN`（00–FF）；详细 API 归标准库。
10. **`#` 检查的目标表达式**可为任意 `PostfixExpression` 前缀（含方法调用、索引、`?` 等），按后缀链最左结合：`v.swap(0,1)#!success` 合法（若 `success` 为用户标签）；`#!` 不会与前缀内层属性混淆（后者只在项/语句/块起始位置）。
11. **契约目标**首版仅参数名 `IDENT`（草案附录 A）；`ensures v.field: τ` 之类的路径目标列入路线图。
12. **`thread_local` 不收录**：不是关键字；按普通路径解析并在名称解析阶段报未定义。线程局部存储列入后续功能 B-11（草案 §12、类型规格 §13.1）。
13. **`repr(C)` 带载荷枚举**：语法合法（`enum` + `#[repr(C)]`），但 FFI 检查报 E-TY-014——该布局不是 FFI-safe（类型规格 §9）；跨 FFI 使用显式标签联合体。
14. **C 专有构造不收录**：无位域、柔性数组成员、`volatile` 限定符的语法；对应能力经显式字段或 `core::ptr::{read,write}_volatile` 表达（草案 §18.3、类型规格 §9）。
15. **宏生成的特权语法**：展开结果中出现 `unsafe`、`trust`、`#[trusted]`、`extern`、`#[no_mangle]` 时报错（§3.12；草案 §2.5、§18.1）。`#[link]`、`#[export]` 与 CPU 侧内联汇编不在语法中；设备侧 `asm!` 为内置宏，用户宏展开同样不得引入（草案 §2.5、§10.6）。

---

## 10. 覆盖清单

| 草案章节 | 语法位置 |
|---|---|
| §2.1–§2.4 词法、注释、标识符、字面量 | §2.1–§2.6 |
| §2.5 宏 | §3.12、§2.8 |
| §3.2 类型语法与标签附着 | §4.1–§4.3 |
| §3.4 trait 与泛型 | §3.4、§3.7、§4.2、§4.4 |
| §4.3 生命周期 | §2.7、§3.4、§4.1、§4.2 |
| §5.1–§5.3 函数、proc、闭包 | §3.5、§6.2（`ClosureExpression`） |
| §6.1–§6.4 运算符、控制流、模式 | §6.1–§6.3、§7 |
| §7.1 `?`、`try` | §6.2、§6.3 |
| §8.2 标签声明、集合代数 | §3.11 |
| §8.3 契约 | §3.5、§3.7（`Contract`） |
| §8.5 `#`、`assert` | §5、§6.2、§8.6 |
| §8.8 条件编译、文件标签 | §3.2（`#![tags]`、`#[when]`） |
| §8.9 `trust`、`#[trusted]` | §5、§3.2 |
| §9.1 模块、use | §3.9 |
| §9.3 extern/FFI | §3.10 |
| §10.1–§10.2 执行模型、kernel 与 launch | §3.2、§6.2（`LaunchExpression`） |
| §10.3/§10.6 空间类型与底层通道 | §3.2（`#[kernel(family = …)]`）、§3.12（`asm!` 内置宏） |
| §11.1 AOT/JIT 标注 | §3.2 |
| §12 `#[par]` | §3.2、§5 |
| §13 数值、SIMD、张量 | §2.5、§4.2（`GenericArgs`） |
| §9.4 程序启动与静态初始化 | §3.8 |
| §18.1 符合性与扩展 | §3.2、§3.12、§9.3 |
| §18.3 对象表示 | §3.8、§9.3 |
| §18.5 实现限制 | §3.12、§9.3 |
| §17 语法速查 | 全文 |

（语法定义 v1.1 结束。v1.1 为 T10 review_1（Rust Reference 对照）修订：明确无 shebang（§2.1）、`\xNN` 转义与字符串行连接（§2.5）、宏重复片段/`$crate`/后随集/卫生与作用域（§2.8、§3.12）、补不收录项清单（§9.3 第 7、15 条）。v1.0 为 T10 定稿：明确 UTF-8 严格解码与换行规范化（§2.1）、标识符 NFC（§2.3）、扩展属性命名空间（§3.2）、静态初始化必须常量求值（§3.8）、声明宏纯展开与特权语法禁令（§3.12），并补 T10 裁定（§9.3）。此前 v0.4.3 按 T8 review_2 将契约子句关键字统一为 `break`：§2.4 严格关键字表只保留一个 `break`，循环控制（§6.3 `BreakExpression`）与契约负向后置保证子句（§4.3 `Clause`）按出现位置区分。此前 v0.4.2 在 §2.4 严格关键字表补入循环控制关键字 `break`。此前 v0.4.1 按 T7 review_1 允许 `fragile infectious` 组合修饰（`infectious` 单独声明为污点原子），并同步草案 v0.3.5、标签规格 v0.4、类型规格 v0.5.1 的版本引用；v0.4 为 T6 一致性审校收尾：`DoWhileStatement` 正式产生式、移除关联类型自身泛型参数（无 GAT）、`KEYWORD` 说明。）
