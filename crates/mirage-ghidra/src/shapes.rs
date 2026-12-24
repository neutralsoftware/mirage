//! Recovers types across a whole program from how its functions use memory.
//!
//! Values that flow into each other form a class. A class that is used as a pointer has an object,
//! and objects collect the fields that code reads and writes. When two pointers meet, for example
//! as argument and parameter, their objects become one. What is left are the structures.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use mirage_core::cxx::{self, Runtime};
use mirage_core::{Address, CType, DataModel, Field, TypeKind, TypeLibrary};

use crate::cplus::VTable;

/// Something one function does with its values, which are numbered from zero.
#[derive(Clone, Debug, PartialEq)]
pub enum Fact {
    /// Both hold the same value at some time.
    Same(u32, u32),
    /// The second is the first plus a constant.
    Offset(u32, u32, i64),
    /// The second is the first plus a multiple of the last.
    Index(u32, u32, u64),
    /// Memory of `size` bytes behind `at` holds `value`.
    Memory {
        at: u32,
        value: Option<u32>,
        size: u64,
    },
    Pass {
        callee: Address,
        index: usize,
        value: u32,
    },
    Result {
        callee: Address,
        value: u32,
    },
    /// The program asked for this many bytes and got their address.
    Allocated {
        value: u32,
        size: u64,
    },
    /// The value is this address.
    Global {
        address: Address,
        value: u32,
    },
    Typed(u32, CType),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub ty: CType,
    pub value: Option<u32>,
}

/// What a function reveals about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Study {
    pub values: u32,
    pub params: Vec<Input>,
    /// Where it writes an object that is too large for registers.
    pub hidden: Option<Input>,
    /// `None` when it returns nothing.
    pub ret: Option<Input>,
    pub facts: Vec<Fact>,
    /// Addresses in the stack frame that the function uses, relative to where it starts.
    pub stack: Vec<(i64, u32)>,
    /// Functions that it keeps the address of in its stack frame.
    pub stored: Vec<(i64, Address)>,
    /// Whether it can be called like any other function: with the usual convention and a fixed
    /// number of arguments.
    pub is_regular: bool,
    pub returns: bool,
}

impl Default for Study {
    fn default() -> Self {
        Self {
            values: 0,
            params: Vec::new(),
            hidden: None,
            ret: None,
            facts: Vec::new(),
            stack: Vec::new(),
            stored: Vec::new(),
            is_regular: true,
            returns: true,
        }
    }
}

type Class = usize;
type Object = usize;

#[derive(Default)]
struct ClassData {
    parent: Class,
    points: Option<(Object, i64)>,
    ty: Option<CType>,
}

#[derive(Clone, Default)]
struct ObjectData {
    parent: Object,
    fields: BTreeMap<i64, (u64, Class)>,
    /// Arrays inside of it: the size of an element, and what elements look like.
    arrays: BTreeMap<i64, (u64, Object)>,
    /// Objects that begin somewhere inside.
    embeds: BTreeMap<i64, Object>,
    /// Distance to the next one, for objects that are walked over.
    stride: Option<u64>,
    size: Option<u64>,
    /// The name of a type that is known already.
    name: Option<String>,
    home: Option<(Address, usize)>,
}

impl ObjectData {
    fn is_blank(&self) -> bool {
        self.fields.is_empty()
            && self.arrays.is_empty()
            && self.embeds.is_empty()
            && self.name.is_none()
    }

    fn len(&self) -> usize {
        self.fields.len() + self.arrays.len() + self.embeds.len()
    }
}

/// Where the parameters and results of a function are.
#[derive(Clone, Debug, Default)]
struct Shape {
    params: Vec<(Class, CType)>,
    hidden: Option<Class>,
    ret: Option<(Class, CType)>,
    stack: Vec<(i64, Class)>,
}

/// A value that is an argument or, without an index, the result of a function.
#[derive(Clone, Copy)]
struct Call {
    callee: Address,
    index: Option<usize>,
    class: Class,
}

/// Objects with more fields than this were merged by mistake.
const MOST_FIELDS: usize = 600;

pub struct Shapes {
    classes: Vec<ClassData>,
    objects: Vec<ObjectData>,
    functions: HashMap<Address, Shape>,
    globals: BTreeMap<Address, Class>,
    named: HashMap<String, Object>,
    pending: Vec<(Class, Class)>,
    /// Calls of functions that come later.
    waiting: Vec<Call>,
    library: Arc<TypeLibrary>,
    /// Classes with virtual functions, which begin with a pointer to them.
    virtuals: BTreeSet<String>,
    pointer: u64,
    model: DataModel,
    runtime: Runtime,
}

/// How much a type says. Nothing beats the name of a structure.
fn weight(ty: &CType) -> u8 {
    match ty {
        CType::Unknown { .. } | CType::Unstated | CType::Void => 0,
        CType::Int { signed: false, .. } => 1,
        CType::Int { .. } => 2,
        CType::Pointer(target) => match &**target {
            CType::Void | CType::Unknown { .. } => 3,
            CType::Named(_) => 9,
            CType::Pointer(_) => 4 + weight(target) / 2,
            CType::Char | CType::WChar { .. } => 6,
            _ => 4,
        },
        CType::Bool | CType::Char => 3,
        CType::WChar { .. } | CType::Float { .. } => 5,
        CType::Named(_) | CType::Array(..) | CType::Function(_) => 7,
    }
}

impl Shapes {
    pub fn new(
        library: Arc<TypeLibrary>,
        virtuals: BTreeSet<String>,
        model: DataModel,
        runtime: Runtime,
    ) -> Self {
        Self {
            classes: Vec::new(),
            objects: Vec::new(),
            functions: HashMap::new(),
            globals: BTreeMap::new(),
            named: HashMap::new(),
            pending: Vec::new(),
            waiting: Vec::new(),
            library,
            virtuals,
            pointer: u64::from(model.pointer),
            model,
            runtime,
        }
    }

    fn class(&mut self) -> Class {
        let parent = self.classes.len();
        self.classes.push(ClassData {
            parent,
            ..ClassData::default()
        });
        parent
    }

    fn object(&mut self) -> Object {
        let parent = self.objects.len();
        self.objects.push(ObjectData {
            parent,
            ..ObjectData::default()
        });
        parent
    }

    fn root(&mut self, mut class: Class) -> Class {
        while self.classes[class].parent != class {
            let parent = self.classes[class].parent;
            self.classes[class].parent = self.classes[parent].parent;
            class = parent;
        }
        class
    }

    fn whole(&mut self, mut object: Object) -> Object {
        while self.objects[object].parent != object {
            let parent = self.objects[object].parent;
            self.objects[object].parent = self.objects[parent].parent;
            object = parent;
        }
        object
    }

    /// The object behind a pointer, which starts to be one now if it was not before.
    fn target(&mut self, class: Class) -> (Object, i64) {
        let class = self.root(class);
        let (object, mut at) = match self.classes[class].points {
            Some(target) => target,
            None => {
                let target = (self.object(), 0);
                self.classes[class].points = Some(target);
                target
            }
        };
        let object = self.whole(object);
        if let Some(stride) = self.objects[object].stride.filter(|&s| s > 0) {
            at = at.rem_euclid(stride as i64);
        }
        (object, at)
    }

    fn set_type(&mut self, class: Class, ty: &CType) {
        let class = self.root(class);
        if let CType::Pointer(target) = ty
            && let CType::Named(name) = &**target
            && matches!(self.library.clone().resolve(target), CType::Named(_))
        {
            self.name_target(class, name);
        }
        let known = &mut self.classes[class].ty;
        if known
            .as_ref()
            .is_none_or(|known| weight(known) < weight(ty))
        {
            *known = Some(ty.clone());
        }
    }

    /// The object that stands for all objects of a type. They all tell something about it.
    fn named(&mut self, name: &str) -> Object {
        if let Some(&known) = self.named.get(name) {
            return self.whole(known);
        }
        let object = self.object();
        self.objects[object].name = Some(name.to_string());
        self.named.insert(name.to_string(), object);
        object
    }

    /// Someone who should know says what a pointer points to.
    fn name_target(&mut self, class: Class, name: &str) {
        let (object, at) = self.target(class);
        let named = self.named(name);
        match self.objects[object].name.clone() {
            _ if object == named => {}
            _ if at != 0 => self.embed(object, at, named),
            None => self.merge(named, object),
            // Two names for one place: the first member of an object is an object as well.
            Some(other) => match (self.is_defined(name), self.is_defined(&other)) {
                (true, false) => self.embed(object, 0, named),
                (false, true) => {
                    self.classes[class].points = Some((named, 0));
                    self.embed(named, 0, object);
                }
                _ => {}
            },
        }
    }

    fn unify(&mut self, a: Class, b: Class) {
        self.pending.push((a, b));
        while let Some((a, b)) = self.pending.pop() {
            let (a, b) = (self.root(a), self.root(b));
            if a == b {
                continue;
            }
            let other = std::mem::take(&mut self.classes[b]);
            self.classes[b].parent = a;
            if let Some(ty) = other.ty
                && self.classes[a]
                    .ty
                    .as_ref()
                    .is_none_or(|known| weight(known) < weight(&ty))
            {
                self.classes[a].ty = Some(ty);
            }
            match (self.classes[a].points, other.points) {
                (None, points) => self.classes[a].points = points,
                (Some(_), None) => {}
                (Some((x, at)), Some((y, bt))) => self.meet((x, at), (y, bt)),
            }
        }
    }

    /// Two pointers turn out to be the same.
    fn meet(&mut self, (x, at): (Object, i64), (y, bt): (Object, i64)) {
        let (x, y) = (self.whole(x), self.whole(y));
        if x == y {
            if at != bt {
                self.walk(x, at.abs_diff(bt));
            }
        } else if at == bt {
            self.merge(x, y);
        } else if bt == 0 {
            self.embed(x, at, y);
        } else if at == 0 {
            self.embed(y, bt, x);
        }
    }

    fn embed(&mut self, outer: Object, at: i64, inner: Object) {
        match self.objects[outer].embeds.get(&at).copied() {
            Some(known) => self.merge(known, inner),
            None => {
                self.objects[outer].embeds.insert(at, inner);
            }
        }
    }

    /// Code goes from one object to the next one behind it.
    fn walk(&mut self, object: Object, stride: u64) {
        let object = self.whole(object);
        let stride = match self.objects[object].stride {
            Some(known) => gcd(known, stride),
            None => stride,
        };
        if stride == 0 || self.objects[object].stride == Some(stride) {
            return;
        }
        // Fields that are cut in half say that this distance is not the size of an element.
        let step = stride as i64;
        let is_cut = self.objects[object]
            .fields
            .iter()
            .any(|(at, (size, _))| at.rem_euclid(step) + *size as i64 > step);
        if is_cut {
            return;
        }
        self.objects[object].stride = Some(stride);
        let fields = std::mem::take(&mut self.objects[object].fields);
        for (at, (size, class)) in fields {
            self.add_field(object, at.rem_euclid(step), size, class);
        }
    }

    fn add_field(&mut self, object: Object, at: i64, size: u64, class: Class) {
        match self.objects[object].fields.get(&at).copied() {
            Some((known, other)) => {
                if known == size {
                    self.pending.push((other, class));
                } else if known < size {
                    self.objects[object].fields.insert(at, (size, class));
                }
            }
            None if self.objects[object].fields.len() < MOST_FIELDS => {
                self.objects[object].fields.insert(at, (size, class));
            }
            None => {}
        }
    }

    fn differ(&self, a: &ObjectData, b: &ObjectData) -> bool {
        if let (Some(a), Some(b)) = (a.stride, b.stride)
            && a != b
        {
            return true;
        }
        let (mut alike, mut unlike) = (0, 0);
        for (at, (size, _)) in &b.fields {
            match a.fields.get(at) {
                Some((other, _)) if other == size => alike += 1,
                Some(_) => unlike += 1,
                None => {
                    let end = at + *size as i64;
                    let before = a.fields.range(..at).next_back();
                    let overlaps = before
                        .is_some_and(|(start, (len, _))| start + *len as i64 > *at)
                        || a.fields.range(at..&end).next().is_some();
                    unlike += usize::from(overlaps);
                }
            }
        }
        let end = |object: &ObjectData| {
            let last = object.fields.iter().next_back();
            last.map_or(0, |(at, (size, _))| (at + *size as i64).max(0) as u64)
        };
        let too_long = |a: &ObjectData, b: &ObjectData| a.size.is_some_and(|size| end(b) > size);
        unlike > alike || too_long(a, b) || too_long(b, a)
    }

    fn merge(&mut self, a: Object, b: Object) {
        let (a, b) = (self.whole(a), self.whole(b));
        if a == b {
            return;
        }
        if let (Some(x), Some(y)) = (&self.objects[a].name, &self.objects[b].name)
            && x != y
        {
            // Two names for one place: the first member of an object is an object as well.
            match (self.is_defined(x), self.is_defined(y)) {
                (true, false) => self.embed(b, 0, a),
                (false, true) => self.embed(a, 0, b),
                _ => {}
            }
            return;
        }
        if self.differ(&self.objects[a], &self.objects[b]) {
            return;
        }
        let other = std::mem::take(&mut self.objects[b]);
        self.objects[b].parent = a;
        let known = &mut self.objects[a];
        known.name = known.name.take().or(other.name);
        known.size = match (known.size, other.size) {
            (Some(a), Some(b)) if a != b => None,
            (a, b) => a.or(b),
        };
        known.home = match (known.home, other.home) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        for (at, (size, class)) in other.fields {
            self.add_field(a, at, size, class);
        }
        for (at, (stride, element)) in other.arrays {
            self.add_array(a, at, stride, element);
        }
        for (at, inner) in other.embeds {
            let a = self.whole(a);
            self.embed(a, at, inner);
        }
        let a = self.whole(a);
        if let Some(stride) = other.stride {
            self.walk(a, stride);
        }
    }

    fn add_array(&mut self, object: Object, at: i64, stride: u64, element: Object) {
        let object = self.whole(object);
        if self.whole(element) == object {
            self.walk(object, stride);
            return;
        }
        match self.objects[object].arrays.get(&at).copied() {
            Some((known, other)) if known == stride => self.merge(other, element),
            Some(_) => {}
            None => {
                self.objects[object].arrays.insert(at, (stride, element));
            }
        }
    }

    /// Adds a function. Those it calls should come first.
    pub fn add(&mut self, address: Address, study: &Study, given: Option<&[CType]>) {
        let base = self.classes.len();
        for _ in 0..study.values {
            self.class();
        }
        let value = |n: u32| base + n as usize;
        let place = |this: &mut Self, input: &Input| match input.value {
            Some(n) => value(n),
            None => this.class(),
        };
        let mut shape = Shape::default();
        for (n, input) in study.params.iter().enumerate() {
            let class = place(self, input);
            if let Some(ty) = given.and_then(|given| given.get(n)) {
                self.set_type(class, ty);
            }
            shape.params.push((class, input.ty.clone()));
        }
        shape.hidden = study.hidden.as_ref().map(|input| place(self, input));
        shape.ret = study
            .ret
            .as_ref()
            .map(|input| (place(self, input), input.ty.clone()));
        shape.stack = study.stack.iter().map(|&(at, n)| (at, value(n))).collect();
        let own = shape.clone();
        self.functions.insert(address, shape);

        // What is where comes first, so that memory is described as part of the whole object.
        let mut facts: Vec<&Fact> = study.facts.iter().collect();
        facts.sort_by_key(|fact| match fact {
            Fact::Same(..) => 0,
            Fact::Offset(..) | Fact::Global { .. } => 1,
            Fact::Index(..) => 2,
            _ => 3,
        });
        for fact in facts {
            match fact {
                Fact::Same(a, b) => self.unify(value(*a), value(*b)),
                Fact::Typed(a, ty) => self.set_type(value(*a), ty),
                Fact::Offset(from, to, by) => {
                    let (object, at) = self.target(value(*from));
                    let class = self.root(value(*to));
                    match self.classes[class].points {
                        None => self.classes[class].points = Some((object, at + by)),
                        Some(target) => self.meet((object, at + by), target),
                    }
                }
                Fact::Index(from, to, stride) => {
                    let (object, at) = self.target(value(*from));
                    let (element, inside) = self.target(value(*to));
                    if inside == 0 {
                        self.add_array(object, at, *stride, element);
                    }
                }
                Fact::Memory { at, value: v, size } => {
                    let (object, offset) = self.target(value(*at));
                    let class = match v {
                        Some(v) => value(*v),
                        None => self.class(),
                    };
                    self.add_field(object, offset, *size, class);
                }
                Fact::Allocated { value: v, size } => {
                    let (object, at) = self.target(value(*v));
                    if at == 0 {
                        self.objects[object].size = Some(*size);
                    }
                }
                Fact::Global { address, value: v } => match self.globals.get(address).copied() {
                    Some(class) => self.unify(class, value(*v)),
                    None => {
                        self.globals.insert(*address, value(*v));
                    }
                },
                Fact::Pass { .. } | Fact::Result { .. } => {}
            }
            self.settle();
        }
        for fact in &study.facts {
            let call = match *fact {
                Fact::Pass {
                    callee,
                    index,
                    value: v,
                } => Call {
                    callee,
                    index: Some(index),
                    class: value(v),
                },
                Fact::Result { callee, value: v } => Call {
                    callee,
                    index: None,
                    class: value(v),
                },
                _ => continue,
            };
            self.connect(call);
        }
        // The first function that takes an object gives it its name.
        let hidden = own.hidden.iter().map(|&class| (class, 90));
        let ret = own.ret.iter().map(|(class, _)| (*class, 91));
        let params = own.params.iter().enumerate().map(|(n, p)| (p.0, n));
        for (class, n) in params.chain(hidden).chain(ret).collect::<Vec<_>>() {
            let class = self.root(class);
            if let Some((object, 0)) = self.classes[class].points {
                let object = self.whole(object);
                let home = &mut self.objects[object].home;
                *home = Some(home.map_or((address, n), |known| known.min((address, n))));
            }
        }
    }

    /// Ties an argument to the parameter it becomes.
    fn connect(&mut self, call: Call) {
        let Some(shape) = self.functions.get(&call.callee) else {
            self.waiting.push(call);
            return;
        };
        let place = match call.index {
            Some(n) => shape.params.get(n),
            None => shape.ret.as_ref(),
        };
        let Some(&(class, _)) = place else {
            return;
        };
        // Functions such as `free` or a list take anything. They tie nothing together.
        let class = self.root(class);
        let is_used = match self.classes[class].points {
            Some((object, _)) => {
                let object = self.whole(object);
                !self.objects[object].is_blank()
            }
            None => false,
        };
        if is_used {
            self.unify(class, call.class);
            self.settle();
        }
    }

    fn settle(&mut self) {
        while let Some((a, b)) = self.pending.pop() {
            self.unify(a, b);
        }
    }

    /// Objects inside of others that are just one value become fields, and values that belong to
    /// an array become part of it.
    fn simplify(&mut self, object: Object) {
        let embeds = std::mem::take(&mut self.objects[object].embeds);
        for (at, inner) in embeds {
            let inner = self.whole(inner);
            if self.is_structure(inner) {
                self.objects[object].embeds.insert(at, inner);
                continue;
            }
            if let Some(&(stride, element)) = self.objects[inner].arrays.get(&0) {
                self.add_array(object, at, stride, element);
            } else if let Some(&(size, class)) = self.objects[inner].fields.get(&0) {
                self.add_field(object, at, size, class);
            }
            self.settle();
        }
        // A pointer to the first element of an array looks like one to an element.
        let data = &self.objects[object];
        if let Some(&(stride, element)) = data.arrays.get(&0)
            && data.arrays.len() == 1
            && data.fields.keys().all(|&at| at < stride as i64)
        {
            let element = self.whole(element);
            if element != object && self.is_structure(element) {
                self.objects[object].arrays.clear();
                self.merge(element, object);
                self.settle();
                if self.objects[element].parent == element {
                    self.walk(element, stride);
                    self.settle();
                }
                return;
            }
        }
        for (at, (stride, element)) in self.objects[object].arrays.clone() {
            let element = self.whole(element);
            if element == object {
                self.objects[object].arrays.remove(&at);
                self.walk(object, stride);
                continue;
            }
            let Some(&(size, class)) = self.objects[element].fields.get(&0) else {
                continue;
            };
            if size != stride || self.is_structure(element) {
                continue;
            }
            let class = self.root(class);
            let later = self.objects[object].fields.range(at..);
            let later: Vec<(i64, u64, Class)> = later.map(|(&at, &(s, c))| (at, s, c)).collect();
            for (field, size, other) in later {
                let is_element = (field - at) % stride as i64 == 0 && size == stride;
                let other = self.root(other);
                let is_number = |class: Class| self.classes[class].points.is_none();
                let is_alike = other == class || (is_number(other) && is_number(class));
                if is_element && (field == at || is_alike) {
                    self.objects[object].fields.remove(&field);
                } else {
                    break;
                }
            }
        }
    }

    /// Decides on the types.
    pub fn finish(mut self) -> Recovered {
        for call in std::mem::take(&mut self.waiting) {
            if self.functions.contains_key(&call.callee) {
                self.connect(call);
            }
        }
        for object in 0..self.objects.len() {
            if self.objects[object].parent == object {
                self.simplify(object);
            }
        }
        let mut names: HashMap<Object, String> = HashMap::new();
        let mut taken: BTreeSet<String> = self.library.types.keys().cloned().collect();
        let mut homes: Vec<((Address, usize), Object)> = Vec::new();
        for object in 0..self.objects.len() {
            if self.objects[object].parent != object {
                continue;
            }
            if let Some(name) = &self.objects[object].name {
                names.insert(object, name.clone());
                continue;
            }
            let home = self.objects[object].home.unwrap_or((u64::MAX, object));
            homes.push((home, object));
        }
        homes.sort_unstable();
        // Objects inside of others have no function of their own that takes them.
        let mut count = 0;
        for (home, object) in homes {
            if !self.is_structure(object) {
                continue;
            }
            let base = match home.0 {
                u64::MAX => {
                    count += 1;
                    format!("struct_{count}")
                }
                address => format!("struct_{address:x}"),
            };
            let mut name = base.clone();
            for n in 2.. {
                if taken.insert(name.clone()) {
                    break;
                }
                name = format!("{base}_{n}");
            }
            names.insert(object, name);
        }

        let mut out = Recovered {
            callbacks: self.callbacks(),
            ..Recovered::default()
        };
        let functions: Vec<(Address, Shape)> =
            std::mem::take(&mut self.functions).into_iter().collect();
        for (address, shape) in functions {
            let mut types = Types {
                shapes: &mut self,
                names: &names,
                wanted: Vec::new(),
            };
            let params = shape
                .params
                .iter()
                .map(|(class, ty)| types.of(*class, Some(ty), 0))
                .collect();
            let hidden = shape.hidden.map(|class| match types.of(class, None, 0) {
                CType::Pointer(target) => *target,
                _ => CType::Void,
            });
            let ret = shape
                .ret
                .as_ref()
                .map(|(class, ty)| types.of(*class, Some(ty), 0));
            let stack: Vec<(i64, CType)> = shape
                .stack
                .iter()
                .filter_map(|&(at, class)| match types.of(class, None, 0) {
                    CType::Pointer(ty) if weight(&ty) >= 7 => Some((at, *ty)),
                    _ => None,
                })
                .collect();
            if !stack.is_empty() {
                out.stack.insert(address, stack);
            }
            let wanted = types.wanted;
            out.functions.insert(
                address,
                Prototype {
                    params,
                    hidden,
                    ret,
                },
            );
            self.define(wanted, &names, &mut out.types);
        }
        let globals: Vec<(Address, Class)> =
            std::mem::take(&mut self.globals).into_iter().collect();
        for (address, class) in globals {
            if out.functions.contains_key(&address) {
                continue;
            }
            let mut types = Types {
                shapes: &mut self,
                names: &names,
                wanted: Vec::new(),
            };
            // The class holds the address. The type is that of what is there.
            let CType::Pointer(ty) = types.of(class, None, 0) else {
                continue;
            };
            let wanted = types.wanted;
            if weight(&ty) >= 4 {
                out.globals.insert(address, *ty);
                self.define(wanted, &names, &mut out.types);
            }
        }
        // Classes that no code looks into still have virtual functions.
        for name in std::mem::take(&mut self.virtuals) {
            let is_open = |def: &mirage_core::TypeDef| def.kind == TypeKind::Opaque;
            if !self.is_defined(&name) && out.types.types.get(&name).is_none_or(is_open) {
                let size = self.pointer;
                let fields = vec![vtable_field(&name)];
                out.types.insert(&name, TypeKind::Struct { size, fields });
            }
        }
        out
    }

    /// Functions that the program puts into structures it did not make up itself.
    fn callbacks(&mut self) -> Vec<(Address, CType)> {
        let mut functions: HashMap<Class, Vec<Address>> = HashMap::new();
        for (address, class) in self.globals.clone() {
            if self.functions.contains_key(&address) {
                functions.entry(self.root(class)).or_default().push(address);
            }
        }
        let mut out = Vec::new();
        if functions.is_empty() {
            return out;
        }
        let library = self.library.clone();
        for object in 0..self.objects.len() {
            let data = &self.objects[object];
            let Some(name) = data.name.as_ref().filter(|_| data.parent == object) else {
                continue;
            };
            let Some(TypeKind::Struct { fields, .. }) = library.types.get(name).map(|d| &d.kind)
            else {
                continue;
            };
            for (at, (_, class)) in data.fields.clone() {
                let field = fields.iter().find(|field| field.offset as i64 == at);
                let stored = functions.get(&self.root(class));
                if let (Some(field), Some(stored)) = (field, stored) {
                    out.extend(stored.iter().map(|&address| (address, field.ty.clone())));
                }
            }
        }
        out
    }

    fn is_defined(&self, name: &str) -> bool {
        name.starts_with("std::")
            || self
                .library
                .types
                .get(name)
                .is_some_and(|def| def.kind != TypeKind::Opaque)
    }

    /// Whether an object has more to it than one value.
    fn is_structure(&self, object: Object) -> bool {
        let data = &self.objects[object];
        if data.name.is_some() {
            return true;
        }
        // Single bytes at fixed places are most likely looked up in a table or a text.
        let mut parts = data.fields.values().map(|(size, _)| *size);
        let mut strides = data.arrays.values().map(|(stride, _)| *stride);
        if data.embeds.is_empty() && parts.all(|size| size == 1) && strides.all(|size| size == 1) {
            return false;
        }
        let reaches_out = data
            .fields
            .keys()
            .chain(data.embeds.keys())
            .any(|&at| at > 0);
        let is_cut = data
            .fields
            .iter()
            .any(|(at, (size, _))| data.stride.is_some_and(|s| *size < s) && *at == 0);
        let is_mixed = !data.arrays.is_empty()
            && (data.arrays.len() > 1 || !data.arrays.contains_key(&0) || reaches_out);
        reaches_out || is_cut || is_mixed
    }

    fn define(
        &mut self,
        mut wanted: Vec<Object>,
        names: &HashMap<Object, String>,
        out: &mut TypeLibrary,
    ) {
        while let Some(object) = wanted.pop() {
            let object = self.whole(object);
            let Some(name) = names.get(&object) else {
                continue;
            };
            if out.types.contains_key(name) || self.is_defined(name) {
                continue;
            }
            out.insert(name, TypeKind::Opaque);
            let data = self.objects[object].clone();
            if data.len() == 0 {
                continue;
            }
            let mut types = Types {
                shapes: self,
                names,
                wanted: Vec::new(),
            };
            let (fields, end) = types.fields(name, &data);
            wanted.append(&mut types.wanted);
            let size = data.size.or(data.stride).unwrap_or(0).max(end);
            out.insert(name, TypeKind::Struct { size, fields });
        }
    }
}

struct Types<'s> {
    shapes: &'s mut Shapes,
    names: &'s HashMap<Object, String>,
    /// Structures that were mentioned and need a definition.
    wanted: Vec<Object>,
}

impl Types<'_> {
    /// The type of a value. `own` is what its function thought without knowing the others.
    fn of(&mut self, class: Class, own: Option<&CType>, depth: usize) -> CType {
        let class = self.shapes.root(class);
        let mut best = self.shapes.classes[class].ty.clone();
        if let Some(own) = own
            && best.as_ref().is_none_or(|best| weight(best) < weight(own))
        {
            best = Some(own.clone());
        }
        if let Some((object, at)) = self.shapes.classes[class].points
            && depth < 6
        {
            let object = self.shapes.whole(object);
            let found = match at {
                0 => self.object(object, depth),
                _ => match self.shapes.objects[object].embeds.get(&at).copied() {
                    Some(inner) => {
                        let inner = self.shapes.whole(inner);
                        self.object(inner, depth)
                    }
                    None => None,
                },
            };
            if let Some(found) = found {
                let found = found.pointer_to();
                if best
                    .as_ref()
                    .is_none_or(|best| weight(best) <= weight(&found))
                {
                    return found;
                }
            }
        }
        best.unwrap_or(CType::Unknown {
            size: self.shapes.pointer,
        })
    }

    /// What a pointer to this object points to.
    fn object(&mut self, object: Object, depth: usize) -> Option<CType> {
        if let Some(name) = self.names.get(&object) {
            self.wanted.push(object);
            return Some(CType::named(name.clone()));
        }
        let data = &self.shapes.objects[object];
        if let Some(&(stride, element)) = data.arrays.get(&0) {
            return self.element(stride, element, depth + 1);
        }
        let first = data.fields.get(&0).or_else(|| {
            let mut bytes = data.fields.values().filter(|(size, _)| *size == 1);
            bytes.next()
        });
        let &(size, class) = first?;
        Some(self.sized(class, size, depth + 1))
    }

    fn element(&mut self, stride: u64, element: Object, depth: usize) -> Option<CType> {
        let element = self.shapes.whole(element);
        if depth > 6 {
            return None;
        }
        let found = self.object(element, depth)?;
        // An element of another size than the step would put everything in the wrong place.
        (self.size(&found) == Some(stride)).then_some(found)
    }

    fn size(&mut self, ty: &CType) -> Option<u64> {
        if let CType::Named(name) = ty {
            let object = self.names.iter().find(|(_, n)| *n == name).map(|(&o, _)| o);
            if let Some(object) = object {
                let data = &self.shapes.objects[object];
                if data.stride.or(data.size).is_some() {
                    return data.stride.or(data.size);
                }
                if !self.shapes.is_defined(name) {
                    let last = data.fields.iter().next_back()?;
                    return Some((last.0 + last.1.0 as i64).max(0) as u64);
                }
            }
        }
        let model = self.shapes.model;
        let known = self.shapes.library.layout(ty, model);
        let known = known.or_else(|| match ty {
            CType::Named(name) => cxx::layout(name, self.shapes.runtime, model)?.layout(ty, model),
            _ => None,
        });
        known.map(|(size, _)| size)
    }

    /// The type of a field, which must not be larger than what the code reads there.
    fn sized(&mut self, class: Class, size: u64, depth: usize) -> CType {
        let ty = self.of(class, None, depth);
        let fits = match &ty {
            CType::Pointer(_) => size == self.shapes.pointer,
            CType::Named(_) => self.size(&ty) == Some(size),
            CType::Function(_) | CType::Void | CType::Unstated => false,
            other => self.size(other) == Some(size),
        };
        match fits {
            true => ty,
            false => CType::Unknown { size },
        }
    }

    fn fields(&mut self, name: &str, data: &ObjectData) -> (Vec<Field>, u64) {
        let mut out: Vec<Field> = Vec::new();
        let mut end = 0u64;
        if self.shapes.virtuals.contains(name) {
            end = self.shapes.pointer;
            out.push(vtable_field(name));
        }
        let limit = data.size.or(data.stride).unwrap_or(u64::MAX);
        let starts: BTreeSet<i64> = data
            .fields
            .keys()
            .chain(data.arrays.keys())
            .chain(data.embeds.keys())
            .copied()
            .filter(|&at| at >= 0)
            .collect();
        for &at in &starts {
            let offset = at as u64;
            if offset < end || offset >= limit {
                continue;
            }
            let next = starts
                .range(at + 1..)
                .find(|next| !data.embeds.contains_key(&at) || !data.fields.contains_key(next))
                .map_or(limit, |&next| (next as u64).min(limit));
            let ty = if let Some(&(stride, element)) = data.arrays.get(&at) {
                let element = self.element(stride, element, 1);
                let element = element.unwrap_or(CType::Unknown { size: stride });
                // It ends where the next field is. Without one its length is unknown.
                let len = match next {
                    u64::MAX => 1,
                    next => ((next - offset) / stride.max(1)).max(1),
                };
                CType::Array(Box::new(element), len)
            } else if let Some(&inner) = data.embeds.get(&at) {
                let inner = self.shapes.whole(inner);
                let known = self.names.get(&inner).filter(|known| *known != name);
                let known = known.cloned().map(CType::named);
                let size = known.as_ref().and_then(|known| self.size(known));
                match (known, data.fields.get(&at)) {
                    (Some(known), _) if size.is_some_and(|size| offset + size <= next) => {
                        self.wanted.push(inner);
                        known
                    }
                    (_, Some(&(size, class))) => self.sized(class, size, 1),
                    _ => continue,
                }
            } else {
                let (size, class) = data.fields[&at];
                self.sized(class, size, 1)
            };
            let size = match &ty {
                CType::Array(element, len) => self.size(element).unwrap_or(1) * len,
                ty => self.size(ty).unwrap_or(self.shapes.pointer),
            };
            end = offset + size;
            out.push(Field {
                name: format!("field_{offset:x}"),
                offset,
                ty,
                bits: None,
            });
        }
        // One pointer to the same kind of object makes a list.
        let own = CType::named(name).pointer_to();
        let mut links = out.iter_mut().filter(|field| field.ty == own);
        if let (Some(link), None) = (links.next(), links.next()) {
            link.name = "next".into();
        }
        (out, end)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prototype {
    pub params: Vec<CType>,
    /// The object it returns through a hidden pointer.
    pub hidden: Option<CType>,
    pub ret: Option<CType>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recovered {
    pub types: TypeLibrary,
    pub functions: HashMap<Address, Prototype>,
    pub globals: BTreeMap<Address, CType>,
    /// Objects in the frames of functions.
    pub stack: HashMap<Address, Vec<(i64, CType)>>,
    /// Functions that were stored in known structures, with the type of the field.
    pub callbacks: Vec<(Address, CType)>,
}

fn vtable_field(class: &str) -> Field {
    Field {
        name: "vtable".into(),
        offset: 0,
        ty: CType::named(VTable::type_name(class)).pointer_to(),
        bits: None,
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: u32) -> Input {
        Input {
            ty: CType::Unknown { size: 8 },
            value: Some(value),
        }
    }

    #[test]
    fn a_list_and_its_table() {
        let library = Arc::new(TypeLibrary::default());
        let mut shapes = Shapes::new(library, BTreeSet::new(), DataModel::LP64, Runtime::Libcxx);
        // find(table, key): for (n = table[i]; n; n = n->next) compare(n->key)
        let find = Study {
            values: 7,
            params: vec![input(0), input(1)],
            hidden: None,
            ret: Some(input(3)),
            facts: vec![
                Fact::Index(0, 2, 8),
                Fact::Memory {
                    at: 2,
                    value: Some(3),
                    size: 8,
                },
                Fact::Memory {
                    at: 3,
                    value: Some(4),
                    size: 8,
                },
                Fact::Typed(4, CType::Char.pointer_to()),
                Fact::Offset(3, 5, 16),
                Fact::Memory {
                    at: 5,
                    value: Some(6),
                    size: 8,
                },
                Fact::Same(6, 3),
            ],
            ..Study::default()
        };
        shapes.add(0x100, &find, None);
        // put(table, value): n = find(table); n->value = value; table->count = ...
        let put = Study {
            values: 5,
            params: vec![input(0), input(1)],
            hidden: None,
            ret: None,
            facts: vec![
                Fact::Pass {
                    callee: 0x100,
                    index: 0,
                    value: 0,
                },
                Fact::Result {
                    callee: 0x100,
                    value: 2,
                },
                Fact::Allocated { value: 2, size: 24 },
                Fact::Offset(2, 3, 8),
                Fact::Memory {
                    at: 3,
                    value: Some(1),
                    size: 4,
                },
                Fact::Typed(
                    1,
                    CType::Int {
                        size: 4,
                        signed: true,
                    },
                ),
                Fact::Offset(0, 4, 0x80),
                Fact::Memory {
                    at: 4,
                    value: None,
                    size: 8,
                },
            ],
            ..Study::default()
        };
        shapes.add(0x200, &put, None);
        let out = shapes.finish();
        let show = |ty: &CType| ty.declare("");
        let find = &out.functions[&0x100];
        assert_eq!(show(&find.params[0]), "struct_100 *");
        let node = find.ret.as_ref().map(show).unwrap();
        assert_eq!(node, "struct_100_2 *");
        assert_eq!(
            out.types.types["struct_100"].definition(),
            "struct struct_100 {\n    \
             struct_100_2 *field_0[16];               // 0x0\n    \
             qword field_80;                          // 0x80\n}; // 0x88 bytes"
        );
        assert_eq!(
            out.types.types["struct_100_2"].definition(),
            "struct struct_100_2 {\n    \
             char *field_0;                           // 0x0\n    \
             int field_8;                             // 0x8\n    \
             struct_100_2 *next;                      // 0x10\n}; // 0x18 bytes"
        );
    }

    #[test]
    fn functions_that_take_anything_tie_nothing_together() {
        let library = Arc::new(TypeLibrary::default());
        let mut shapes = Shapes::new(library, BTreeSet::new(), DataModel::LP64, Runtime::Libcxx);
        shapes.add(
            0x10,
            &Study {
                values: 1,
                params: vec![input(0)],
                ..Study::default()
            },
            None,
        );
        for (address, offset, size) in [(0x20, 8, 4), (0x30, 16, 2)] {
            let study = Study {
                values: 2,
                params: vec![input(0)],
                facts: vec![
                    Fact::Offset(0, 1, offset),
                    Fact::Memory {
                        at: 1,
                        value: None,
                        size,
                    },
                    Fact::Pass {
                        callee: 0x10,
                        index: 0,
                        value: 0,
                    },
                ],
                ..Study::default()
            };
            shapes.add(address, &study, None);
        }
        let out = shapes.finish();
        assert_ne!(out.functions[&0x20].params, out.functions[&0x30].params);
        assert_eq!(out.types.types.len(), 2);
    }
}
