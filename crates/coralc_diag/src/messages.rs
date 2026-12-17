//! Stable message identifiers and error code constants.
//!
//! Every identifier used by the compiler must appear in
//! `diagnostics/catalog.json`; the catalog tests enforce this list.

/// Lexical diagnostics share the parse error category.
pub const LEX_CODE: &str = "E-PAR-001";
/// Parser diagnostics use the same syntax category as lexical errors.
pub const PARSE_CODE: &str = "E-PAR-001";
/// Input/output failures.
pub const IO_CODE: &str = "E-IO-001";
/// Undefined tag reference or built-in tag redefinition.
pub const TAG_UNDEFINED_CODE: &str = "E-TAG-001";
/// Cyclic tag definition.
pub const TAG_CYCLE_CODE: &str = "E-TAG-002";
/// Call requirement is provably false.
pub const TAG_REQUIREMENT_FALSE_CODE: &str = "E-TAG-003";
/// Call requirement cannot be proven or refuted.
pub const TAG_REQUIREMENT_UNKNOWN_CODE: &str = "E-TAG-004";
/// Return guarantee or `break` clause cannot be proven.
pub const TAG_GUARANTEE_CODE: &str = "E-TAG-005";
/// `ensures` or `preserves` clause cannot be proven.
pub const TAG_CONTRACT_CODE: &str = "E-TAG-006";
/// `#` check is false.
pub const TAG_CHECK_FALSE_CODE: &str = "E-TAG-007";
/// `#` check is uncertain.
pub const TAG_CHECK_UNKNOWN_CODE: &str = "E-TAG-008";
/// Invalid place for a tag check.
pub const TAG_INVALID_PLACE_CODE: &str = "E-TAG-009";
/// Unsupported tag attachment target.
pub const TAG_INVALID_TARGET_CODE: &str = "E-TAG-010";
/// A contract clause names no parameter of the declaration.
pub const TAG_INVALID_TARGET: &str = "tag.invalid_target";
/// Element-level tag use.
pub const TAG_ELEMENT_LEVEL_CODE: &str = "E-TAG-011";
/// Modifier conflict, illegal combination or non-homogeneous definition.
pub const TAG_MODIFIER_CODE: &str = "E-TAG-012";
/// Inconsistent tag knowledge.
pub const TAG_KNOWLEDGE_CODE: &str = "E-TAG-013";
/// Compile-time `assert` is false or not constant.
pub const TAG_ASSERT_CODE: &str = "E-TAG-014";
/// `trust` usage record.
pub const TAG_TRUST_CODE: &str = "W-TAG-001";
/// `#[trusted]` usage record.
pub const TAG_TRUSTED_CODE: &str = "W-TAG-002";

/// Source is not valid UTF-8.
pub const LEX_INVALID_UTF8: &str = "lex.invalid_utf8";
/// A shebang line is not supported.
pub const LEX_SHEBANG_NOT_SUPPORTED: &str = "lex.shebang_not_supported";
/// A block comment is not terminated.
pub const LEX_UNTERMINATED_BLOCK_COMMENT: &str = "lex.unterminated_block_comment";
/// A string literal is not terminated.
pub const LEX_UNTERMINATED_STRING: &str = "lex.unterminated_string";
/// A raw string literal is not terminated.
pub const LEX_UNTERMINATED_RAW_STRING: &str = "lex.unterminated_raw_string";
/// A byte string literal is not terminated.
pub const LEX_UNTERMINATED_BYTE_STRING: &str = "lex.unterminated_byte_string";
/// A character literal or lifetime is not terminated.
pub const LEX_UNTERMINATED_CHAR: &str = "lex.unterminated_char";
/// A character literal has no content.
pub const LEX_EMPTY_CHAR_LITERAL: &str = "lex.empty_char_literal";
/// A character literal is malformed.
pub const LEX_INVALID_CHAR_LITERAL: &str = "lex.invalid_char_literal";
/// An escape sequence is not recognized.
pub const LEX_INVALID_ESCAPE: &str = "lex.invalid_escape";
/// A hexadecimal escape is malformed.
pub const LEX_INVALID_HEX_ESCAPE: &str = "lex.invalid_hex_escape";
/// A Unicode escape is malformed.
pub const LEX_INVALID_UNICODE_ESCAPE: &str = "lex.invalid_unicode_escape";
/// A hexadecimal escape is above 7F in a string or character literal.
pub const LEX_NON_ASCII_HEX_ESCAPE: &str = "lex.non_ascii_hex_escape";
/// A byte literal is not a single ASCII character.
pub const LEX_NON_ASCII_BYTE_LITERAL: &str = "lex.non_ascii_byte_literal";
/// A byte string contains a direct non-ASCII character.
pub const LEX_NON_ASCII_BYTE_STRING: &str = "lex.non_ascii_byte_string";
/// A byte escape does not fit into one byte.
pub const LEX_BYTE_ESCAPE_OUT_OF_RANGE: &str = "lex.byte_escape_out_of_range";
/// A radix prefix is not followed by a digit.
pub const LEX_MISSING_DIGITS_AFTER_RADIX: &str = "lex.missing_digits_after_radix";
/// A digit is invalid for the selected radix.
pub const LEX_INVALID_DIGIT_FOR_BASE: &str = "lex.invalid_digit_for_base";
/// An imaginary literal uses a non-decimal radix.
pub const LEX_IMAGINARY_REQUIRES_DECIMAL: &str = "lex.imaginary_requires_decimal";
/// A floating literal has no digit after the decimal point.
pub const LEX_FLOAT_REQUIRES_FRACTION: &str = "lex.float_requires_fraction";
/// An exponent has no digits.
pub const LEX_INVALID_EXPONENT: &str = "lex.invalid_exponent";
/// A keyword is used as a lifetime name.
pub const LEX_INVALID_LIFETIME_NAME: &str = "lex.invalid_lifetime_name";
/// A character cannot start a token.
pub const LEX_UNEXPECTED_CHARACTER: &str = "lex.unexpected_character";
/// Raw identifiers are not supported.
pub const LEX_RAW_IDENTIFIER_UNSUPPORTED: &str = "lex.raw_identifier_unsupported";
/// Raw strings with hash delimiters are not supported.
pub const LEX_RAW_STRING_HASH_UNSUPPORTED: &str = "lex.raw_string_hash_unsupported";
/// Raw byte strings are not supported.
pub const LEX_RAW_BYTE_STRING_UNSUPPORTED: &str = "lex.raw_byte_string_unsupported";
/// C string literals are not supported.
pub const LEX_C_STRING_UNSUPPORTED: &str = "lex.c_string_unsupported";
/// A closing delimiter does not match its opener.
pub const LEX_MISMATCHED_DELIMITER: &str = "lex.mismatched_delimiter";
/// A delimiter is not closed.
pub const LEX_UNCLOSED_DELIMITER: &str = "lex.unclosed_delimiter";
/// A closing delimiter has no opener.
pub const LEX_UNEXPECTED_CLOSING_DELIMITER: &str = "lex.unexpected_closing_delimiter";
/// A macro fragment kind is invalid.
pub const LEX_INVALID_MACRO_FRAGMENT: &str = "lex.invalid_macro_fragment";
/// Delimiter nesting exceeds the lexer limit.
pub const LEX_NESTING_LIMIT: &str = "lex.nesting_limit";
/// A required token is missing.
pub const PARSE_EXPECTED_TOKEN: &str = "parse.expected_token";
/// A required token is missing at end of file.
pub const PARSE_EXPECTED_TOKEN_EOF: &str = "parse.expected_token_eof";
/// A required identifier is missing.
pub const PARSE_EXPECTED_IDENTIFIER: &str = "parse.expected_identifier";
/// A required identifier is missing at end of file.
pub const PARSE_EXPECTED_IDENTIFIER_EOF: &str = "parse.expected_identifier_eof";
/// A required type is missing.
pub const PARSE_EXPECTED_TYPE: &str = "parse.expected_type";
/// A required type is missing at end of file.
pub const PARSE_EXPECTED_TYPE_EOF: &str = "parse.expected_type_eof";
/// A required expression is missing.
pub const PARSE_EXPECTED_EXPRESSION: &str = "parse.expected_expression";
/// A required expression is missing at end of file.
pub const PARSE_EXPECTED_EXPRESSION_EOF: &str = "parse.expected_expression_eof";
/// A required pattern is missing.
pub const PARSE_EXPECTED_PATTERN: &str = "parse.expected_pattern";
/// A required pattern is missing at end of file.
pub const PARSE_EXPECTED_PATTERN_EOF: &str = "parse.expected_pattern_eof";
/// A required item is missing.
pub const PARSE_EXPECTED_ITEM: &str = "parse.expected_item";
/// A required item is missing at end of file.
pub const PARSE_EXPECTED_ITEM_EOF: &str = "parse.expected_item_eof";
/// A required tag expression is missing.
pub const PARSE_EXPECTED_TAG: &str = "parse.expected_tag";
/// A required tag expression is missing at end of file.
pub const PARSE_EXPECTED_TAG_EOF: &str = "parse.expected_tag_eof";
/// A delimited token tree is required.
pub const PARSE_EXPECTED_DELIMITER: &str = "parse.expected_delimiter";
/// Comparison operators are chained.
pub const PARSE_CHAINED_COMPARISON: &str = "parse.chained_comparison";
/// Range operators are chained.
pub const PARSE_CHAINED_RANGE: &str = "parse.chained_range";
/// `= <-` is written where one operator is required.
pub const PARSE_ASSIGNMENT_MOVE_PREFIX: &str = "parse.assignment_move_prefix";
/// An inclusive range has no lower bound.
pub const PARSE_RANGE_MISSING_START: &str = "parse.range_missing_start";
/// An inner attribute appears where it is not allowed.
pub const PARSE_INNER_ATTRIBUTE_MISPLACED: &str = "parse.inner_attribute_misplaced";
/// Visibility uses an unknown restriction.
pub const PARSE_INVALID_VISIBILITY_RESTRICTION: &str = "parse.invalid_visibility_restriction";
/// Struct update syntax is not supported.
pub const PARSE_STRUCT_UPDATE_UNSUPPORTED: &str = "parse.struct_update_unsupported";
/// Nesting exceeds the parser limit.
pub const PARSE_RECURSION_LIMIT: &str = "parse.recursion_limit";
/// `#![tags(...)]` is malformed.
pub const CFG_INVALID_FILE_TAGS: &str = "cfg.invalid_file_tags";
/// `#[when]` is malformed.
pub const CFG_INVALID_WHEN: &str = "cfg.invalid_when";
/// A configuration tag expression is malformed.
pub const CFG_INVALID_EXPRESSION: &str = "cfg.invalid_expression";
/// A configuration tag expression nests deeper than the limit.
pub const CFG_DEPTH_LIMIT: &str = "cfg.depth_limit";
/// A macro invocation does not resolve to a user or built-in macro.
pub const MACRO_UNKNOWN: &str = "macro.unknown";
/// A user macro redefines a built-in macro name.
pub const MACRO_BUILTIN_SHADOW: &str = "macro.builtin_shadow";
/// Two macros in one scope share a name.
pub const MACRO_DUPLICATE: &str = "macro.duplicate";
/// No rule of a macro matches an invocation.
pub const MACRO_NO_MATCHING_RULE: &str = "macro.no_matching_rule";
/// A macro matcher violates the fragment or repetition invariants.
pub const MACRO_INVALID_MATCHER: &str = "macro.invalid_matcher";
/// A macro transcriber references a metavariable the matcher does not bind.
pub const MACRO_UNBOUND_METAVARIABLE: &str = "macro.unbound_metavariable";
/// Invalid repetition inside a macro transcriber.
pub const MACRO_INVALID_REPETITION: &str = "macro.invalid_repetition";
/// A macro expansion does not parse as the required syntax.
pub const MACRO_INVALID_EXPANSION: &str = "macro.invalid_expansion";
/// Macro expansion nesting exceeds the limit.
pub const MACRO_DEPTH_LIMIT: &str = "macro.depth_limit";
/// Macro expansion count exceeds the limit.
pub const MACRO_EXPANSION_LIMIT: &str = "macro.expansion_limit";
/// An expansion produces privileged syntax.
pub const MACRO_PRIVILEGED_SYNTAX: &str = "macro.privileged_syntax";
/// Name resolution and import failures share the parse error category.
pub const RESOLVE_CODE: &str = "E-PAR-001";
/// Two definitions share a name in one namespace and module.
pub const RESOLVE_DUPLICATE: &str = "resolve.duplicate";
/// A `use` path does not resolve.
pub const RESOLVE_UNKNOWN_IMPORT: &str = "resolve.unknown_import";
/// A `use` path reaches an item that is not visible from the importer.
pub const RESOLVE_PRIVATE_IMPORT: &str = "resolve.private_import";
/// A module unit does not correspond to an external module declaration.
pub const RESOLVE_ORPHAN_MODULE: &str = "resolve.orphan_module";
/// Neither candidate file of a `mod name;` declaration exists.
pub const RESOLVE_MISSING_MODULE_FILE: &str = "resolve.missing_module_file";
/// A `mod name;` declaration would load a file already being loaded.
pub const RESOLVE_MODULE_CYCLE: &str = "resolve.module_cycle";
/// Type uncertainty and unknown type-level names.
pub const TY_CODE: &str = "E-TY-001";
/// Signature annotation failures.
pub const TY_SIGNATURE_CODE: &str = "E-TY-003";
/// Type mismatches found while checking bodies.
pub const TY_MISMATCH_CODE: &str = "E-TY-002";
/// Lifetime elision failures.
pub const TY_ELISION_CODE: &str = "E-TY-018";
/// `.await` outside an async context.
pub const TY_AWAIT_CODE: &str = "E-TY-019";
/// Constant evaluation failures.
pub const TY_CONST_CODE: &str = "E-TY-011";
/// A trait obligation does not hold.
pub const TY_OBLIGATION_CODE: &str = "E-TY-004";
/// Two trait implementations overlap.
pub const TY_OVERLAP_CODE: &str = "E-TY-005";
/// A trait cannot be used behind `dyn`.
pub const TY_OBJECT_SAFETY_CODE: &str = "E-TY-008";
/// A `proc` call site cannot determine the inferred signature.
pub const TY_PROC_CODE: &str = "E-TY-012";
/// A device function violates the device-safe fragment.
pub const TY_DEVICE_CODE: &str = "E-TY-013";
/// An FFI declaration uses a non-FFI-safe type.
pub const TY_FFI_CODE: &str = "E-TY-014";
/// A deep copy requires `Copy` or `Clone`.
pub const TY_COPY_CODE: &str = "E-TY-015";
/// Complex literal component suffixes disagree.
pub const TY_COMPLEX_CODE: &str = "E-TY-016";
/// A returned reference does not borrow from any parameter.
pub const TY_RETURN_REGION_CODE: &str = "E-TY-009";
/// Borrow conflicts and use of moved values.
pub const TY_BORROW_CODE: &str = "E-TY-020";
/// Monomorphization does not terminate within the instance depth limit.
pub const TY_MONO_CODE: &str = "E-TY-010";
/// A `proc` participates in a call-graph cycle.
pub const TY_PROC_RECURSION_CODE: &str = "E-TY-021";
/// Device memory-space rules are violated.
pub const TY_DEVICE_SPACE_CODE: &str = "E-TY-023";
/// Device family qualification or inline assembly rules are violated.
pub const TY_DEVICE_FAMILY_CODE: &str = "E-TY-024";
/// An execution-model device builtin is misused.
pub const TY_DEVICE_BUILTIN_CODE: &str = "E-TY-025";
/// A structural recursion exceeds the type depth limit.
pub const TY_TYPE_DEPTH_CODE: &str = "E-TY-026";
/// Device inline assembly placement or shape is invalid.
pub const TY_DEVICE_ASM_CODE: &str = "E-TY-022";
/// A type name does not resolve.
pub const TY_UNKNOWN_TYPE: &str = "ty.unknown_type";
/// A lifetime name is not declared.
pub const TY_UNKNOWN_LIFETIME: &str = "ty.unknown_lifetime";
/// A generic parameter name is declared twice.
pub const TY_DUPLICATE_GENERIC: &str = "ty.duplicate_generic";
/// A `fn` parameter omits its type annotation.
pub const TY_MISSING_ANNOTATION: &str = "ty.missing_annotation";
/// An inference placeholder appears in an item signature.
pub const TY_INFER_IN_SIGNATURE: &str = "ty.infer_in_signature";
/// An elided output lifetime has no unique input lifetime.
pub const TY_LIFETIME_ELISION: &str = "ty.lifetime_elision";
/// Two types are not compatible.
pub const TY_TYPE_MISMATCH: &str = "ty.type_mismatch";
/// A value of non-callable type is used as a callee or field base.
pub const TY_NOT_CALLABLE: &str = "ty.not_callable";
/// A value name does not resolve inside a body.
pub const TY_UNKNOWN_VALUE: &str = "ty.unknown_value";
/// A struct has no field with the written name.
pub const TY_UNKNOWN_FIELD: &str = "ty.unknown_field";
/// A struct literal omits a declared field.
pub const TY_MISSING_FIELD: &str = "ty.missing_field";
/// A body-local inference variable is left unconstrained.
pub const TY_TYPE_UNCERTAIN: &str = "ty.type_uncertain";
/// `.await` appears outside an `async fn`.
pub const TY_AWAIT_OUTSIDE_ASYNC: &str = "ty.await_outside_async";
/// A constant expression overflows the integer range.
pub const TY_CONST_OVERFLOW: &str = "ty.const_overflow";
/// An integer literal does not fit its resolved type.
pub const TY_LITERAL_OUT_OF_RANGE: &str = "ty.literal_out_of_range";
/// A constant expression divides or takes a remainder by zero.
pub const TY_CONST_DIVISION_BY_ZERO: &str = "ty.const_division_by_zero";
/// An array length is not a constant integer expression.
pub const TY_CONST_NOT_CONSTANT: &str = "ty.const_not_constant";
/// An array length evaluates to a negative value.
pub const TY_CONST_NEGATIVE_LENGTH: &str = "ty.const_negative_length";
/// A `const`/`static` initializer calls a non-`const` function or reads a `static`.
pub const TY_INITIALIZER_NOT_CONSTANT: &str = "ty.initializer_not_constant";
/// A trait bound is not satisfied.
pub const TY_TRAIT_OBLIGATION: &str = "ty.trait_obligation";
/// Two impl headers can unify.
pub const TY_IMPL_OVERLAP: &str = "ty.impl_overlap";
/// An object-safe trait method declares its own type or const parameters.
pub const TY_OBJECT_SAFE_GENERIC: &str = "ty.object_safe_generic";
/// An object-safe trait method takes `Self` by value.
pub const TY_OBJECT_SAFE_BY_VALUE: &str = "ty.object_safe_by_value";
/// A `proc` parameter type is not determined at this call site.
pub const TY_PROC_INFERENCE: &str = "ty.proc_inference";
/// A `proc` return type is not determined at this call site.
pub const TY_PROC_RETURN_INFERENCE: &str = "ty.proc_return_inference";
/// An `async` function is marked as device code.
pub const TY_DEVICE_ASYNC: &str = "ty.device_async";
/// A device function uses a heap-allocating or otherwise forbidden type.
pub const TY_DEVICE_HEAP: &str = "ty.device_heap_type";
/// A device function uses trait objects.
pub const TY_DEVICE_DYN: &str = "ty.device_dyn";
/// A device memory-space boundary is violated.
pub const TY_DEVICE_SPACE: &str = "ty.device_space";
/// A device family qualification or `asm!` placement is violated.
pub const TY_DEVICE_FAMILY: &str = "ty.device_family";
/// A device execution-model builtin is misused.
pub const TY_DEVICE_BUILTIN: &str = "ty.device_builtin";
/// A device inline assembly invocation is misplaced or malformed.
pub const TY_DEVICE_ASM: &str = "ty.device_asm";
/// An `extern` declaration uses a non-FFI-safe type.
pub const TY_FFI_TYPE: &str = "ty.ffi_unsafe_type";
/// A `repr(C)` enum with payload cases is not FFI-safe.
pub const TY_FFI_ENUM: &str = "ty.ffi_unsafe_enum";
/// A `let` or assignment deep copy requires `Copy` or `Clone`.
pub const TY_COPY_REQUIRED: &str = "ty.copy_required";
/// The two components of a complex literal carry different suffixes.
pub const TY_COMPLEX_SUFFIX_CONFLICT: &str = "ty.complex_suffix_conflict";
/// A returned reference lifetime is not captured by any parameter.
pub const TY_RETURN_REGION: &str = "ty.ref_return_region";
/// A reference to a body local escapes through `return`.
pub const TY_RETURN_LOCAL_REF: &str = "ty.return_local_ref";
/// A place is used after its value was moved away.
pub const TY_USE_AFTER_MOVE: &str = "ty.use_after_move";
/// Where the moved value came from.
pub const TY_USE_AFTER_MOVE_ORIGIN: &str = "ty.use_after_move_origin";
/// A use conflicts with a live borrow.
pub const TY_BORROW_CONFLICT: &str = "ty.borrow_conflict";
/// Where the conflicting borrow is created.
pub const TY_BORROW_CONFLICT_LOAN: &str = "ty.borrow_conflict_loan";
/// Generic instantiation grows without bound.
pub const TY_MONO_RECURSION: &str = "ty.mono_recursion";
/// A `proc` call graph contains a cycle through this `proc`.
pub const TY_PROC_RECURSION: &str = "ty.proc_recursion";
/// Type or expression nesting exceeds the structural depth limit.
pub const TY_TYPE_DEPTH_LIMIT: &str = "ty.type_depth_limit";
/// A referenced tag is not declared.
pub const TAG_UNDEFINED: &str = "tag.undefined";
/// A built-in tag is redeclared.
pub const TAG_BUILTIN_REDEFINITION: &str = "tag.builtin_redefinition";
/// A user tag name is declared twice.
pub const TAG_DUPLICATE_DEFINITION: &str = "tag.duplicate_definition";
/// A tag definition is cyclic.
pub const TAG_CYCLE: &str = "tag.cycle";
/// A taint atom declares `fragile`.
pub const TAG_MODIFIER_CONFLICT: &str = "tag.modifier_conflict";
/// A definition mixes guarantee and taint atoms.
pub const TAG_MIXED_CLASSES: &str = "tag.mixed_classes";
/// A compound tag must declare a modifier its atoms carry.
pub const TAG_MISSING_MODIFIER: &str = "tag.missing_modifier";
/// A compound tag declares a modifier some atoms do not carry.
pub const TAG_UNEXPECTED_MODIFIER: &str = "tag.unexpected_modifier";
/// A tag expression exceeds the atom limit.
pub const TAG_EXPRESSION_LIMIT: &str = "tag.expression_limit";
/// A call argument fails a requirement.
pub const TAG_REQUIREMENT_FALSE: &str = "tag.requirement_false";
/// A call argument requirement is uncertain.
pub const TAG_REQUIREMENT_UNKNOWN: &str = "tag.requirement_unknown";
/// A return guarantee cannot be proven.
pub const TAG_GUARANTEE_UNPROVEN: &str = "tag.guarantee_unproven";
/// A `break` clause cannot be proven.
pub const TAG_BREAK_UNPROVEN: &str = "tag.break_unproven";
/// An `ensures` clause cannot be proven.
pub const TAG_ENSURES_UNPROVEN: &str = "tag.ensures_unproven";
/// A `preserves` clause cannot be proven.
pub const TAG_PRESERVES_UNPROVEN: &str = "tag.preserves_unproven";
/// A `#` check is false.
pub const TAG_CHECK_FALSE: &str = "tag.check_false";
/// A `#` check is uncertain.
pub const TAG_CHECK_UNKNOWN: &str = "tag.check_unknown";
/// A tag check targets an invalid place.
pub const TAG_INVALID_PLACE: &str = "tag.invalid_place";
/// A tag check targets a container element.
pub const TAG_ELEMENT_LEVEL: &str = "tag.element_level";
/// Tag knowledge is inconsistent.
pub const TAG_KNOWLEDGE_CONFLICT: &str = "tag.knowledge_conflict";
/// A compile-time assertion does not hold.
pub const TAG_ASSERT_FAILED: &str = "tag.assert_failed";
/// A compile-time assertion is not a constant expression.
pub const TAG_ASSERT_NOT_CONST: &str = "tag.assert_not_const";
/// A `trust` statement is recorded.
pub const TAG_TRUST_RECORDED: &str = "tag.trust_recorded";
/// A `#[trusted]` function is recorded.
pub const TAG_TRUSTED_FUNCTION: &str = "tag.trusted_function";
/// Current atom state attached to a tag diagnostic.
pub const TAG_STATE: &str = "tag.state";
/// A `?` atom was invalidated by an operation.
pub const TAG_ORIGIN_INVALIDATED: &str = "tag.origin.invalidated";
/// A `?` atom stems from a branch merge.
pub const TAG_ORIGIN_BRANCH_MERGE: &str = "tag.origin.branch_merge";
/// A `?` atom stems from a call without tag effects.
pub const TAG_ORIGIN_UNKNOWN_CALL: &str = "tag.origin.unknown_call";
/// A `?` atom stems from the function entry state.
pub const TAG_ORIGIN_ENTRY: &str = "tag.origin.entry";
/// Generic repair advice for a failed tag obligation.
pub const TAG_HELP_REPAIR: &str = "tag.help.repair";
/// Repair advice for an invalidated tag.
pub const TAG_HELP_REBUILD: &str = "tag.help.rebuild";
/// Repair advice for a branch-dependent tag.
pub const TAG_HELP_BRANCH_MERGE: &str = "tag.help.branch_merge";
/// Repair advice for a call without declared effects.
pub const TAG_HELP_UNKNOWN_CALL: &str = "tag.help.unknown_call";
/// Repair advice for a conflicting `trust` claim.
pub const TAG_HELP_CONFLICT: &str = "tag.help.conflict";
/// A source file cannot be read.
pub const IO_READ_FAILED: &str = "io.read_failed";
/// AOT-only build with a JIT or hot-reload attribute.
pub const AOT_JIT_ATTRIBUTE_CODE: &str = "E-AOT-001";
/// Message identifier for the forbidden attribute.
pub const AOT_JIT_ATTRIBUTE: &str = "aot.jit_attribute_forbidden";
/// Linking an executable for a target the host linker cannot produce.
pub const TARGET_CODE: &str = "E-TGT-001";
/// Message identifier for the cross-target link refusal.
pub const TARGET_CROSS_LINK: &str = "target.cross_link_unsupported";
/// Diagnostic-plumbing messages share one warning category.
pub const DIAG_BUDGET_CODE: &str = "W-PAR-001";
/// A stage suppressed diagnostics past its budget.
pub const DIAG_TOO_MANY_DIAGNOSTICS: &str = "diag.too_many_diagnostics";

/// All lexical message identifiers.
pub const LEX_MESSAGE_IDS: &[&str] = &[
    LEX_INVALID_UTF8,
    LEX_SHEBANG_NOT_SUPPORTED,
    LEX_UNTERMINATED_BLOCK_COMMENT,
    LEX_UNTERMINATED_STRING,
    LEX_UNTERMINATED_RAW_STRING,
    LEX_UNTERMINATED_BYTE_STRING,
    LEX_UNTERMINATED_CHAR,
    LEX_EMPTY_CHAR_LITERAL,
    LEX_INVALID_CHAR_LITERAL,
    LEX_INVALID_ESCAPE,
    LEX_INVALID_HEX_ESCAPE,
    LEX_INVALID_UNICODE_ESCAPE,
    LEX_NON_ASCII_HEX_ESCAPE,
    LEX_NON_ASCII_BYTE_LITERAL,
    LEX_NON_ASCII_BYTE_STRING,
    LEX_BYTE_ESCAPE_OUT_OF_RANGE,
    LEX_MISSING_DIGITS_AFTER_RADIX,
    LEX_INVALID_DIGIT_FOR_BASE,
    LEX_IMAGINARY_REQUIRES_DECIMAL,
    LEX_FLOAT_REQUIRES_FRACTION,
    LEX_INVALID_EXPONENT,
    LEX_INVALID_LIFETIME_NAME,
    LEX_UNEXPECTED_CHARACTER,
    LEX_RAW_IDENTIFIER_UNSUPPORTED,
    LEX_RAW_STRING_HASH_UNSUPPORTED,
    LEX_RAW_BYTE_STRING_UNSUPPORTED,
    LEX_C_STRING_UNSUPPORTED,
    LEX_MISMATCHED_DELIMITER,
    LEX_UNCLOSED_DELIMITER,
    LEX_UNEXPECTED_CLOSING_DELIMITER,
    LEX_INVALID_MACRO_FRAGMENT,
    LEX_NESTING_LIMIT,
];

/// All parser message identifiers.
pub const PARSE_MESSAGE_IDS: &[&str] = &[
    PARSE_EXPECTED_TOKEN,
    PARSE_EXPECTED_TOKEN_EOF,
    PARSE_EXPECTED_IDENTIFIER,
    PARSE_EXPECTED_IDENTIFIER_EOF,
    PARSE_EXPECTED_TYPE,
    PARSE_EXPECTED_TYPE_EOF,
    PARSE_EXPECTED_EXPRESSION,
    PARSE_EXPECTED_EXPRESSION_EOF,
    PARSE_EXPECTED_PATTERN,
    PARSE_EXPECTED_PATTERN_EOF,
    PARSE_EXPECTED_ITEM,
    PARSE_EXPECTED_ITEM_EOF,
    PARSE_EXPECTED_TAG,
    PARSE_EXPECTED_TAG_EOF,
    PARSE_EXPECTED_DELIMITER,
    PARSE_CHAINED_COMPARISON,
    PARSE_CHAINED_RANGE,
    PARSE_ASSIGNMENT_MOVE_PREFIX,
    PARSE_RANGE_MISSING_START,
    PARSE_INNER_ATTRIBUTE_MISPLACED,
    PARSE_INVALID_VISIBILITY_RESTRICTION,
    PARSE_STRUCT_UPDATE_UNSUPPORTED,
    PARSE_RECURSION_LIMIT,
];

/// All configuration message identifiers.
pub const CFG_MESSAGE_IDS: &[&str] = &[
    CFG_INVALID_FILE_TAGS,
    CFG_INVALID_WHEN,
    CFG_INVALID_EXPRESSION,
    CFG_DEPTH_LIMIT,
];

/// All macro message identifiers.
pub const MACRO_MESSAGE_IDS: &[&str] = &[
    MACRO_UNKNOWN,
    MACRO_BUILTIN_SHADOW,
    MACRO_DUPLICATE,
    MACRO_NO_MATCHING_RULE,
    MACRO_INVALID_MATCHER,
    MACRO_UNBOUND_METAVARIABLE,
    MACRO_INVALID_REPETITION,
    MACRO_INVALID_EXPANSION,
    MACRO_DEPTH_LIMIT,
    MACRO_EXPANSION_LIMIT,
    MACRO_PRIVILEGED_SYNTAX,
];

/// All resolve message identifiers.
pub const RESOLVE_MESSAGE_IDS: &[&str] = &[
    RESOLVE_DUPLICATE,
    RESOLVE_UNKNOWN_IMPORT,
    RESOLVE_PRIVATE_IMPORT,
    RESOLVE_ORPHAN_MODULE,
    RESOLVE_MISSING_MODULE_FILE,
    RESOLVE_MODULE_CYCLE,
];

/// All type checking message identifiers.
pub const TY_MESSAGE_IDS: &[&str] = &[
    TY_UNKNOWN_TYPE,
    TY_UNKNOWN_LIFETIME,
    TY_DUPLICATE_GENERIC,
    TY_MISSING_ANNOTATION,
    TY_INFER_IN_SIGNATURE,
    TY_LIFETIME_ELISION,
    TY_TYPE_MISMATCH,
    TY_NOT_CALLABLE,
    TY_UNKNOWN_VALUE,
    TY_UNKNOWN_FIELD,
    TY_MISSING_FIELD,
    TY_TYPE_UNCERTAIN,
    TY_AWAIT_OUTSIDE_ASYNC,
    TY_CONST_OVERFLOW,
    TY_LITERAL_OUT_OF_RANGE,
    TY_CONST_DIVISION_BY_ZERO,
    TY_CONST_NOT_CONSTANT,
    TY_CONST_NEGATIVE_LENGTH,
    TY_INITIALIZER_NOT_CONSTANT,
    TY_TRAIT_OBLIGATION,
    TY_IMPL_OVERLAP,
    TY_OBJECT_SAFE_GENERIC,
    TY_OBJECT_SAFE_BY_VALUE,
    TY_PROC_INFERENCE,
    TY_PROC_RETURN_INFERENCE,
    TY_DEVICE_ASYNC,
    TY_DEVICE_HEAP,
    TY_DEVICE_DYN,
    TY_DEVICE_SPACE,
    TY_DEVICE_FAMILY,
    TY_DEVICE_BUILTIN,
    TY_DEVICE_ASM,
    TY_FFI_TYPE,
    TY_FFI_ENUM,
    TY_COPY_REQUIRED,
    TY_COMPLEX_SUFFIX_CONFLICT,
    TY_RETURN_REGION,
    TY_RETURN_LOCAL_REF,
    TY_USE_AFTER_MOVE,
    TY_USE_AFTER_MOVE_ORIGIN,
    TY_BORROW_CONFLICT,
    TY_BORROW_CONFLICT_LOAN,
    TY_MONO_RECURSION,
    TY_PROC_RECURSION,
    TY_TYPE_DEPTH_LIMIT,
];

/// All tag checking message identifiers.
pub const TAG_MESSAGE_IDS: &[&str] = &[
    TAG_UNDEFINED,
    TAG_BUILTIN_REDEFINITION,
    TAG_DUPLICATE_DEFINITION,
    TAG_CYCLE,
    TAG_MODIFIER_CONFLICT,
    TAG_MIXED_CLASSES,
    TAG_MISSING_MODIFIER,
    TAG_UNEXPECTED_MODIFIER,
    TAG_EXPRESSION_LIMIT,
    TAG_REQUIREMENT_FALSE,
    TAG_REQUIREMENT_UNKNOWN,
    TAG_GUARANTEE_UNPROVEN,
    TAG_BREAK_UNPROVEN,
    TAG_ENSURES_UNPROVEN,
    TAG_PRESERVES_UNPROVEN,
    TAG_CHECK_FALSE,
    TAG_CHECK_UNKNOWN,
    TAG_INVALID_PLACE,
    TAG_INVALID_TARGET,
    TAG_ELEMENT_LEVEL,
    TAG_KNOWLEDGE_CONFLICT,
    TAG_ASSERT_FAILED,
    TAG_ASSERT_NOT_CONST,
    TAG_TRUST_RECORDED,
    TAG_TRUSTED_FUNCTION,
    TAG_STATE,
    TAG_ORIGIN_INVALIDATED,
    TAG_ORIGIN_BRANCH_MERGE,
    TAG_ORIGIN_UNKNOWN_CALL,
    TAG_ORIGIN_ENTRY,
    TAG_HELP_REPAIR,
    TAG_HELP_REBUILD,
    TAG_HELP_BRANCH_MERGE,
    TAG_HELP_UNKNOWN_CALL,
    TAG_HELP_CONFLICT,
];

/// All message identifiers known to the compiler.
pub const ALL_MESSAGE_IDS: &[&str] = &[
    LEX_INVALID_UTF8,
    LEX_SHEBANG_NOT_SUPPORTED,
    LEX_UNTERMINATED_BLOCK_COMMENT,
    LEX_UNTERMINATED_STRING,
    LEX_UNTERMINATED_RAW_STRING,
    LEX_UNTERMINATED_BYTE_STRING,
    LEX_UNTERMINATED_CHAR,
    LEX_EMPTY_CHAR_LITERAL,
    LEX_INVALID_CHAR_LITERAL,
    LEX_INVALID_ESCAPE,
    LEX_INVALID_HEX_ESCAPE,
    LEX_INVALID_UNICODE_ESCAPE,
    LEX_NON_ASCII_HEX_ESCAPE,
    LEX_NON_ASCII_BYTE_LITERAL,
    LEX_NON_ASCII_BYTE_STRING,
    LEX_BYTE_ESCAPE_OUT_OF_RANGE,
    LEX_MISSING_DIGITS_AFTER_RADIX,
    LEX_INVALID_DIGIT_FOR_BASE,
    LEX_IMAGINARY_REQUIRES_DECIMAL,
    LEX_FLOAT_REQUIRES_FRACTION,
    LEX_INVALID_EXPONENT,
    LEX_INVALID_LIFETIME_NAME,
    LEX_UNEXPECTED_CHARACTER,
    LEX_RAW_IDENTIFIER_UNSUPPORTED,
    LEX_RAW_STRING_HASH_UNSUPPORTED,
    LEX_RAW_BYTE_STRING_UNSUPPORTED,
    LEX_C_STRING_UNSUPPORTED,
    LEX_MISMATCHED_DELIMITER,
    LEX_UNCLOSED_DELIMITER,
    LEX_UNEXPECTED_CLOSING_DELIMITER,
    LEX_INVALID_MACRO_FRAGMENT,
    LEX_NESTING_LIMIT,
    PARSE_EXPECTED_TOKEN,
    PARSE_EXPECTED_TOKEN_EOF,
    PARSE_EXPECTED_IDENTIFIER,
    PARSE_EXPECTED_IDENTIFIER_EOF,
    PARSE_EXPECTED_TYPE,
    PARSE_EXPECTED_TYPE_EOF,
    PARSE_EXPECTED_EXPRESSION,
    PARSE_EXPECTED_EXPRESSION_EOF,
    PARSE_EXPECTED_PATTERN,
    PARSE_EXPECTED_PATTERN_EOF,
    PARSE_EXPECTED_ITEM,
    PARSE_EXPECTED_ITEM_EOF,
    PARSE_EXPECTED_TAG,
    PARSE_EXPECTED_TAG_EOF,
    PARSE_EXPECTED_DELIMITER,
    PARSE_CHAINED_COMPARISON,
    PARSE_CHAINED_RANGE,
    PARSE_ASSIGNMENT_MOVE_PREFIX,
    PARSE_RANGE_MISSING_START,
    PARSE_INNER_ATTRIBUTE_MISPLACED,
    PARSE_INVALID_VISIBILITY_RESTRICTION,
    PARSE_STRUCT_UPDATE_UNSUPPORTED,
    PARSE_RECURSION_LIMIT,
    CFG_INVALID_FILE_TAGS,
    CFG_INVALID_WHEN,
    CFG_INVALID_EXPRESSION,
    CFG_DEPTH_LIMIT,
    MACRO_UNKNOWN,
    MACRO_BUILTIN_SHADOW,
    MACRO_DUPLICATE,
    MACRO_NO_MATCHING_RULE,
    MACRO_INVALID_MATCHER,
    MACRO_UNBOUND_METAVARIABLE,
    MACRO_INVALID_REPETITION,
    MACRO_INVALID_EXPANSION,
    MACRO_DEPTH_LIMIT,
    MACRO_EXPANSION_LIMIT,
    MACRO_PRIVILEGED_SYNTAX,
    RESOLVE_DUPLICATE,
    RESOLVE_UNKNOWN_IMPORT,
    RESOLVE_PRIVATE_IMPORT,
    RESOLVE_ORPHAN_MODULE,
    RESOLVE_MISSING_MODULE_FILE,
    RESOLVE_MODULE_CYCLE,
    TY_UNKNOWN_TYPE,
    TY_UNKNOWN_LIFETIME,
    TY_DUPLICATE_GENERIC,
    TY_MISSING_ANNOTATION,
    TY_INFER_IN_SIGNATURE,
    TY_LIFETIME_ELISION,
    TY_TYPE_MISMATCH,
    TY_NOT_CALLABLE,
    TY_UNKNOWN_VALUE,
    TY_UNKNOWN_FIELD,
    TY_MISSING_FIELD,
    TY_TYPE_UNCERTAIN,
    TY_AWAIT_OUTSIDE_ASYNC,
    TY_CONST_OVERFLOW,
    TY_LITERAL_OUT_OF_RANGE,
    TY_CONST_DIVISION_BY_ZERO,
    TY_CONST_NOT_CONSTANT,
    TY_CONST_NEGATIVE_LENGTH,
    TY_INITIALIZER_NOT_CONSTANT,
    TY_TRAIT_OBLIGATION,
    TY_IMPL_OVERLAP,
    TY_OBJECT_SAFE_GENERIC,
    TY_OBJECT_SAFE_BY_VALUE,
    TY_PROC_INFERENCE,
    TY_PROC_RETURN_INFERENCE,
    TY_DEVICE_ASYNC,
    TY_DEVICE_HEAP,
    TY_DEVICE_DYN,
    TY_DEVICE_SPACE,
    TY_DEVICE_FAMILY,
    TY_DEVICE_BUILTIN,
    TY_DEVICE_ASM,
    TY_FFI_TYPE,
    TY_FFI_ENUM,
    TY_COPY_REQUIRED,
    TY_COMPLEX_SUFFIX_CONFLICT,
    TY_RETURN_REGION,
    TY_RETURN_LOCAL_REF,
    TY_USE_AFTER_MOVE,
    TY_USE_AFTER_MOVE_ORIGIN,
    TY_BORROW_CONFLICT,
    TY_BORROW_CONFLICT_LOAN,
    TY_MONO_RECURSION,
    TY_PROC_RECURSION,
    TY_TYPE_DEPTH_LIMIT,
    TAG_UNDEFINED,
    TAG_BUILTIN_REDEFINITION,
    TAG_DUPLICATE_DEFINITION,
    TAG_CYCLE,
    TAG_MODIFIER_CONFLICT,
    TAG_MIXED_CLASSES,
    TAG_MISSING_MODIFIER,
    TAG_UNEXPECTED_MODIFIER,
    TAG_EXPRESSION_LIMIT,
    TAG_REQUIREMENT_FALSE,
    TAG_REQUIREMENT_UNKNOWN,
    TAG_GUARANTEE_UNPROVEN,
    TAG_BREAK_UNPROVEN,
    TAG_ENSURES_UNPROVEN,
    TAG_PRESERVES_UNPROVEN,
    TAG_CHECK_FALSE,
    TAG_CHECK_UNKNOWN,
    TAG_INVALID_PLACE,
    TAG_INVALID_TARGET,
    TAG_ELEMENT_LEVEL,
    TAG_KNOWLEDGE_CONFLICT,
    TAG_ASSERT_FAILED,
    TAG_ASSERT_NOT_CONST,
    TAG_TRUST_RECORDED,
    TAG_TRUSTED_FUNCTION,
    TAG_STATE,
    TAG_ORIGIN_INVALIDATED,
    TAG_ORIGIN_BRANCH_MERGE,
    TAG_ORIGIN_UNKNOWN_CALL,
    TAG_ORIGIN_ENTRY,
    TAG_HELP_REPAIR,
    TAG_HELP_REBUILD,
    TAG_HELP_BRANCH_MERGE,
    TAG_HELP_UNKNOWN_CALL,
    TAG_HELP_CONFLICT,
    IO_READ_FAILED,
    DIAG_TOO_MANY_DIAGNOSTICS,
    AOT_JIT_ATTRIBUTE,
    TARGET_CROSS_LINK,
];
