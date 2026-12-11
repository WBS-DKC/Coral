# Coral_编译器_D4
Result:Reject
Reason:
coralc_mir/src/build.rs 601: `BTreeSet`已通过`use std::collections::{BTreeMap, BTreeSet}`导入，路径前缀`std::collections`不必要
coralc_mir/src/build.rs 622: `BTreeSet`已通过`use std::collections::{BTreeMap, BTreeSet}`导入，路径前缀`std::collections`不必要
coralc_mir/src/build.rs 2427: `BTreeSet`已通过`use std::collections::{BTreeMap, BTreeSet}`导入，路径前缀`std::collections`不必要
coralc_mir/src/build.rs 2453: `BTreeSet`已通过`use std::collections::{BTreeMap, BTreeSet}`导入，路径前缀`std::collections`不必要
coralc_mir/src/model.rs 110: Use 'a' instead of 'an' if the following word doesn't start with a vowel sound, e.g. 'a sentence', 'a university'.
coralc_mir/tests/pipeline.rs 172: `hir`已通过`use coralc_hir::{expand, hir}`导入，路径前缀`coralc_hir`不必要
coralc_mir/tests/pipeline.rs 180: `Storage`已通过`use coralc_mir::{..., Storage, ...}`导入，路径前缀`coralc_mir`不必要
coralc_mir/tests/pipeline.rs 186: `StatementKind`已通过`use coralc_mir::{..., StatementKind, ...}`导入，路径前缀`coralc_mir`不必要
coralc_mir/tests/pipeline.rs 189: `Terminator`已通过`use coralc_mir::{..., Terminator, ...}`导入，路径前缀`coralc_mir`不必要
coralc_mir/tests/pipeline.rs 190: `TerminatorKind`已通过`use coralc_mir::{..., TerminatorKind}`导入，路径前缀`coralc_mir`不必要
coralc_mir/tests/pipeline.rs 237: `hir`已通过`use coralc_hir::{expand, hir}`导入，路径前缀`coralc_hir`不必要
coralc_typeck/src/lib.rs 5: Long sentences (48 words here) are harder to read, especially the continuous juxtaposition of six objects of the verb "reports"; consider splitting.