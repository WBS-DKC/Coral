//! Linker symbol scheme shared by every backend (design §11.4).
//!
//! The scheme is provisional: every character outside `[A-Za-z0-9_]` becomes
//! `_`, prefixed by `_coral_`. It is injective enough for the crate scope
//! compiled in one invocation and is shared so that mixed-backend linking
//! finds the same symbols regardless of which backend compiled an instance.

use coralc_mir::Callee;

/// Prefix of every mangled Coral symbol.
pub const SYMBOL_PREFIX: &str = "_coral_";

/// Symbol the runtime calls to start the program.
///
/// The wrapper exists so that `coralrt_core` never depends on whether the
/// Coral `main` item returns a value: it always sees `extern "C" fn() -> i32`.
pub const ENTRY_SYMBOL: &str = "coral_main";

/// Profile hook the instrumented tier-0 code calls on every function entry
/// (compiler design §12.8).
///
/// The JIT session provides the implementation; the argument is the profile
/// id of the entered function.
pub const PROFILE_HOOK: &str = "coral_profile_hit";

/// Import name under which instrumented tier-0 code calls the function behind
/// the trampoline of `mangled` (compiler design §12.5).
///
/// The alias points at the same stable trampoline entry as `mangled`; linking
/// calls through it lets a promoted tier-1 image replace the target while the
/// program runs.
#[must_use]
pub fn trampoline_alias(mangled: &str) -> String {
    format!("coral_tramp_{mangled}")
}

/// Mangles a Coral symbol into a linker symbol.
#[must_use]
pub fn mangle(symbol: &str) -> String {
    let mut mangled = String::with_capacity(SYMBOL_PREFIX.len() + symbol.len());
    mangled.push_str(SYMBOL_PREFIX);
    for character in symbol.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            mangled.push(character);
        } else {
            mangled.push('_');
        }
    }
    mangled
}

/// Import symbol of an opaque callee: the written name of external, method and
/// intrinsic callees, or the `module::name` path of a program function that has
/// no mono instance (such as a bodiless declaration).
#[must_use]
pub fn external_symbol(callee: &Callee) -> String {
    match callee {
        Callee::External(name) | Callee::Method(name) | Callee::Intrinsic(name) => name.clone(),
        Callee::Function { module, name, .. } => {
            let mut symbol = module.join("::");
            if !symbol.is_empty() {
                symbol.push_str("::");
            }
            symbol.push_str(name);
            symbol
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mangling_keeps_identifier_characters() {
        assert_eq!(mangle("main"), "_coral_main");
        assert_eq!(mangle("math::add::<i32>"), "_coral_math__add___i32_");
        assert_eq!(mangle("{closure#0}"), "_coral__closure_0_");
    }

    #[test]
    fn trampoline_alias_is_distinct_from_the_definition() {
        let mangled = mangle("fib");
        let alias = trampoline_alias(&mangled);
        assert_eq!(alias, "coral_tramp__coral_fib");
        assert_ne!(alias, mangled);
    }

    #[test]
    fn opaque_callees_keep_their_spelling() {
        assert_eq!(
            external_symbol(&Callee::External("puts".to_owned())),
            "puts"
        );
        assert_eq!(
            external_symbol(&Callee::Function {
                module: vec!["math".to_owned()],
                name: "add".to_owned(),
                type_args: Vec::new(),
                params: None,
            }),
            "math::add"
        );
    }
}
