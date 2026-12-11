# Coral_编译器_D8
Result: Reject
Reason:
1. 已确认无法进行aarch64-pc-windows-msvc测试，需要从环境支持矩阵中移除
2. coralc_codegen_cranelift/src/lowers.rs 1142~1148 & coralc_codegen_llvm/src/lowers.rs 1032~1038: 函数`constant_text`被定义了两次，且函数体完全相同
3. coralc_codegen_cranelift/src/lowers.rs 1150~1162 & coralc_codegen_llvm/src/lowers.rs 1040~1052: 函数`external_symbol`被定义了两次，且函数体完全相同
4. coralc_parser/src/parser/pattern.rs 276: `TypePath`已通过`use coralc_ast::path::{..., TypePath, ...}`导入，路径前缀`coralc_ast::path`不必要
5. coralc_parser/src/parser/pattern.rs 318: `TypePath`已通过`use coralc_ast::path::{..., TypePath, ...}`导入，路径前缀`coralc_ast::path`不必要