# Coral_编译器_D2
Result:Reject
Reason:
coralc_hir/src/expand.rs 6: This word is normally spelled as one: reparsed.
coral_hir/tests/hir.rs 137: `hir`已通过`self`导入，路径前缀`coralc_hir`不必要
coral_hir/tests/hir.rs 281: `hir`已通过`self`导入，路径前缀`coralc_hir`不必要
coral_parser/src/parser/mod.rs 447:`Expr`已通过`use coralc_ast::expressions::Expr`导入，路径前缀`coralc_ast::expressions`不必要
coral_parser/src/parser/mod.rs 459:`Type`已通过`use coralc_ast::types::Type`导入，路径前缀`coralc_ast::types`不必要
coral_parser/src/parser/mod.rs 470:`Pattern`已通过`use coralc_ast::patterns::Pattern`导入，路径前缀`coralc_ast::patterns`不必要
以下问题可能是IDE静态分析器缺陷导致，不过还是请确认以下：
coralc_resolve/src/lib.rs 512: Cannot find value `RESOLVE_CODE` in module `messages`
coralc_resolve/src/lib.rs 513: Cannot find value `RESOLVE_DUPLICATE` in module `messages`
coralc_resolve/src/lib.rs 584: Cannot find value `RESOLVE_CODE` in module `messages`
coralc_resolve/src/lib.rs 585: Cannot find value `RESOLVE_ORPHAN_MODULE` in module `messages`
coralc_resolve/src/imports.rs 244: Cannot find value `RESOLVE_CODE` in module `messages`
coralc_resolve/src/imports.rs 245: Cannot find value `RESOLVE_UNKNOWN_IMPORT` in module `messages`
coralc_resolve/src/imports.rs 255: Cannot find value `RESOLVE_CODE` in module `messages`
coralc_resolve/src/imports.rs 256: Cannot find value `RESOLVE_PRIVATE_IMPORT` in module `messages`
coralc_resolve/src/imports.rs 516: Cannot find value `RESOLVE_CODE` in module `messages`
coralc_resolve/src/imports.rs 516: Cannot find value `RESOLVE_DUPLICATE` in module `messages`