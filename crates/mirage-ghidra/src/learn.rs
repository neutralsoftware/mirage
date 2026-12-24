//! Studies all functions of a program, callees first, and turns that into prototypes and types.
//!
//! This takes a while for large programs, so it happens in small steps between other work.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mirage_core::cxx::{self, Runtime};
use mirage_core::{Address, CType, CallGraph, DataModel, FuncSig, Param, TypeKind, TypeLibrary};

use crate::cplus::{self, VTable};
use crate::shapes::{Fact, Prototype, Recovered, Shapes, Study};

/// Functions that seem to take more take any number of arguments.
const MOST_PARAMS: usize = 10;

#[derive(Default)]
pub struct Learning {
    /// What to study. Callees come before their callers.
    queue: Vec<Address>,
    position: usize,
    studies: Vec<(Address, Study)>,
    /// How many of the studies are part of `shapes`.
    added: usize,
    shapes: Option<Shapes>,
    is_done: bool,
    signatures: HashMap<Address, FuncSig>,
    /// What the symbols of C++ functions say, completed with what the code says.
    completed: HashMap<Address, FuncSig>,
    /// Functions that a library calls, which determines what they look like.
    callbacks: HashMap<Address, Callback>,
    /// How many pointers to interfaces were in the frames of functions that got another look.
    looked_again: HashMap<Address, usize>,
    pub found: Recovered,
}

#[derive(Clone, Debug)]
pub struct Callback {
    pub sig: FuncSig,
    pub stdcall: bool,
}

/// What is known about a function without studying it.
#[derive(Clone, Debug, Default)]
pub struct Given {
    pub sig: Option<FuncSig>,
    /// The symbol says what the parameters are, but not whether there is a `this`.
    pub is_mangled: bool,
    pub scope: Option<String>,
}

/// What the program as a whole says.
pub struct World<'a> {
    pub model: DataModel,
    pub runtime: Runtime,
    pub library: Arc<TypeLibrary>,
    pub vtables: &'a [VTable],
    /// Whether large results have a register of their own.
    pub has_result_register: bool,
    /// Whether functions of the platform remove their arguments from the stack.
    pub has_stdcall: bool,
    /// What a function returns when nothing else is known.
    pub word: CType,
    pub given: &'a dyn Fn(Address) -> Given,
    /// Prototypes of functions from elsewhere, and whether they clean up their own arguments.
    pub outside: &'a dyn Fn(Address) -> Option<Callback>,
    pub name: &'a dyn Fn(Address) -> Option<String>,
    /// Functions whose callers visibly keep the result.
    pub wanted: &'a HashSet<Address>,
}

impl World<'_> {
    /// Size of a type that may be from the standard library.
    fn size(&self, ty: &CType, found: &TypeLibrary) -> Option<u64> {
        let layout = |types: &TypeLibrary| types.layout(ty, self.model).map(|(size, _)| size);
        let standard = || match ty {
            CType::Named(name) => layout(&cxx::layout(name, self.runtime, self.model)?),
            _ => None,
        };
        layout(&self.library)
            .or_else(|| layout(found))
            .or_else(standard)
    }
}

impl Learning {
    pub fn new(functions: impl Iterator<Item = Address>, calls: &CallGraph) -> Self {
        Self {
            queue: callees_first(functions.collect(), calls),
            ..Self::default()
        }
    }

    pub fn progress(&self) -> (usize, usize) {
        let total = self.queue.len();
        match self.is_done {
            true => (total, total),
            false => (self.position.min(total.saturating_sub(1)), total.max(1)),
        }
    }

    pub fn is_done(&self) -> bool {
        self.is_done
    }

    pub fn next(&mut self) -> Option<Address> {
        let next = self.queue.get(self.position).copied()?;
        self.position += 1;
        Some(next)
    }

    /// The prototype of a function nobody knows better.
    pub fn signature(&self, address: Address) -> Option<&FuncSig> {
        self.signatures.get(&address)
    }

    /// Keeps a study. Callers get to know how many arguments the function takes right away.
    pub fn keep(&mut self, address: Address, study: Study, given: &Given) {
        if given.sig.is_none()
            && let Some(sig) = prototype(&study, None)
        {
            self.signatures.insert(address, sig);
        }
        self.studies.push((address, study));
    }

    /// Finds out what the symbol of a C++ function leaves out: whether there is a `this`, and
    /// where the result goes.
    pub fn complete(&mut self, address: Address, study: &Study, given: &Given, world: &World) {
        let Some(mut sig) = given.sig.clone() else {
            return;
        };
        let count = study.params.len();
        if study.is_regular && count == sig.params.len() + 1 {
            let is_method = sig.params.first().is_some_and(|p| p.name == "this");
            let first = match &given.scope {
                _ if !world.has_result_register
                    && sig.ret == CType::Unstated
                    && returns_first(study) =>
                {
                    Some(("result", CType::Void))
                }
                Some(scope) if !is_method => Some(("this", CType::named(scope.clone()))),
                _ => None,
            };
            if let Some((name, ty)) = first {
                let param = Param {
                    name: name.into(),
                    ty: ty.pointer_to(),
                };
                sig.params.insert(0, param);
            }
        }
        self.completed.insert(address, sig.clone());
        self.signatures.insert(address, sig);
    }

    pub fn callback(&self, address: Address) -> Option<&Callback> {
        self.callbacks.get(&address)
    }

    /// Finds functions that are given away, to be called by someone else. Returns whether there
    /// are new ones, which need another look.
    fn find_callbacks(&mut self, seen: &Recovered, world: &World) -> bool {
        let as_function = |ty: &CType| {
            let ty = match world.library.resolve(ty) {
                CType::Pointer(target) => world.library.resolve(target),
                ty => ty,
            };
            match ty {
                CType::Function(sig) => Some((**sig).clone()),
                _ => None,
            }
        };
        let mut found: Vec<(Address, Callback)> = Vec::new();
        let mut stored = seen.callbacks.clone();
        for (address, study) in &self.studies {
            let objects = seen.stack.get(address).map_or(&[][..], Vec::as_slice);
            for &(at, function) in &study.stored {
                let holder = objects.iter().filter(|(start, _)| *start <= at);
                if let Some((start, ty)) = holder.max_by_key(|(start, _)| *start)
                    && let Some(ty) = member(&world.library, ty, (at - start) as u64)
                {
                    stored.push((function, ty.clone()));
                }
            }
        }
        for (address, ty) in stored {
            if let Some(sig) = as_function(&ty) {
                let stdcall = true;
                found.push((address, Callback { sig, stdcall }));
            }
        }
        for (_, study) in &self.studies {
            let addresses: HashMap<u32, Address> = study
                .facts
                .iter()
                .filter_map(|fact| match *fact {
                    Fact::Global { address, value } => Some((value, address)),
                    _ => None,
                })
                .collect();
            for fact in &study.facts {
                if let Fact::Pass {
                    callee,
                    index,
                    value,
                } = *fact
                    && let Some(&address) = addresses.get(&value)
                    && let Some(outside) = (world.outside)(callee)
                    && let Some(param) = outside.sig.params.get(index)
                    && let Some(sig) = as_function(&param.ty)
                {
                    let stdcall = outside.stdcall;
                    found.push((address, Callback { sig, stdcall }));
                }
            }
        }
        let studied: HashSet<Address> = self.queue.iter().copied().collect();
        found.retain(|(address, _)| {
            studied.contains(address)
                && !self.callbacks.contains_key(address)
                && (world.given)(*address).sig.is_none()
        });
        let again: HashSet<Address> = found.iter().map(|(address, _)| *address).collect();
        self.studies.retain(|(address, _)| !again.contains(address));
        self.queue.extend(&again);
        self.callbacks.extend(found);
        !again.is_empty()
    }

    /// Methods that remove their own arguments confuse whoever does not know them. Once pointers
    /// to interfaces are found, the rest of the function makes more sense.
    fn look_again(&mut self) -> bool {
        let mut again = HashSet::new();
        for (address, objects) in &self.found.stack {
            let is_pointer = |ty: &CType| matches!(ty, CType::Pointer(_));
            let count = objects.iter().filter(|(_, ty)| is_pointer(ty)).count();
            let before = self.looked_again.entry(*address).or_default();
            if count > *before {
                *before = count;
                again.insert(*address);
            }
        }
        self.studies.retain(|(address, _)| !again.contains(address));
        self.queue.extend(&again);
        self.signatures
            .retain(|address, _| !again.contains(address));
        !again.is_empty()
    }

    fn given(&self, address: Address, world: &World) -> Given {
        let mut given = (world.given)(address);
        if given.sig.is_none() {
            given.sig = self.callback(address).map(|callback| callback.sig.clone());
        }
        given
    }

    /// Something that the types depend on has changed.
    pub fn restart(&mut self) {
        self.added = 0;
        self.shapes = None;
        self.is_done = false;
    }

    /// The prototype that the types start from.
    fn known(&self, address: Address, given: &Given) -> Option<FuncSig> {
        match given.is_mangled {
            true => self.completed.get(&address).cloned(),
            false => given.sig.clone(),
        }
    }

    /// Adds the next studies to the shapes. Returns whether all of them are.
    pub fn combine(&mut self, count: usize, world: &World) -> bool {
        let mut shapes = self.shapes.take().unwrap_or_else(|| {
            let classes = world.vtables.iter().map(|table| table.class.clone());
            Shapes::new(
                world.library.clone(),
                classes.collect(),
                world.model,
                world.runtime,
            )
        });
        let end = (self.added + count).min(self.studies.len());
        for (address, study) in &self.studies[self.added..end] {
            let known = self.known(*address, &self.given(*address, world));
            let known = known.map(|sig| sig.params.into_iter().map(|p| p.ty).collect::<Vec<_>>());
            shapes.add(*address, study, known.as_deref());
        }
        self.shapes = Some(shapes);
        self.added = end;
        end == self.studies.len()
    }

    /// Functions whose callers do something with the result.
    fn used_results(&self) -> HashSet<Address> {
        let mut out = HashSet::new();
        for (_, study) in &self.studies {
            let results = study.facts.iter().filter_map(|fact| match fact {
                Fact::Result { callee, value } => Some((*value, *callee)),
                _ => None,
            });
            let results: HashMap<u32, Address> = results.collect();
            for fact in &study.facts {
                let used = match *fact {
                    Fact::Pass { value, .. } => value,
                    Fact::Memory { at, value, .. } => value.unwrap_or(at),
                    _ => continue,
                };
                out.extend(results.get(&used));
            }
        }
        out
    }

    /// Decides on types and prototypes, once everything is combined.
    pub fn finish(&mut self, world: &World) {
        self.is_done = true;
        let Some(shapes) = self.shapes.take() else {
            return;
        };
        let found = shapes.finish();
        if self.find_callbacks(&found, world) {
            return self.restart();
        }
        self.found = found;
        self.signatures.clear();
        let mut used = self.used_results();
        used.extend(world.wanted);
        for (address, study) in &self.studies {
            let given = self.given(*address, world);
            let Some(found) = self.found.functions.get(address) else {
                continue;
            };
            if given.sig.is_some() && !given.is_mangled {
                // Callbacks get a pointer to anything, but they know what it is.
                if let Some(callback) = self.callbacks.get(address) {
                    let mut sig = callback.sig.clone();
                    for (param, ty) in sig.params.iter_mut().zip(&found.params) {
                        let is_better = matches!(ty, CType::Pointer(target)
                            if matches!(**target, CType::Named(_)));
                        if param.ty == CType::Void.pointer_to() && is_better {
                            param.ty = ty.clone();
                        }
                    }
                    self.signatures.insert(*address, sig);
                }
                continue;
            }
            let sig = match self.known(*address, &given) {
                Some(sig) => Some(sig),
                None => prototype(study, Some(found)),
            };
            let Some(mut sig) = sig else {
                continue;
            };
            if let Some(first) = sig.params.first_mut().filter(|p| p.name == "result")
                && let Some(ty @ CType::Pointer(_)) = found.params.first()
            {
                first.ty = ty.clone();
                sig.ret = ty.clone();
            }
            // Large objects are returned through a pointer. Small ones look different.
            if let Some(hidden @ CType::Named(_)) = &found.hidden {
                let size = world.size(hidden, &self.found.types);
                if size.is_some_and(|size| size > 16) {
                    sig.ret = hidden.clone();
                }
            }
            if sig.ret == CType::Unstated
                && let Some(ret) = &found.ret
                && !matches!(ret, CType::Unknown { .. } | CType::Array(..))
            {
                sig.ret = ret.clone();
            }
            // `return other(x);` looks like a call whose result nobody wants.
            if sig.ret == CType::Unstated && study.ret.is_none() && used.contains(address) {
                sig.ret = world.word.clone();
            }
            self.signatures.insert(*address, sig);
        }
        for objects in self.found.stack.values_mut() {
            objects.sort_by_key(|(at, _)| *at);
            let mut end = i64::MIN;
            let types = &self.found.types;
            objects.retain(|(at, ty)| {
                let Some(size) = world.size(ty, types) else {
                    return false;
                };
                let is_pointer = matches!(ty, CType::Pointer(_));
                let fits = *at >= end
                    && (size > u64::from(world.model.pointer) || is_pointer)
                    && at.saturating_add_unsigned(size) <= 0;
                if fits {
                    end = at + size as i64;
                }
                fits
            });
        }
        let function = |address: Address| {
            let sig = self.signatures.get(&address).cloned();
            let sig = sig.or_else(|| self.given(address, world).sig)?;
            Some(((world.name)(address)?, sig))
        };
        let tables = cplus::vtable_types(world.vtables, world.model.pointer, function);
        self.found.types.extend(tables);
        if world.has_stdcall && self.look_again() {
            self.restart();
        }
    }
}

/// What is at an offset in a structure.
fn member<'a>(library: &'a TypeLibrary, ty: &'a CType, at: u64) -> Option<&'a CType> {
    let CType::Named(name) = library.resolve(ty) else {
        return None;
    };
    let TypeKind::Struct { fields, .. } = &library.types.get(name)?.kind else {
        return None;
    };
    let field = fields.iter().rfind(|field| field.offset <= at)?;
    match field.offset == at {
        true => Some(member(library, &field.ty, 0).unwrap_or(&field.ty)),
        false => member(library, &field.ty, at - field.offset),
    }
}

/// Whether a function returns its first argument.
fn returns_first(study: &Study) -> bool {
    let first = study.params.first().and_then(|input| input.value);
    let ret = study.ret.as_ref().and_then(|input| input.value);
    let (Some(first), Some(ret)) = (first, ret) else {
        return false;
    };
    let mut seen = HashSet::from([ret]);
    let mut queue = vec![ret];
    while let Some(value) = queue.pop() {
        for fact in &study.facts {
            if let Fact::Same(a, b) = *fact {
                let other = match value {
                    _ if value == a => b,
                    _ if value == b => a,
                    _ => continue,
                };
                if seen.insert(other) {
                    queue.push(other);
                }
            }
        }
    }
    seen.contains(&first)
}

/// The prototype that a study suggests, with the types found later if there are any.
fn prototype(study: &Study, found: Option<&Prototype>) -> Option<FuncSig> {
    if !study.is_regular || study.params.len() > MOST_PARAMS {
        return None;
    }
    let types = |n: usize| match found.and_then(|f| f.params.get(n)) {
        Some(ty) => ty.clone(),
        // Only the size matters as long as nothing else is known.
        None => match &study.params[n].ty {
            CType::Int { size, .. } => CType::Unknown {
                size: u64::from(*size),
            },
            other => other.clone(),
        },
    };
    Some(FuncSig {
        ret: CType::Unstated,
        params: (0..study.params.len())
            .map(|n| Param {
                name: String::new(),
                ty: types(n),
            })
            .collect(),
        variadic: false,
        noreturn: !study.returns,
    })
}

/// Orders functions so that everything a function calls comes before it, except in cycles.
fn callees_first(functions: Vec<Address>, calls: &CallGraph) -> Vec<Address> {
    let wanted: HashSet<Address> = functions.iter().copied().collect();
    let mut seen = HashSet::new();
    let mut order = Vec::with_capacity(functions.len());
    for root in functions {
        if !seen.insert(root) {
            continue;
        }
        let mut stack = vec![(root, calls.callees_of(root))];
        while let Some((function, callees)) = stack.last_mut() {
            match callees.pop() {
                Some(next) if wanted.contains(&next) && seen.insert(next) => {
                    stack.push((next, calls.callees_of(next)));
                }
                Some(_) => {}
                None => {
                    order.push(*function);
                    stack.pop();
                }
            }
        }
    }
    order
}

/// Types by name that differ between two libraries. Whoever knows the old ones has to forget them.
pub fn changed(old: &TypeLibrary, new: &TypeLibrary) -> bool {
    let is_kept = |(name, def): (&String, &mirage_core::TypeDef)| {
        def.kind == TypeKind::Opaque || new.types.get(name).is_none_or(|now| now == def)
    };
    !old.types.iter().all(is_kept)
}

/// Arguments of well known functions that say how much memory they return.
pub fn allocator(name: &str) -> Option<usize> {
    let name = name.trim_start_matches('_');
    Some(match name {
        "malloc" | "valloc" | "xmalloc" | "Znwm" | "Znwj" | "Znam" | "Znaj" => 0,
        "operator new" | "operator new[]" => 0,
        "realloc" | "xrealloc" | "LocalAlloc" | "GlobalAlloc" | "malloc_type_malloc" => {
            usize::from(name != "malloc_type_malloc")
        }
        "HeapAlloc" | "RtlAllocateHeap" => 2,
        "ExAllocatePool" | "ExAllocatePoolWithTag" | "ExAllocatePool2" => 1,
        _ if name.starts_with("operator new") => 0,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirage_core::CallEdge;

    #[test]
    fn callees_come_first() {
        let edge = |caller, callee| CallEdge {
            caller,
            callee,
            call_site: caller,
        };
        let calls = CallGraph::new(vec![edge(1, 2), edge(2, 3), edge(3, 2), edge(1, 9)]);
        let order = callees_first(vec![1, 2, 3], &calls);
        assert_eq!(order, [3, 2, 1]);
    }
}
