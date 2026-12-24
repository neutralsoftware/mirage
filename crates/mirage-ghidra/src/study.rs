//! Reads from an analyzed function what it does with memory. `shapes` puts the facts together.

use std::collections::{HashMap, HashSet};

use ghidra_decompiler::address::Address as GhidraAddress;
use ghidra_decompiler::architecture::Architecture;
use ghidra_decompiler::funcdata::Funcdata;
use ghidra_decompiler::op::{OpId, PcodeOp};
use ghidra_decompiler::opcodes::OpCode;
use ghidra_decompiler::oplist::LinkedNode;
use ghidra_decompiler::space::SpaceType;
use ghidra_decompiler::types::{TypeFactory, TypeId, TypeMetatype, types_of};
use ghidra_decompiler::varnode::VarnodeId;
use mirage_core::{Address, CType};

use crate::shapes::{Fact, Input, Study};

/// Where an address comes from when it is not computed from a value.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Base {
    Stack(i64),
    Global(Address),
}

struct Student<'a> {
    fd: &'a Funcdata,
    glb: &'a Architecture,
    known: &'a Known<'a>,
    pointer: i32,
    values: HashMap<VarnodeId, u32>,
    bases: HashMap<Base, u32>,
    /// Values that are used as addresses.
    pointers: HashSet<VarnodeId>,
    study: Study,
}

/// What the decompiler thinks a type is.
pub fn raise(types: &TypeFactory, id: TypeId, depth: usize) -> CType {
    let ty = types.get(id);
    let size = ty.get_size().max(0) as u64;
    let name = || match ty.get_name() {
        "" => CType::Unknown { size },
        name => CType::named(name),
    };
    match ty.get_metatype() {
        TypeMetatype::Void => CType::Void,
        TypeMetatype::Bool => CType::Bool,
        _ if ty.is_enum_type() => name(),
        _ if ty.get_typedef().is_some() => name(),
        TypeMetatype::Int | TypeMetatype::Uint | TypeMetatype::Unknown if ty.is_char_print() => {
            match size {
                1 => CType::Char,
                _ => CType::WChar { size: size as u8 },
            }
        }
        kind @ (TypeMetatype::Int | TypeMetatype::Uint) if matches!(size, 1 | 2 | 4 | 8 | 16) => {
            CType::Int {
                size: size as u8,
                signed: kind == TypeMetatype::Int,
            }
        }
        TypeMetatype::Float => CType::Float { size: size as u8 },
        TypeMetatype::Struct | TypeMetatype::Union => name(),
        TypeMetatype::Ptr if depth < 4 => raise(types, ty.get_ptr_to(), depth + 1).pointer_to(),
        TypeMetatype::Ptr | TypeMetatype::PtrRel | TypeMetatype::Code => CType::Void.pointer_to(),
        TypeMetatype::Array if depth < 4 && ty.num_elements() > 0 => {
            let element = raise(types, ty.get_base(), depth + 1);
            CType::Array(Box::new(element), ty.num_elements() as u64)
        }
        _ => CType::Unknown { size },
    }
}

/// What is known about the functions of a program before any is studied.
pub struct Known<'a> {
    /// Position of the size among the arguments of functions that hand out memory.
    pub allocators: &'a HashMap<Address, usize>,
    /// The function that a pointer leads to.
    pub function: &'a dyn Fn(u64) -> Option<Address>,
    /// The interface that an identifier in memory stands for.
    pub interface: &'a dyn Fn(Address) -> Option<String>,
}

struct Prototype {
    params: Vec<(TypeId, GhidraAddress, i32)>,
    ret: TypeId,
    is_regular: bool,
}

fn prototype(fd: &mut Funcdata, glb: &Architecture) -> Prototype {
    let mut proto = std::mem::take(fd.get_func_proto_mut());
    let params = (0..proto.num_params(glb))
        .filter_map(|n| {
            let param = proto.get_param(n, glb)?;
            Some((
                param.get_type(glb),
                param.get_address(glb),
                param.get_size(glb),
            ))
        })
        .collect();
    let ret = proto.get_output_type(glb);
    let usual = glb
        .defaultfp
        .map(|model| glb.proto_models[model].get_name());
    let is_regular = usual == Some(proto.get_model_name(glb));
    *fd.get_func_proto_mut() = proto;
    Prototype {
        params,
        ret,
        is_regular,
    }
}

pub fn read(fd: &mut Funcdata, glb: &Architecture, known: &Known) -> Study {
    let proto = prototype(fd, glb);
    let mut student = Student {
        fd: &*fd,
        glb,
        known,
        pointer: glb
            .manager
            .get_default_data_space()
            .map_or(0, |space| space.get_addr_size() as i32),
        values: HashMap::new(),
        bases: HashMap::new(),
        pointers: HashSet::new(),
        study: Study {
            is_regular: proto.is_regular,
            returns: false,
            ..Study::default()
        },
    };
    let mut ops = Vec::new();
    let mut position = fd.begin_op_alive();
    while let Some(id) = position {
        ops.push(id);
        position = fd.op(id).links(PcodeOp::INSERT_LIST).next;
    }
    student.find_pointers(&ops);
    student.read_prototype(&proto);
    for &op in &ops {
        student.read_op(op);
    }
    student.read_calls();
    student.study
}

impl Student<'_> {
    fn is_pointer(&self, vn: VarnodeId) -> bool {
        self.pointers.contains(&vn)
            || types_of(self.glb)
                .get(self.fd.vn(vn).get_type())
                .get_metatype()
                == TypeMetatype::Ptr
    }

    /// Follows addresses back to where they come from.
    fn find_pointers(&mut self, ops: &[OpId]) {
        let mut queue: Vec<VarnodeId> = Vec::new();
        for &op in ops {
            let op = self.fd.op(op);
            if matches!(op.code(), OpCode::Load | OpCode::Store) {
                queue.push(op.get_in(1));
            }
        }
        while let Some(vn) = queue.pop() {
            if !self.pointers.insert(vn) {
                continue;
            }
            let Some(def) = self.fd.vn(vn).get_def() else {
                continue;
            };
            let op = self.fd.op(def);
            match op.code() {
                OpCode::Copy
                | OpCode::Cast
                | OpCode::Indirect
                | OpCode::Ptradd
                | OpCode::Ptrsub => queue.push(op.get_in(0)),
                OpCode::Multiequal => queue.extend((0..op.num_input()).map(|n| op.get_in(n))),
                OpCode::IntAdd => queue.extend(self.base_of(def).map(|(base, _)| base)),
                _ => {}
            }
        }
    }

    /// Splits a sum into the pointer and what is added to it.
    fn base_of(&self, sum: OpId) -> Option<(VarnodeId, VarnodeId)> {
        let op = self.fd.op(sum);
        let (a, b) = (op.get_in(0), op.get_in(1));
        if self.fd.vn(b).is_constant() || self.stride(b).is_some() {
            return Some((a, b));
        }
        if self.stride(a).is_some() {
            return Some((b, a));
        }
        match (self.is_pointer(a), self.is_pointer(b)) {
            (true, false) => Some((a, b)),
            (false, true) => Some((b, a)),
            _ => None,
        }
    }

    /// The constant that a product is a multiple of.
    fn stride(&self, vn: VarnodeId) -> Option<u64> {
        let op = self.fd.op(self.fd.vn(vn).get_def()?);
        if !matches!(op.code(), OpCode::IntMult | OpCode::IntLeft) {
            return None;
        }
        let by = self.fd.vn(op.get_in(1));
        if !by.is_constant() {
            return None;
        }
        let by = by.get_offset();
        let by = if op.code() == OpCode::IntLeft {
            1u64.checked_shl(by as u32)?
        } else {
            by
        };
        (1..1 << 24).contains(&by).then_some(by)
    }

    fn signed(&self, vn: VarnodeId) -> i64 {
        let vn = self.fd.vn(vn);
        let shift = 64 - (vn.get_size().clamp(1, 8) as u32) * 8;
        ((vn.get_offset() << shift) as i64) >> shift
    }

    /// Objects on the stack and in global memory have a value for their address.
    fn based(&mut self, base: Base) -> u32 {
        if let Some(&value) = self.bases.get(&base) {
            return value;
        }
        // Taking the address of arguments on the stack is how functions read `...`.
        if matches!(base, Base::Stack(at) if at >= 0) {
            self.study.is_regular = false;
        }
        let value = self.fresh();
        self.bases.insert(base, value);
        match base {
            Base::Global(address) => self.study.facts.push(Fact::Global { address, value }),
            Base::Stack(at) => self.study.stack.push((at, value)),
        }
        value
    }

    fn fresh(&mut self) -> u32 {
        self.study.values += 1;
        self.study.values - 1
    }

    /// Constants have no identity. Everything else gets a number.
    fn value(&mut self, vn: VarnodeId) -> Option<u32> {
        if let Some(&value) = self.values.get(&vn) {
            return Some(value);
        }
        let node = self.fd.vn(vn);
        if node.is_constant()
            && node.get_size() == self.pointer
            && let Some(function) = (self.known.function)(node.get_offset())
        {
            return Some(self.based(Base::Global(function)));
        }
        if node.is_constant() || node.is_spacebase() || node.is_annotation() {
            return None;
        }
        let value = self.fresh();
        self.values.insert(vn, value);
        let types = types_of(self.glb);
        let ty = raise(types, node.get_type(), 0);
        if !matches!(
            ty,
            CType::Unknown { .. } | CType::Void | CType::Int { signed: false, .. }
        ) {
            self.study.facts.push(Fact::Typed(value, ty));
        }
        if node.is_persist() && !node.is_constant() {
            let size = node.get_size().max(0) as u64;
            let at = self.based(Base::Global(node.get_offset()));
            self.study.facts.push(Fact::Memory {
                at,
                value: Some(value),
                size,
            });
        }
        Some(value)
    }

    fn read_prototype(&mut self, proto: &Prototype) {
        for (ty, at, size) in &proto.params {
            let ty = raise(types_of(self.glb), *ty, 0);
            let vn = self.fd.find_varnode_input(*size, at);
            let value = vn.and_then(|vn| self.value(vn));
            self.study.params.push(Input { ty, value });
        }
        let ret = raise(types_of(self.glb), proto.ret, 0);
        if ret != CType::Void {
            self.study.ret = Some(Input {
                ty: ret,
                value: None,
            });
        }
        let register = self.glb.translator().and_then(|t| t.get_register("x8"));
        if let Ok(place) = register {
            let at = place.get_addr();
            let vn = self.fd.find_varnode_input(8, &at);
            if let Some(vn) = vn.filter(|&vn| self.is_pointer(vn)) {
                let value = self.value(vn);
                self.study.hidden = Some(Input {
                    ty: CType::Void.pointer_to(),
                    value,
                });
            }
        }
    }

    fn same(&mut self, a: VarnodeId, b: VarnodeId) {
        if self.fd.vn(a).get_size() != self.fd.vn(b).get_size() {
            return;
        }
        if let (Some(a), Some(b)) = (self.value(a), self.value(b)) {
            self.study.facts.push(Fact::Same(a, b));
        }
    }

    fn read_op(&mut self, id: OpId) {
        let op = self.fd.op(id);
        let Some(out) = op.get_out() else {
            match op.code() {
                OpCode::Store => {
                    let size = self.fd.vn(op.get_in(2)).get_size().max(0) as u64;
                    let value = self.value(op.get_in(2));
                    if let Some(at) = self.value(op.get_in(1)) {
                        self.study.facts.push(Fact::Memory { at, value, size });
                    }
                }
                OpCode::Return if op.get_halt_type() == 0 => {
                    self.study.returns = true;
                    if op.num_input() < 2 {
                        return;
                    }
                    let mut result = op.get_in(1);
                    // Numbers in vector registers come with zeros in front.
                    if let Some(low) = self.low_part(result)
                        && let Some(ret) = self.study.ret.as_mut()
                    {
                        result = low;
                        let types = types_of(self.glb);
                        ret.ty = raise(types, self.fd.vn(low).get_type(), 0);
                    }
                    let value = self.value(result);
                    let Some(value) = value else { return };
                    if let Some(ret) = self.study.ret.as_mut() {
                        match ret.value {
                            Some(known) => self.study.facts.push(Fact::Same(known, value)),
                            None => ret.value = Some(value),
                        }
                    }
                }
                _ => {}
            }
            return;
        };
        if op.code() == OpCode::Copy
            && let Some(place) = self.stack_offset(out)
            && let Some(pointer) = self.address_of(op.get_in(0))
            && let Some(function) = (self.known.function)(pointer)
        {
            self.study.stored.push((place, function));
        }
        match op.code() {
            OpCode::Copy | OpCode::Cast | OpCode::Indirect => self.same(op.get_in(0), out),
            OpCode::Multiequal => {
                let inputs: Vec<VarnodeId> = (0..op.num_input()).map(|n| op.get_in(n)).collect();
                let step = inputs.iter().find_map(|&vn| self.step(vn, out));
                for vn in inputs {
                    match step {
                        // A pointer that walks over an array is not the array.
                        Some(step) if self.step(vn, out).is_none() => self.index(vn, out, step),
                        Some(_) => {}
                        None => self.same(vn, out),
                    }
                }
            }
            OpCode::Load => {
                let size = self.fd.vn(out).get_size().max(0) as u64;
                let value = self.value(out);
                if let Some(at) = self.value(op.get_in(1)) {
                    self.study.facts.push(Fact::Memory { at, value, size });
                }
            }
            OpCode::Ptrsub => {
                let by = self.signed(op.get_in(1));
                let base = op.get_in(0);
                let node = self.fd.vn(base);
                let known = if node.is_constant() {
                    Base::Global(self.fd.vn(op.get_in(1)).get_offset())
                } else if node.is_spacebase() {
                    Base::Stack(by)
                } else {
                    self.offset(base, out, by);
                    return;
                };
                let known = self.based(known);
                if let Some(out) = self.value(out) {
                    self.study.facts.push(Fact::Same(known, out));
                }
            }
            OpCode::Ptradd => {
                let size = self.signed(op.get_in(2));
                if self.fd.vn(op.get_in(1)).is_constant() {
                    let by = self.signed(op.get_in(1)).wrapping_mul(size);
                    self.offset(op.get_in(0), out, by);
                } else {
                    self.index(op.get_in(0), out, size.unsigned_abs());
                }
            }
            OpCode::IntAdd => {
                let Some((base, by)) = self.base_of(id) else {
                    return;
                };
                if !self.is_pointer(base) && !self.is_pointer(out) {
                    return;
                }
                if self.fd.vn(by).is_constant() {
                    let by = self.signed(by);
                    self.offset(base, out, by);
                } else if let Some(stride) = self.stride(by) {
                    self.index(base, out, stride);
                }
            }
            _ => {}
        }
    }

    /// Where in the frame a variable is.
    fn stack_offset(&self, vn: VarnodeId) -> Option<i64> {
        let node = self.fd.vn(vn);
        let space = node.get_space()?;
        (space.get_type() == SpaceType::Spacebase).then(|| {
            let shift = 64 - self.pointer.clamp(1, 8) as u32 * 8;
            ((node.get_offset() << shift) as i64) >> shift
        })
    }

    /// How far a value is from the one it was computed from in the previous round of a loop.
    fn step(&self, mut vn: VarnodeId, start: VarnodeId) -> Option<u64> {
        let mut by = 0i64;
        for _ in 0..8 {
            if vn == start {
                return (by != 0 && by.unsigned_abs() < 1 << 20).then(|| by.unsigned_abs());
            }
            let op = self.fd.op(self.fd.vn(vn).get_def()?);
            let is_fixed = op.num_input() > 1 && self.fd.vn(op.get_in(1)).is_constant();
            match op.code() {
                OpCode::Copy | OpCode::Cast | OpCode::Indirect => {}
                OpCode::IntAdd | OpCode::Ptrsub if is_fixed => {
                    by = by.wrapping_add(self.signed(op.get_in(1)));
                }
                OpCode::Ptradd if is_fixed => {
                    let count = self.signed(op.get_in(1));
                    by = by.wrapping_add(count.wrapping_mul(self.signed(op.get_in(2))));
                }
                _ => return None,
            }
            vn = op.get_in(0);
        }
        None
    }

    /// Where a value was copied from.
    fn source(&self, mut vn: VarnodeId) -> VarnodeId {
        while let Some(def) = self.fd.vn(vn).get_def() {
            let op = self.fd.op(def);
            if op.code() != OpCode::Copy {
                break;
            }
            vn = op.get_in(0);
        }
        vn
    }

    fn is_zero(&self, vn: VarnodeId) -> bool {
        self.fd.vn(self.source(vn)).constant_match(0)
    }

    /// What a value is without the zeros in front of it.
    fn low_part(&self, mut vn: VarnodeId) -> Option<VarnodeId> {
        for _ in 0..4 {
            let op = self.fd.op(self.fd.vn(vn).get_def()?);
            match op.code() {
                OpCode::Copy | OpCode::Cast => vn = op.get_in(0),
                OpCode::Piece if self.is_zero(op.get_in(0)) => {
                    let low = op.get_in(1);
                    return Some(self.source(low));
                }
                OpCode::IntZext if self.fd.vn(vn).get_size() > 8 => return Some(op.get_in(0)),
                _ => return None,
            }
        }
        None
    }

    fn offset(&mut self, from: VarnodeId, to: VarnodeId, by: i64) {
        if by.unsigned_abs() > 1 << 24 {
            return;
        }
        if let (Some(from), Some(to)) = (self.value(from), self.value(to)) {
            self.study.facts.push(Fact::Offset(from, to, by));
        }
    }

    fn index(&mut self, from: VarnodeId, to: VarnodeId, stride: u64) {
        if !self.is_pointer(from) && !self.is_pointer(to) {
            return;
        }
        if let (Some(from), Some(to)) = (self.value(from), self.value(to)) {
            self.study.facts.push(Fact::Index(from, to, stride));
        }
    }

    /// The fixed place in memory that a value is the address of.
    fn address_of(&self, vn: VarnodeId) -> Option<Address> {
        let mut vn = self.source(vn);
        if let Some(def) = self.fd.vn(vn).get_def() {
            let op = self.fd.op(def);
            match op.code() {
                OpCode::Cast => vn = self.source(op.get_in(0)),
                OpCode::Ptrsub if self.fd.vn(op.get_in(0)).is_constant() => vn = op.get_in(1),
                _ => {}
            }
        }
        let node = self.fd.vn(vn);
        node.is_constant().then(|| node.get_offset())
    }

    /// `QueryInterface(&IID_IStream, &out)` and its many relatives say what they return.
    fn read_interfaces(&mut self, call: OpId) {
        let op = self.fd.op(call);
        for slot in 1..op.num_input().saturating_sub(1) {
            let identifier = self.address_of(op.get_in(slot));
            let Some(name) = identifier.and_then(|at| (self.known.interface)(at)) else {
                continue;
            };
            if let Some(out) = self.value(op.get_in(slot + 1)) {
                let ty = CType::named(name).pointer_to().pointer_to();
                self.study.facts.push(Fact::Typed(out, ty));
            }
        }
    }

    fn read_calls(&mut self) {
        for n in 0..self.fd.num_calls() {
            let spec = self.fd.call_spec(self.fd.get_call_specs(n));
            self.read_interfaces(spec.get_op());
            let entry = spec.get_entry_address();
            if entry.is_invalid() {
                continue;
            }
            let callee = entry.get_offset();
            let op = self.fd.op(spec.get_op());
            let result = op.get_out().and_then(|out| self.value(out));
            // Input 0 is the target of the call.
            for slot in 1..op.num_input() {
                let index = slot as usize - 1;
                let vn = op.get_in(slot);
                let function = self
                    .address_of(vn)
                    .and_then(|pointer| (self.known.function)(pointer));
                let value = match function {
                    Some(function) => Some(self.based(Base::Global(function))),
                    None => self.value(vn),
                };
                if let Some(value) = value {
                    self.study.facts.push(Fact::Pass {
                        callee,
                        index,
                        value,
                    });
                } else if let Some(value) = result
                    && self.known.allocators.get(&callee) == Some(&index)
                    && self.fd.vn(vn).is_constant()
                {
                    let size = self.fd.vn(vn).get_offset();
                    self.study.facts.push(Fact::Allocated { value, size });
                }
            }
            if let Some(value) = result {
                self.study.facts.push(Fact::Result { callee, value });
            }
        }
    }
}
