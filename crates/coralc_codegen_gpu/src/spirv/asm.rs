//! SPIR-V binary assembly: instruction encoding, id allocation and module
//! section layout (SPIR-V 1.6 unified specification, §2.3).
//!
//! The module keeps one instruction buffer per header section. The SPIR-V
//! layout requires sections in a fixed order — capabilities, memory model,
//! entry points, execution modes, debug names, decorations, types and
//! globals, then function definitions — while ids are referenced across
//! sections. Instructions are therefore collected per section during
//! lowering and concatenated in [`Module::finish`]. Forward references from
//! debug and decoration instructions and from entry points are legal; type
//! and constant declarations are emitted before every use because interning
//! creates the dependencies first.

use std::collections::BTreeMap;

/// Opcode numbers of the SPIR-V 1.6 unified grammar (the subset this
/// backend emits).
pub(crate) mod op {
    pub(crate) const NAME: u16 = 5;
    pub(crate) const MEMORY_MODEL: u16 = 14;
    pub(crate) const ENTRY_POINT: u16 = 15;
    pub(crate) const EXECUTION_MODE: u16 = 16;
    pub(crate) const CAPABILITY: u16 = 17;
    pub(crate) const TYPE_VOID: u16 = 19;
    pub(crate) const TYPE_BOOL: u16 = 20;
    pub(crate) const TYPE_INT: u16 = 21;
    pub(crate) const TYPE_FLOAT: u16 = 22;
    pub(crate) const TYPE_VECTOR: u16 = 23;
    pub(crate) const TYPE_ARRAY: u16 = 28;
    pub(crate) const TYPE_RUNTIME_ARRAY: u16 = 29;
    pub(crate) const TYPE_STRUCT: u16 = 30;
    pub(crate) const TYPE_POINTER: u16 = 32;
    pub(crate) const TYPE_FUNCTION: u16 = 33;
    pub(crate) const CONSTANT_TRUE: u16 = 41;
    pub(crate) const CONSTANT_FALSE: u16 = 42;
    pub(crate) const CONSTANT: u16 = 43;
    pub(crate) const FUNCTION: u16 = 54;
    pub(crate) const FUNCTION_PARAMETER: u16 = 55;
    pub(crate) const FUNCTION_END: u16 = 56;
    pub(crate) const FUNCTION_CALL: u16 = 57;
    pub(crate) const VARIABLE: u16 = 59;
    pub(crate) const ARRAY_LENGTH: u16 = 68;
    pub(crate) const LOAD: u16 = 61;
    pub(crate) const STORE: u16 = 62;
    pub(crate) const ACCESS_CHAIN: u16 = 65;
    pub(crate) const DECORATE: u16 = 71;
    pub(crate) const MEMBER_DECORATE: u16 = 72;
    pub(crate) const COMPOSITE_EXTRACT: u16 = 81;
    pub(crate) const IS_NAN: u16 = 156;
    pub(crate) const IS_INF: u16 = 157;
    pub(crate) const SELECT: u16 = 169;
    pub(crate) const I_EQUAL: u16 = 170;
    pub(crate) const I_NOT_EQUAL: u16 = 171;
    pub(crate) const U_GREATER_THAN: u16 = 172;
    pub(crate) const S_GREATER_THAN: u16 = 173;
    pub(crate) const U_LESS_THAN: u16 = 176;
    pub(crate) const S_LESS_THAN: u16 = 177;
    pub(crate) const U_LESS_THAN_EQUAL: u16 = 178;
    pub(crate) const S_LESS_THAN_EQUAL: u16 = 179;
    pub(crate) const U_GREATER_THAN_EQUAL: u16 = 174;
    pub(crate) const S_GREATER_THAN_EQUAL: u16 = 175;
    pub(crate) const F_ORD_EQUAL: u16 = 180;
    pub(crate) const F_UNORD_NOT_EQUAL: u16 = 183;
    pub(crate) const F_ORD_LESS_THAN: u16 = 184;
    pub(crate) const F_ORD_GREATER_THAN: u16 = 186;
    pub(crate) const F_ORD_LESS_THAN_EQUAL: u16 = 188;
    pub(crate) const F_ORD_GREATER_THAN_EQUAL: u16 = 190;
    pub(crate) const LOGICAL_EQUAL: u16 = 164;
    pub(crate) const LOGICAL_NOT_EQUAL: u16 = 165;
    pub(crate) const LOGICAL_OR: u16 = 166;
    pub(crate) const LOGICAL_AND: u16 = 167;
    pub(crate) const LOGICAL_NOT: u16 = 168;
    pub(crate) const I_ADD: u16 = 128;
    pub(crate) const F_ADD: u16 = 129;
    pub(crate) const I_SUB: u16 = 130;
    pub(crate) const F_SUB: u16 = 131;
    pub(crate) const I_MUL: u16 = 132;
    pub(crate) const F_MUL: u16 = 133;
    pub(crate) const U_DIV: u16 = 134;
    pub(crate) const S_DIV: u16 = 135;
    pub(crate) const F_DIV: u16 = 136;
    pub(crate) const U_MOD: u16 = 137;
    pub(crate) const S_REM: u16 = 138;
    pub(crate) const S_NEGATE: u16 = 126;
    pub(crate) const F_NEGATE: u16 = 127;
    pub(crate) const S_CONVERT: u16 = 113;
    pub(crate) const F_CONVERT: u16 = 114;
    pub(crate) const U_CONVERT: u16 = 115;
    pub(crate) const CONVERT_S_TO_F: u16 = 111;
    pub(crate) const CONVERT_U_TO_F: u16 = 112;
    pub(crate) const CONVERT_F_TO_S: u16 = 109;
    pub(crate) const CONVERT_F_TO_U: u16 = 110;
    pub(crate) const SHIFT_RIGHT_LOGICAL: u16 = 194;
    pub(crate) const SHIFT_RIGHT_ARITHMETIC: u16 = 195;
    pub(crate) const SHIFT_LEFT_LOGICAL: u16 = 196;
    pub(crate) const BITWISE_OR: u16 = 197;
    pub(crate) const BITWISE_XOR: u16 = 198;
    pub(crate) const BITWISE_AND: u16 = 199;
    pub(crate) const NOT: u16 = 200;
    pub(crate) const CONTROL_BARRIER: u16 = 224;
    pub(crate) const MEMORY_BARRIER: u16 = 225;
    pub(crate) const ATOMIC_COMPARE_EXCHANGE: u16 = 230;
    pub(crate) const ATOMIC_I_ADD: u16 = 234;
    pub(crate) const LOOP_MERGE: u16 = 246;
    pub(crate) const SELECTION_MERGE: u16 = 247;
    pub(crate) const LABEL: u16 = 248;
    pub(crate) const BRANCH: u16 = 249;
    pub(crate) const BRANCH_CONDITIONAL: u16 = 250;
    pub(crate) const SWITCH: u16 = 251;
    pub(crate) const RETURN: u16 = 253;
    pub(crate) const RETURN_VALUE: u16 = 254;
    pub(crate) const UNREACHABLE: u16 = 255;
}

/// Execution models.
pub(crate) const EXECUTION_MODEL_GL_COMPUTE: u32 = 5;
/// Execution mode `LocalSize`.
pub(crate) const EXECUTION_MODE_LOCAL_SIZE: u32 = 17;
/// Addressing model `Logical`.
pub(crate) const ADDRESSING_LOGICAL: u32 = 0;
/// Memory model `GLSL450`.
pub(crate) const MEMORY_MODEL_GLSL450: u32 = 1;
/// Capability `Shader`.
pub(crate) const CAPABILITY_SHADER: u32 = 1;
/// Capability `Float64`.
pub(crate) const CAPABILITY_FLOAT64: u32 = 10;
/// Capability `Int64`.
pub(crate) const CAPABILITY_INT64: u32 = 11;

/// Storage classes.
pub(crate) mod storage {
    pub(crate) const INPUT: u32 = 1;
    pub(crate) const WORKGROUP: u32 = 4;
    pub(crate) const FUNCTION: u32 = 7;
    pub(crate) const PUSH_CONSTANT: u32 = 9;
    pub(crate) const STORAGE_BUFFER: u32 = 12;
}

/// Decoration numbers and built-in variable ids.
pub(crate) mod decoration {
    pub(crate) const BLOCK: u32 = 2;
    pub(crate) const ARRAY_STRIDE: u32 = 6;
    pub(crate) const BUILT_IN: u32 = 11;
    pub(crate) const BINDING: u32 = 33;
    pub(crate) const DESCRIPTOR_SET: u32 = 34;
    pub(crate) const OFFSET: u32 = 35;
}

/// Built-in variables referenced by the execution model (SPIR-V §3.32.6).
pub(crate) mod builtin {
    pub(crate) const NUM_WORKGROUPS: u32 = 24;
    pub(crate) const WORKGROUP_ID: u32 = 26;
    pub(crate) const LOCAL_INVOCATION_ID: u32 = 27;
    pub(crate) const GLOBAL_INVOCATION_ID: u32 = 28;
}

/// One instruction buffer.
#[derive(Default)]
pub(crate) struct Assembler {
    words: Vec<u32>,
}

impl Assembler {
    /// Appends one instruction: the word count and opcode header followed by
    /// the operands.
    pub(crate) fn inst(&mut self, opcode: u16, operands: &[u32]) {
        let word_count = u32::try_from(operands.len() + 1).expect("instruction length fits u32");
        debug_assert!(word_count << 16 >> 16 == word_count);
        self.words.push((word_count << 16) | u32::from(opcode));
        self.words.extend_from_slice(operands);
    }

    fn take(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.words)
    }
}

/// Interning key of one type declaration.
#[derive(Clone, PartialEq, Eq)]
enum TypeKey {
    Void,
    Bool,
    Int(u32, bool),
    Float(u32),
    Vec3U32,
    Pointer(u32, u32),
    Array(u32, u32),
    RuntimeArray(u32),
    Struct(Vec<u32>),
    Function(u32, Vec<u32>),
}

/// A SPIR-V module under construction.
pub(crate) struct Module {
    ids: u32,
    caps: Assembler,
    entry: Assembler,
    exec: Assembler,
    debug: Assembler,
    annot: Assembler,
    types: Assembler,
    pub(crate) funcs: Assembler,
    type_cache: Vec<(TypeKey, u32)>,
    const_cache: Vec<(u32, u64, u32)>,
    bool_ids: [Option<u32>; 2],
    pub(crate) workgroup: [u32; 3],
    builtin_vars: BTreeMap<u32, u32>,
    uses_int64: bool,
    uses_float64: bool,
}

impl Module {
    pub(crate) fn new(workgroup: [u32; 3]) -> Self {
        Self {
            ids: 1,
            caps: Assembler::default(),
            entry: Assembler::default(),
            exec: Assembler::default(),
            debug: Assembler::default(),
            annot: Assembler::default(),
            types: Assembler::default(),
            funcs: Assembler::default(),
            type_cache: Vec::new(),
            const_cache: Vec::new(),
            bool_ids: [None, None],
            workgroup,
            builtin_vars: BTreeMap::new(),
            uses_int64: false,
            uses_float64: false,
        }
    }

    /// Allocates a fresh result id.
    pub(crate) fn id(&mut self) -> u32 {
        let id = self.ids;
        self.ids += 1;
        id
    }

    /// Declares a module-global variable in `storage`, returning its id.
    pub(crate) fn global_variable(&mut self, pointer: u32, storage: u32) -> u32 {
        let id = self.id();
        self.types.inst(op::VARIABLE, &[pointer, id, storage]);
        id
    }

    /// Returns the type id for `key`, declaring it on first use.
    fn intern(&mut self, key: TypeKey) -> u32 {
        if let Some((_, id)) = self.type_cache.iter().find(|(k, _)| *k == key) {
            return *id;
        }
        let id = self.id();
        let (opcode, operands): (u16, Vec<u32>) = match &key {
            TypeKey::Void => (op::TYPE_VOID, vec![id]),
            TypeKey::Bool => (op::TYPE_BOOL, vec![id]),
            TypeKey::Int(bits, signed) => (op::TYPE_INT, vec![id, *bits, u32::from(*signed)]),
            TypeKey::Float(bits) => (op::TYPE_FLOAT, vec![id, *bits]),
            TypeKey::Vec3U32 => {
                let uint = self.uint();
                (op::TYPE_VECTOR, vec![id, uint, 3])
            }
            TypeKey::Pointer(storage, pointee) => (op::TYPE_POINTER, vec![id, *storage, *pointee]),
            TypeKey::Array(element, length) => (op::TYPE_ARRAY, vec![id, *element, *length]),
            TypeKey::RuntimeArray(element) => (op::TYPE_RUNTIME_ARRAY, vec![id, *element]),
            TypeKey::Struct(members) => {
                let mut operands = vec![id];
                operands.extend(members);
                (op::TYPE_STRUCT, operands)
            }
            TypeKey::Function(ret, params) => {
                let mut operands = vec![id, *ret];
                operands.extend(params);
                (op::TYPE_FUNCTION, operands)
            }
        };
        match key {
            TypeKey::Int(64, _) => self.uses_int64 = true,
            TypeKey::Float(64) => self.uses_float64 = true,
            _ => {}
        }
        self.types.inst(opcode, &operands);
        self.type_cache.push((key, id));
        id
    }

    /// Type id of `void`.
    pub(crate) fn void(&mut self) -> u32 {
        self.intern(TypeKey::Void)
    }

    /// Type id of `bool`.
    pub(crate) fn bool_ty(&mut self) -> u32 {
        self.intern(TypeKey::Bool)
    }

    /// Type id of a signed or unsigned integer.
    pub(crate) fn int(&mut self, bits: u32, signed: bool) -> u32 {
        self.intern(TypeKey::Int(bits, signed))
    }

    /// Type id of an unsigned 32-bit integer.
    pub(crate) fn uint(&mut self) -> u32 {
        self.int(32, false)
    }

    /// Type id of a float.
    pub(crate) fn float(&mut self, bits: u32) -> u32 {
        self.intern(TypeKey::Float(bits))
    }

    /// Type id of a three-component unsigned 32-bit vector.
    pub(crate) fn vec3u32(&mut self) -> u32 {
        self.intern(TypeKey::Vec3U32)
    }

    /// Type id of a pointer.
    pub(crate) fn pointer(&mut self, storage: u32, pointee: u32) -> u32 {
        self.intern(TypeKey::Pointer(storage, pointee))
    }

    /// Type id of a fixed-size array; `length` is the count constant id.
    pub(crate) fn array(&mut self, element: u32, length: u32) -> u32 {
        self.intern(TypeKey::Array(element, length))
    }

    /// Type id of a runtime-sized array.
    pub(crate) fn runtime_array(&mut self, element: u32) -> u32 {
        self.intern(TypeKey::RuntimeArray(element))
    }

    /// Type id of a structure with the given member types.
    pub(crate) fn struct_ty(&mut self, members: &[u32]) -> u32 {
        self.intern(TypeKey::Struct(members.to_vec()))
    }

    /// Type id of a function type.
    pub(crate) fn function_ty(&mut self, ret: u32, params: &[u32]) -> u32 {
        self.intern(TypeKey::Function(ret, params.to_vec()))
    }

    /// Id of an already-interned constant of type `key` holding `value`.
    fn cached_const(&self, key: u32, value: u64) -> Option<u32> {
        self.const_cache
            .iter()
            .find(|(ty, existing, _)| *ty == key && *existing == value)
            .map(|(_, _, id)| *id)
    }

    /// Interned integer constant; `bits` carries the value bit pattern of the
    /// declared width (two's complement for signed types).
    pub(crate) fn const_int(&mut self, bits: u32, signed: bool, value: u64) -> u32 {
        let key = self.int(bits, signed);
        if let Some(id) = self.cached_const(key, value) {
            return id;
        }
        let id = self.id();
        let mut operands = vec![key, id];
        operands.push(value as u32);
        if bits == 64 {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the high word is the upper half of the same 64-bit pattern"
            )]
            operands.push((value >> 32) as u32);
        }
        self.types.inst(op::CONSTANT, &operands);
        self.const_cache.push((key, value, id));
        id
    }

    /// Interned unsigned 32-bit constant.
    pub(crate) fn const_u32(&mut self, value: u32) -> u32 {
        self.const_int(32, false, u64::from(value))
    }

    /// Interned boolean constant.
    pub(crate) fn const_bool(&mut self, value: bool) -> u32 {
        let index = usize::from(value);
        if let Some(id) = self.bool_ids[index] {
            return id;
        }
        let ty = self.bool_ty();
        let id = self.id();
        let opcode = if value {
            op::CONSTANT_TRUE
        } else {
            op::CONSTANT_FALSE
        };
        self.types.inst(opcode, &[ty, id]);
        self.bool_ids[index] = Some(id);
        id
    }

    /// Interned float constant from its bit pattern.
    pub(crate) fn const_float(&mut self, bits: u32, value: u64) -> u32 {
        let key = self.float(bits);
        if let Some(id) = self.cached_const(key, value) {
            return id;
        }
        let id = self.id();
        let mut operands = vec![key, id];
        operands.push(value as u32);
        if bits == 64 {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the high word is the upper half of the same 64-bit pattern"
            )]
            operands.push((value >> 32) as u32);
        }
        self.types.inst(op::CONSTANT, &operands);
        self.const_cache.push((key, value, id));
        id
    }

    /// The module's built-in input variable for `builtin`, declared on first
    /// use.
    pub(crate) fn builtin_var(&mut self, builtin: u32) -> u32 {
        if let Some(id) = self.builtin_vars.get(&builtin) {
            return *id;
        }
        let vector = self.vec3u32();
        let pointer = self.pointer(storage::INPUT, vector);
        let id = self.id();
        self.types
            .inst(op::VARIABLE, &[pointer, id, storage::INPUT]);
        self.annot
            .inst(op::DECORATE, &[id, decoration::BUILT_IN, builtin]);
        self.builtin_vars.insert(builtin, id);
        id
    }

    /// Emits an `OpName` debug instruction.
    pub(crate) fn name(&mut self, id: u32, text: &str) {
        let mut operands = vec![id];
        push_string(&mut operands, text);
        self.debug.inst(op::NAME, &operands);
    }

    /// Emits a type or variable decoration.
    pub(crate) fn decorate(&mut self, id: u32, dec: u32, extra: &[u32]) {
        let mut operands = vec![id, dec];
        operands.extend(extra);
        self.annot.inst(op::DECORATE, &operands);
    }

    /// Emits a structure member decoration.
    pub(crate) fn member_decorate(&mut self, id: u32, member: u32, dec: u32, extra: &[u32]) {
        let mut operands = vec![id, member, dec];
        operands.extend(extra);
        self.annot.inst(op::MEMBER_DECORATE, &operands);
    }

    /// Emits an `OpEntryPoint` instruction with its interface ids.
    pub(crate) fn entry_point(&mut self, function: u32, name: &str, interface: &[u32]) {
        let mut operands = vec![EXECUTION_MODEL_GL_COMPUTE, function];
        push_string(&mut operands, name);
        operands.extend_from_slice(interface);
        self.entry.inst(op::ENTRY_POINT, &operands);
    }

    /// Emits the `LocalSize` execution mode of one entry point.
    pub(crate) fn execution_mode(&mut self, function: u32, workgroup: [u32; 3]) {
        self.exec.inst(
            op::EXECUTION_MODE,
            &[
                function,
                EXECUTION_MODE_LOCAL_SIZE,
                workgroup[0],
                workgroup[1],
                workgroup[2],
            ],
        );
    }

    /// Assembles the binary module: header, then the instruction sections in
    /// their required order (capabilities, memory model, entry points,
    /// execution modes, debug names, decorations, types and globals,
    /// functions).
    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.caps.inst(op::CAPABILITY, &[CAPABILITY_SHADER]);
        if self.uses_int64 {
            self.caps.inst(op::CAPABILITY, &[CAPABILITY_INT64]);
        }
        if self.uses_float64 {
            self.caps.inst(op::CAPABILITY, &[CAPABILITY_FLOAT64]);
        }
        let mut model = Assembler::default();
        model.inst(
            op::MEMORY_MODEL,
            &[ADDRESSING_LOGICAL, MEMORY_MODEL_GLSL450],
        );
        let mut words = vec![0x0723_0203, 0x0001_0600, 0, self.ids, 0];
        for section in [
            self.caps.take(),
            model.take(),
            self.entry.take(),
            self.exec.take(),
            self.debug.take(),
            self.annot.take(),
            self.types.take(),
            self.funcs.take(),
        ] {
            words.extend(section);
        }
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes
    }
}

/// Appends a SPIR-V literal string: UTF-8 bytes, at least one terminating
/// zero byte, padded to a word boundary.
fn push_string(operands: &mut Vec<u32>, text: &str) {
    let mut bytes = text.as_bytes().to_vec();
    let words = bytes.len() / 4 + 1;
    bytes.resize(words * 4, 0);
    for chunk in bytes.chunks(4) {
        operands.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
}
