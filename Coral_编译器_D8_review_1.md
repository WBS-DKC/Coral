# Coral_编译器_D8
Result:Reject
Reason:
crates/coralc_codegen_cranelift/src/jit.rs 243~248 & crates/coralc_codegen_cranelift/src/lower.rs 211~217: backend_error函数被定义了两次，且函数体完全相同
crates/coralc_driver/src/main.rs 1372: `Target`已通过`use coralc_codegen::{..., Target}`导入，路径前缀`coralc_codegen`不必要
crates/coralc_driver/src/main.rs 1404: `Target`已通过`use coralc_codegen::{..., Target}`导入，路径前缀`coralc_codegen`不必要
runtime/coralrt_jit/src/mem.rs 113: This word is normally spelled as one: multipage