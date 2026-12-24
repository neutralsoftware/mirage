//! Messages of Objective-C. All of them go through one function, so what a call takes and
//! returns depends on who gets the message.

use super::*;
use crate::objc::{self, Method, Receiver};

/// Calls through functions that add the selector themselves.
const MODEL: &str = "__objc_message";
const CLASS_MODEL: &str = "__objc_class_message";

/// Functions of the runtime that send a message, or stand for one.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Callee {
    /// Sends the message with this selector.
    Message(String),
    /// Sends it to this class.
    ToClass(String, String),
    /// The selector is the second argument.
    Any,
    /// The first argument leads to the object and its class.
    Super,
    /// Makes an object of the class it is given.
    Maker,
}

impl Callee {
    pub fn of(name: &str) -> Option<Self> {
        if let Some((selector, class)) = objc::stub(name) {
            let selector = selector.to_string();
            return Some(match class {
                Some(class) => Self::ToClass(selector, class.to_string()),
                None => Self::Message(selector),
            });
        }
        Some(match name {
            "objc_msgSend" => Self::Any,
            "objc_msgSendSuper2" => Self::Super,
            "objc_alloc" | "objc_alloc_init" | "objc_opt_new" | "objc_allocWithZone"
            | "objc_opt_self" => Self::Maker,
            _ => return None,
        })
    }
}

/// What a call needs.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sent {
    sig: FuncSig,
    /// How many arguments come before the ones a format string asks for.
    fixed: Option<usize>,
    /// How the arguments travel, when that is unusual.
    model: Option<&'static str>,
}

/// How many objects to look for in a list: as many as the usual way of passing arguments has room
/// for, or as many as anyone would write.
const MOST: usize = 56;
const MANY: usize = 400;

/// What calls that only count references do otherwise, in the language of the decompiler. `$0` to
/// `$3` are the arguments and `$r` is the result.
fn bookkeeping(name: &str) -> Option<String> {
    const SAME: [&str; 15] = [
        "objc_retain",
        "objc_autorelease",
        "objc_retainAutorelease",
        "objc_autoreleaseReturnValue",
        "objc_retainAutoreleaseReturnValue",
        "objc_retainAutoreleasedReturnValue",
        "objc_unsafeClaimAutoreleasedReturnValue",
        "objc_claimAutoreleasedReturnValue",
        "objc_retainBlock",
        "swift_retain",
        "swift_bridgeObjectRetain",
        "swift_unknownObjectRetain",
        "swift_retain_n",
        "swift_bridgeObjectRetain_n",
        "swift_autorelease",
    ];
    const NOTHING: [&str; 8] = [
        "objc_release",
        "objc_autoreleasePoolPop",
        "objc_destroyWeak",
        "swift_release",
        "swift_bridgeObjectRelease",
        "swift_unknownObjectRelease",
        "swift_release_n",
        "swift_bridgeObjectRelease_n",
    ];
    if SAME.contains(&name) {
        return Some("$r = $0;".into());
    }
    if NOTHING.contains(&name) {
        return Some("unused:1 = 0;".into());
    }
    // `objc_retain_x19` takes its argument in that register.
    if let Some(register) = name.strip_prefix("objc_retain_x") {
        return register.parse::<u8>().ok().map(|n| format!("$r = x{n};"));
    }
    if let Some(register) = name.strip_prefix("objc_release_x") {
        let is_register = register.parse::<u8>().is_ok();
        return is_register.then(|| "unused:1 = 0;".into());
    }
    let code = match name {
        "objc_autoreleasePoolPush" => "$r = 0;",
        "objc_storeStrong" => "*:8 $0 = $1;",
        "objc_storeWeak" | "objc_initWeak" => "*:8 $0 = $1; $r = $1;",
        "objc_loadWeakRetained" | "objc_loadWeak" => "$r = *:8 $0;",
        "objc_copyWeak" | "objc_moveWeak" => "value:8 = *:8 $1; *:8 $0 = value;",
        "objc_getProperty" => "place:8 = $0 + $2; $r = *:8 place;",
        "objc_setProperty_atomic"
        | "objc_setProperty_nonatomic"
        | "objc_setProperty_atomic_copy"
        | "objc_setProperty_nonatomic_copy" => "place:8 = $0 + $3; *:8 place = $2;",
        "objc_setProperty" => "place:8 = $0 + $2; *:8 place = $3;",
        _ => return None,
    };
    Some(code.into())
}

/// The way the messages of `objc_msgSend$selector` travel on ARM: `x1` is free.
/// Messages to one class leave the first register free as well.
fn message_model(name: &str) -> String {
    let register = |name: String| format!("<register name=\"{name}\"/>");
    let floats = |count: u8| -> String {
        let entry = |n| {
            let register = register(format!("q{n}"));
            format!("<pentry minsize=\"1\" maxsize=\"16\" storage=\"float\">{register}</pentry>")
        };
        (0..count).map(entry).collect()
    };
    let integers = |which: &[u8]| -> String {
        let entry = |n: &u8| {
            let register = register(format!("x{n}"));
            format!("<pentry minsize=\"1\" maxsize=\"8\" extension=\"zero\">{register}</pentry>")
        };
        which.iter().map(entry).collect()
    };
    let kept: String = (19..=30)
        .map(|n| register(format!("x{n}")))
        .chain([register("sp".into())])
        .chain((8..=15).map(|n| register(format!("d{n}"))))
        .collect();
    let lost: String = [0, 1]
        .into_iter()
        .chain(8..=18)
        .map(|n| register(format!("x{n}")))
        .chain([register("q0".into())])
        .chain((16..=31).map(|n| register(format!("d{n}"))))
        .collect();
    format!(
        r#"<prototype name="{name}" extrapop="0" stackshift="0"><input>
<pentry minsize="8" maxsize="8" storage="hiddenret"><register name="x8"/></pentry>{}{}
<pentry minsize="1" maxsize="4000" align="8"><addr offset="0" space="stack"/></pentry>
<rule><datatype name="homogeneous-float-aggregate"/><join_per_primitive storage="float"/></rule>
<rule><datatype name="homogeneous-float-aggregate"/><goto_stack/><consume_extra storage="float"/></rule>
<rule><datatype name="struct" minsize="17"/><convert_to_ptr/></rule>
<rule><datatype name="union" minsize="17"/><convert_to_ptr/></rule>
<rule><datatype name="any"/><varargs first="0"/><goto_stack/></rule>
<rule><datatype name="float"/><consume storage="float"/></rule>
<rule><datatype name="float"/><goto_stack/></rule>
<rule><datatype name="any"/><join align="true"/></rule>
</input><output>{}{}
<rule><datatype name="homogeneous-float-aggregate"/><join_per_primitive storage="float"/></rule>
<rule><datatype name="float"/><consume storage="float"/></rule>
<rule><datatype name="any" minsize="17"/><hidden_return voidlock="true"/></rule>
<rule><datatype name="any"/><join/></rule>
</output><unaffected>{kept}</unaffected><killedbycall>{lost}</killedbycall></prototype>"#,
        floats(8),
        integers(match name {
            CLASS_MODEL => &[2, 3, 4, 5, 6, 7],
            _ => &[0, 2, 3, 4, 5, 6, 7],
        }),
        floats(4),
        integers(&[0, 1]),
    )
}

impl Backend {
    pub(super) fn learn_messages(&mut self) -> Result<()> {
        if self.objc.is_empty() {
            return Ok(());
        }
        let glb = self.arch();
        // Messages get shorter once they are written with brackets.
        let width = ElementId::find(options::ELEM_MAXLINEWIDTH.get_name(), 0);
        OptionDatabase::set(glb, width, "4000", "", "")?;
        if self.arch_kind != ArchKind::Aarch64 {
            return Ok(());
        }
        let glb = self.arch();
        if glb.has_model(MODEL) {
            return Ok(());
        }
        for name in [MODEL, CLASS_MODEL] {
            let (manager, translate) = (glb.manager.clone(), glb.translate.clone());
            let mut decoder = XmlDecode::new(Some(&manager), 0);
            decoder.set_translate(translate.as_deref());
            decoder.ingest_stream(message_model(name).as_bytes())?;
            glb.decode_proto(&mut decoder)?;
        }
        Ok(())
    }

    /// The classes of the arguments that a method takes, after its messages were typed.
    pub fn take_classes(&mut self, address: Address) -> Vec<(usize, CType)> {
        self.classes.remove(&address).unwrap_or_default()
    }

    /// What to put in place of a call, for functions that say nothing about the program.
    pub(super) fn fixup(&mut self, name: &str) -> Result<Option<i32>> {
        let (arguments, result) = match self.arch_kind {
            ArchKind::Aarch64 => (["x0", "x1", "x2", "x3"], "x0"),
            ArchKind::X86_64 if !self.is_windows => (["RDI", "RSI", "RDX", "RCX"], "RAX"),
            _ => return Ok(None),
        };
        if !name.starts_with("objc_") && !name.starts_with("swift_") {
            return Ok(None);
        }
        let Some(mut code) = bookkeeping(name) else {
            return Ok(None);
        };
        if let Some(&id) = self.fixups.get(name) {
            return Ok(Some(id));
        }
        for (n, register) in arguments.iter().enumerate() {
            code = code.replace(&format!("${n}"), register);
        }
        let mut code = code.replace("$r", result);
        if self.arch_kind == ArchKind::X86_64 {
            // Nobody else takes the return address off the stack.
            code.insert_str(0, "RSP = RSP + 8;");
        }
        let glb = self.arch();
        let markup =
            format!("<callfixup name=\"{name}\"><pcode><body>{code}</body></pcode></callfixup>");
        let mut decoder = XmlDecode::new(None, 0);
        decoder.ingest_stream(markup.as_bytes())?;
        let id = decode_inject_in(glb, name, "", CALLFIXUP_TYPE, &mut decoder)?;
        self.fixups.insert(name.to_string(), id);
        Ok(Some(id))
    }

    /// Gives every message the prototype of the method that answers it.
    pub(super) fn type_messages(
        &mut self,
        address: Address,
        symbol: SymbolId,
        rounds: usize,
        text_at: &dyn Fn(Address) -> Option<String>,
        edited: &dyn Fn(Address) -> Option<FuncSig>,
    ) -> Result<()> {
        let Some(catalog) = self.catalog else {
            return Ok(());
        };
        if self.objc.is_empty() || self.senders.is_empty() {
            return Ok(());
        }
        let objc = self.objc.clone();
        let mut known = self.sent.remove(&address).unwrap_or_default();
        for (&site, sent) in &known {
            self.override_call(symbol, site, sent)?;
        }
        // Each round sees what calls return. Another one is for objects that go through memory.
        for round in 0..rounds + 2 {
            let mut types = std::mem::take(&mut self.types);
            let senders = std::mem::take(&mut self.senders);
            let model = self.model;
            let found = self.arch().with_function(symbol, |fd, glb| {
                if fd.has_no_code() {
                    return Ok(Default::default());
                }
                let result = analyze(fd, glb).map(|()| {
                    let mut post = PostOffice {
                        fd,
                        glb,
                        objc: &objc,
                        catalog,
                        own: objc.methods.get(&address),
                        senders: &senders,
                        types: &mut types,
                        model,
                        answers: HashMap::new(),
                        passed: Vec::new(),
                        known: &known,
                        text_at,
                        edited,
                    };
                    let sent = post.sort();
                    (sent, post.classes())
                });
                glb.clear_analysis(fd);
                result
            });
            self.types = types;
            self.senders = senders;
            let mut changed = false;
            let mut waits = false;
            let (found, classes) = found?;
            self.classes.insert(address, classes);
            for (site, sent) in found {
                if known.get(&site) == Some(&sent) {
                    continue;
                }
                self.override_call(symbol, site, &sent)?;
                let more = sent.fixed.map(|fixed| sent.sig.params.len() - fixed);
                waits |= matches!(more, Some(MOST | MANY));
                known.insert(site, sent);
                changed = true;
            }
            if !changed || (round + 1 >= rounds && !waits) {
                break;
            }
        }
        self.sent.insert(address, known);
        Ok(())
    }

    fn override_call(&mut self, symbol: SymbolId, site: Address, sent: &Sent) -> Result<()> {
        let pieces = self.pieces("", &sent.sig, sent.model)?;
        self.override_prototype(symbol, site, pieces, sent.fixed)
    }

    /// Makes one call follow its own prototype. The arguments from `fixed` on are variable.
    pub(super) fn override_prototype(
        &mut self,
        symbol: SymbolId,
        site: Address,
        mut pieces: PrototypePieces,
        fixed: Option<usize>,
    ) -> Result<()> {
        if let Some(fixed) = fixed {
            pieces.first_var_arg_slot = fixed as i32;
        }
        let site = self.code_address(site)?;
        self.arch().with_function(symbol, |fd, glb| {
            let nothing = glb.types_mut()?.get_type_void()?;
            let mut proto = FuncProto::default();
            if let Some(model) = pieces.model {
                proto.set_internal(model, nothing, glb);
            }
            proto.set_pieces(&pieces, glb)?;
            if fixed.is_some() {
                proto.set_dotdotdot(false);
            }
            if proto.get_model_extra_pop(glb) == ProtoModel::EXTRAPOP_UNKNOWN {
                proto.set_extra_pop(4);
            }
            fd.get_override()
                .insert_proto_override(&site, Box::new(proto));
            Ok(())
        })
    }
}

/// How the arguments of a function that stands for a message travel.
pub fn model(name: &str) -> &'static str {
    match objc::stub(name) {
        Some((_, Some(_))) => CLASS_MODEL,
        _ => MODEL,
    }
}

/// Finds out who gets the messages of one function.
struct PostOffice<'a> {
    fd: &'a mut Funcdata,
    glb: &'a Architecture,
    objc: &'a Metadata,
    catalog: Catalog,
    own: Option<&'a Method>,
    senders: &'a HashMap<Address, Callee>,
    types: &'a mut TypeLibrary,
    model: DataModel,
    /// What calls return that were looked at before.
    answers: HashMap<OpId, CType>,
    /// Calls with the position of their first argument and the types they want.
    passed: Vec<(OpId, i32, Vec<CType>)>,
    /// What the calls were typed as before.
    known: &'a BTreeMap<Address, Sent>,
    text_at: &'a dyn Fn(Address) -> Option<String>,
    edited: &'a dyn Fn(Address) -> Option<FuncSig>,
}

impl PostOffice<'_> {
    fn sort(&mut self) -> Vec<(Address, Sent)> {
        let mut out = Vec::new();
        let mut calls: Vec<OpId> = Vec::new();
        for n in 0..self.fd.num_calls() {
            calls.push(self.fd.call_spec(self.fd.get_call_specs(n)).get_op());
        }
        let entries: Vec<Address> = (0..self.fd.num_calls())
            .map(|n| {
                let spec = self.fd.call_spec(self.fd.get_call_specs(n));
                let entry = spec.get_entry_address();
                if entry.is_invalid() {
                    0
                } else {
                    entry.get_offset()
                }
            })
            .collect();
        let mut order: Vec<usize> = (0..calls.len()).collect();
        order.sort_by_key(|&n| self.fd.op(calls[n]).get_addr().get_offset());
        for n in order {
            let Some(callee) = self.senders.get(&entries[n]) else {
                continue;
            };
            let op = calls[n];
            let site = self.fd.op(op).get_addr().get_offset();
            if let Some(sent) = self.read(op, callee) {
                let first = 1 + i32::from(self.has_hidden_result(op));
                let wanted = sent.sig.params.iter().map(|param| param.ty.clone());
                let (first, object) = match callee {
                    Callee::ToClass(..) => (first - 1, Some(CType::Void)),
                    _ => (first, None),
                };
                let wanted = object.into_iter().chain(wanted);
                self.passed.push((op, first, wanted.collect()));
                self.answers.insert(op, sent.sig.ret.clone());
                out.push((site, sent));
            }
        }
        out
    }

    /// Arguments of this method that go to another one as they are must have the class it takes.
    fn classes(&mut self) -> Vec<(usize, CType)> {
        if self.own.is_none() {
            return Vec::new();
        }
        let mut proto = std::mem::take(self.fd.get_func_proto_mut());
        let params: Vec<_> = (0..proto.num_params(self.glb))
            .filter_map(|n| {
                let param = proto.get_param(n, self.glb)?;
                Some((param.get_address(self.glb), param.get_size(self.glb)))
            })
            .collect();
        *self.fd.get_func_proto_mut() = proto;
        let mut out: Vec<(usize, CType)> = Vec::new();
        for (op, first, wanted) in &self.passed {
            for (n, ty) in wanted.iter().enumerate().skip(1) {
                let slot = first + n as i32;
                let is_object = matches!(ty, CType::Pointer(to)
                    if matches!(&**to, CType::Named(name)
                        if self.objc.is_class(name) || self.catalog.has_class(name)));
                if !is_object || slot >= self.fd.op(*op).num_input() {
                    continue;
                }
                let mut value = self.fd.op(*op).get_in(slot);
                for _ in 0..8 {
                    let Some(def) = self.fd.vn(value).get_def() else {
                        break;
                    };
                    match self.fd.op(def).code() {
                        OpCode::Copy | OpCode::Cast => value = self.fd.op(def).get_in(0),
                        _ => break,
                    }
                }
                let vn = self.fd.vn(value);
                let place = vn
                    .is_input()
                    .then(|| (vn.get_addr().clone(), vn.get_size()));
                let Some(index) = place.and_then(|place| params.iter().position(|p| *p == place))
                else {
                    continue;
                };
                // The object and the selector come first.
                let Some(index) = index.checked_sub(2) else {
                    continue;
                };
                match out.iter().position(|(known, _)| *known == index) {
                    Some(at) if out[at].1 != *ty => {
                        out.remove(at);
                    }
                    Some(_) => {}
                    None => out.push((index, ty.clone())),
                }
            }
        }
        out
    }

    fn read(&mut self, op: OpId, callee: &Callee) -> Option<Sent> {
        // Large results have their address in front of everything else.
        let first = 1 + i32::from(self.has_hidden_result(op));
        let mut receiver = match callee {
            Callee::ToClass(_, class) => Some(Receiver {
                class: class.clone(),
                is_static: true,
            }),
            _ => self.receiver(op, first),
        };
        let selector = match callee {
            Callee::Message(selector) | Callee::ToClass(selector, _) => selector.clone(),
            Callee::Any | Callee::Super => {
                let at = constant_input(self.fd, op, first + 1)?;
                self.objc.selectors.get(&at)?.clone()
            }
            Callee::Maker => {
                let class = receiver.filter(|receiver| receiver.is_static)?.class;
                return Some(Sent {
                    sig: FuncSig {
                        ret: CType::named(class).pointer_to(),
                        params: vec![Param {
                            name: "class_name".into(),
                            ty: CType::named("Class"),
                        }],
                        variadic: false,
                        noreturn: false,
                    },
                    fixed: None,
                    model: None,
                });
            }
        };
        let is_super = *callee == Callee::Super;
        if is_super {
            let own = self.own?;
            receiver = Some(Receiver {
                class: self.objc.parent(&self.catalog, &own.class)?.to_string(),
                is_static: own.is_static,
            });
        }
        let mut sig = self.objc.message(
            &self.catalog,
            self.types,
            receiver.as_ref(),
            &selector,
            self.edited,
        );
        if let (true, Some(own), Some(receiver)) = (is_super, self.own, &receiver) {
            sig.params[0].ty = CType::named("objc_super").pointer_to();
            if sig.ret == CType::named(receiver.class.clone()).pointer_to() {
                sig.ret = CType::named(own.class.clone()).pointer_to();
            }
        }
        let model = match callee {
            Callee::Message(_) => Some(MODEL),
            Callee::ToClass(..) => {
                sig.params.remove(0);
                Some(CLASS_MODEL)
            }
            _ => None,
        };
        if model.is_none() {
            sig.params.insert(
                1,
                Param {
                    name: "op".into(),
                    ty: CType::named("SEL"),
                },
            );
        }
        let mut fixed = None;
        if sig.variadic && objc::takes_list(&selector) {
            let last = sig.params.len();
            if let Some(count) = self.count_objects(op, first - 1 + last as i32, model.is_some()) {
                sig.variadic = false;
                fixed = Some(last);
                let object = Param {
                    name: String::new(),
                    ty: CType::named("id"),
                };
                sig.params.extend(vec![object; count]);
            }
        }
        if sig.variadic {
            let last = sig.params.len();
            let is_format = sig.params[last - 1].name.to_lowercase().contains("format");
            let slot = first - 1 + last as i32;
            if is_format
                && let Some(text) =
                    constant_input(self.fd, op, slot).and_then(|at| (self.text_at)(at))
                && let Some(extra) = crate::format::arguments(&text, false, self.model)
            {
                sig.variadic = false;
                fixed = Some(last);
                sig.params.extend(extra.into_iter().map(|ty| Param {
                    name: String::new(),
                    ty,
                }));
            }
        }
        Some(Sent { sig, fixed, model })
    }

    /// How many objects a list has after the first. The last one is `nil`, so more than there can
    /// be are asked for at first, to find it.
    fn count_objects(&self, op: OpId, last: i32, is_roomy: bool) -> Option<usize> {
        // The usual way of passing arguments has room for this many.
        let most = if is_roomy { MANY } else { MOST };
        let site = self.fd.op(op).get_addr().get_offset();
        let before = self.known.get(&site).and_then(|sent| {
            let fixed = sent.fixed?;
            Some(sent.sig.params.len() - fixed)
        });
        match before {
            None => Some(most),
            Some(MOST | MANY) => {
                let slots = last + 1..self.fd.op(op).num_input();
                let end = slots
                    .enumerate()
                    .find(|&(_, slot)| constant_input(self.fd, op, slot) == Some(0));
                // Without an end, only what is certain is shown.
                Some(end.map_or(0, |(n, _)| n + 1))
            }
            before => before,
        }
    }

    fn has_hidden_result(&mut self, op: OpId) -> bool {
        for n in 0..self.fd.num_calls() {
            let call = self.fd.get_call_specs(n);
            if self.fd.call_spec(call).get_op() == op {
                let first = self.fd.call_spec_mut(call).proto.get_param(0, self.glb);
                return first.is_some_and(|param| param.is_hidden_return(self.glb));
            }
        }
        false
    }

    fn receiver(&self, op: OpId, slot: i32) -> Option<Receiver> {
        if slot >= self.fd.op(op).num_input() {
            return None;
        }
        let object = |ty: &CType| match ty {
            CType::Pointer(to) => match &**to {
                CType::Named(class)
                    if self.objc.is_class(class) || self.catalog.has_class(class) =>
                {
                    Some(Receiver {
                        class: class.clone(),
                        is_static: false,
                    })
                }
                _ => None,
            },
            _ => None,
        };
        let mut queue = vec![self.fd.op(op).get_in(slot)];
        let mut seen = HashSet::new();
        while let Some(value) = queue.pop() {
            if !seen.insert(value) || seen.len() > 32 {
                continue;
            }
            let vn = self.fd.vn(value);
            if vn.is_constant() {
                if let Some(class) = self.objc.class_object(vn.get_offset()) {
                    return Some(Receiver {
                        class: class.to_string(),
                        is_static: true,
                    });
                }
                continue;
            }
            let Some(def) = vn.get_def() else {
                // Class methods get their own class, or one that extends it.
                if let Some(own) = self.own.filter(|own| own.is_static)
                    && vn.is_input()
                    && self.is_first_parameter(value)
                {
                    return Some(Receiver {
                        class: own.class.clone(),
                        is_static: true,
                    });
                }
                if let Some(found) = object(&self.type_of(value)) {
                    return Some(found);
                }
                continue;
            };
            let from = self.fd.op(def);
            match from.code() {
                OpCode::Copy | OpCode::Cast | OpCode::Indirect => queue.push(from.get_in(0)),
                OpCode::Multiequal => {
                    queue.extend((0..from.num_input()).map(|n| from.get_in(n)));
                }
                OpCode::Ptrsub if self.fd.vn(from.get_in(0)).is_constant() => {
                    queue.push(from.get_in(1));
                }
                _ => {
                    let ty = self.answers.get(&def).cloned();
                    let ty = ty.unwrap_or_else(|| self.type_of(value));
                    if let Some(found) = object(&ty) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    fn is_first_parameter(&self, value: ghidra_decompiler::varnode::VarnodeId) -> bool {
        let first = match self.glb.translator().and_then(|t| t.get_register("x0")) {
            Ok(register) => register.offset,
            Err(_) => match self.glb.translator().and_then(|t| t.get_register("RDI")) {
                Ok(register) => register.offset,
                Err(_) => return false,
            },
        };
        self.fd.vn(value).get_offset() == first
    }

    fn type_of(&self, value: ghidra_decompiler::varnode::VarnodeId) -> CType {
        let types = ghidra_decompiler::types::types_of(self.glb);
        study::raise(types, self.fd.vn(value).get_type(), 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counting_references_is_recognised() {
        assert_eq!(bookkeeping("objc_retain").as_deref(), Some("$r = $0;"));
        assert_eq!(bookkeeping("objc_retain_x19").as_deref(), Some("$r = x19;"));
        assert!(bookkeeping("objc_release_x8").is_some());
        assert_eq!(bookkeeping("objc_msgSend"), None);
        assert_eq!(bookkeeping("objc_retain_xyz"), None);
    }
}
