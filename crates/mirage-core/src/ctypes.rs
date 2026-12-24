//! Backend-neutral C type model.
//!
//! Debug information, the built-in library prototypes and headers typed in by the user are all
//! converted to these types first, so an engine has exactly one representation to consume.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Sizes that differ between platforms sharing a pointer width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataModel {
    pub pointer: u8,
    pub long: u8,
    pub wchar: u8,
}

impl DataModel {
    pub const LP64: Self = Self {
        pointer: 8,
        long: 8,
        wchar: 4,
    };
    pub const LLP64: Self = Self {
        pointer: 8,
        long: 4,
        wchar: 2,
    };
    pub const ILP32: Self = Self {
        pointer: 4,
        long: 4,
        wchar: 4,
    };
    pub const WIN32: Self = Self {
        pointer: 4,
        long: 4,
        wchar: 2,
    };
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CType {
    Void,
    /// What a function returns when its symbol names only the parameters. Not a type to declare.
    Unstated,
    Bool,
    Char,
    WChar {
        size: u8,
    },
    Int {
        size: u8,
        signed: bool,
    },
    Float {
        size: u8,
    },
    /// Storage whose type could not be described.
    Unknown {
        size: u64,
    },
    /// A struct, union, enum or typedef looked up by name.
    Named(String),
    Pointer(Box<CType>),
    Array(Box<CType>, u64),
    Function(Box<FuncSig>),
}

impl CType {
    pub fn named(name: impl Into<String>) -> Self {
        Self::Named(name.into())
    }

    pub fn pointer_to(self) -> Self {
        Self::Pointer(Box::new(self))
    }

    /// `declare("argv")` on a `char **` gives `char **argv`; an empty name gives the bare type.
    pub fn declare(&self, name: &str) -> String {
        self.wrap(name.to_string())
    }

    fn wrap(&self, inner: String) -> String {
        match self {
            Self::Pointer(target) => {
                let starred = match **target {
                    Self::Array(..) | Self::Function(_) => format!("(*{inner})"),
                    _ => format!("*{inner}"),
                };
                target.wrap(starred)
            }
            Self::Array(element, len) => element.wrap(format!("{inner}[{len}]")),
            Self::Function(sig) => sig.ret.wrap(format!("{inner}({})", sig.params_text())),
            base if inner.is_empty() => base.base_name(),
            base => format!("{} {inner}", base.base_name()),
        }
    }

    fn base_name(&self) -> String {
        match self {
            Self::Void => "void".into(),
            Self::Unstated => "auto".into(),
            Self::Bool => "bool".into(),
            Self::Char => "char".into(),
            Self::WChar { size: 2 } => "wchar_t".into(),
            Self::WChar { size } => format!("char{}_t", u32::from(*size) * 8),
            Self::Int { size, signed } => match (size, signed) {
                (4, true) => "int".into(),
                (2, true) => "short".into(),
                (_, true) => format!("int{}_t", u32::from(*size) * 8),
                (_, false) => format!("uint{}_t", u32::from(*size) * 8),
            },
            Self::Float { size: 4 } => "float".into(),
            Self::Float { size: 8 } => "double".into(),
            Self::Float { .. } => "long double".into(),
            Self::Unknown { size } => match size {
                1 => "byte".into(),
                2 => "word".into(),
                4 => "dword".into(),
                8 => "qword".into(),
                n => format!("byte[{n}]"),
            },
            Self::Named(name) => name.clone(),
            Self::Pointer(_) | Self::Array(..) | Self::Function(_) => self.declare(""),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: CType,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FuncSig {
    pub ret: CType,
    pub params: Vec<Param>,
    pub variadic: bool,
    pub noreturn: bool,
}

impl FuncSig {
    fn params_text(&self) -> String {
        let mut parts: Vec<String> = self.params.iter().map(|p| p.ty.declare(&p.name)).collect();
        if self.variadic {
            parts.push("...".into());
        }
        if parts.is_empty() {
            "void".into()
        } else {
            parts.join(", ")
        }
    }

    /// The prototype as C, without a trailing semicolon.
    pub fn declare(&self, name: &str) -> String {
        self.ret.wrap(format!("{name}({})", self.params_text()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub offset: u64,
    pub ty: CType,
    pub bits: Option<u32>,
}

/// The first set that defines a type decides, not the first that mentions it.
fn find<'a>(sets: &[&'a TypeLibrary], name: &str) -> Option<&'a TypeKind> {
    let found = sets.iter().filter_map(|set| set.types.get(name));
    let mut kinds = found.map(|def| &def.kind);
    kinds.find(|kind| **kind != TypeKind::Opaque)
}

/// The alignment of a structure, which is lower when its fields were packed.
fn packed(size: u64, fields: &[Field], mut align: u64) -> u64 {
    while align > 1 && !size.is_multiple_of(align) {
        align /= 2;
    }
    let widest = fields.iter().filter(|field| field.bits.is_none());
    let is_loose = |field: &&Field| match &field.ty {
        CType::Pointer(_) => !field.offset.is_multiple_of(4),
        CType::Int { size, .. } => !field.offset.is_multiple_of(u64::from(*size)),
        _ => false,
    };
    match widest.filter(is_loose).map(|field| field.offset).min() {
        Some(offset) => align.min(1 << offset.trailing_zeros()),
        None => align,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeKind {
    Struct {
        size: u64,
        fields: Vec<Field>,
    },
    Union {
        size: u64,
        fields: Vec<Field>,
    },
    Enum {
        size: u8,
        signed: bool,
        variants: Vec<(String, i64)>,
    },
    Typedef(CType),
    /// Declared but never defined.
    Opaque,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeDef {
    pub name: String,
    pub kind: TypeKind,
}

impl TypeDef {
    /// Whether nothing but the name is known.
    pub fn is_open(&self) -> bool {
        self.kind == TypeKind::Opaque
    }

    pub fn keyword(&self) -> &'static str {
        match self.kind {
            TypeKind::Struct { .. } | TypeKind::Opaque => "struct",
            TypeKind::Union { .. } => "union",
            TypeKind::Enum { .. } => "enum",
            TypeKind::Typedef(_) => "typedef",
        }
    }

    /// The definition as C, with field offsets in comments.
    pub fn definition(&self) -> String {
        let mut out = String::new();
        match &self.kind {
            TypeKind::Typedef(target) => {
                let _ = write!(out, "typedef {};", target.declare(&self.name));
            }
            TypeKind::Opaque => {
                let _ = write!(out, "struct {};", self.name);
            }
            TypeKind::Enum { variants, .. } => {
                let _ = writeln!(out, "enum {} {{", self.name);
                for (name, value) in variants {
                    let _ = writeln!(out, "    {name} = {value},");
                }
                out.push_str("};");
            }
            TypeKind::Struct { size, fields } | TypeKind::Union { size, fields } => {
                let _ = writeln!(out, "{} {} {{", self.keyword(), self.name);
                for field in fields {
                    let bits = field.bits.map(|b| format!(" : {b}")).unwrap_or_default();
                    let text = format!("{}{bits};", field.ty.declare(&field.name));
                    let _ = writeln!(out, "    {text:<40} // {:#x}", field.offset);
                }
                let _ = write!(out, "}}; // {size:#x} bytes");
            }
        }
        out
    }
}

/// A set of named types and function prototypes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeLibrary {
    pub types: BTreeMap<String, TypeDef>,
    pub functions: BTreeMap<String, FuncSig>,
}

impl TypeLibrary {
    /// Adds a definition. A complete definition replaces a forward declaration, never vice versa.
    pub fn insert(&mut self, name: &str, kind: TypeKind) {
        if let Some(existing) = self.types.get(name)
            && existing.kind != TypeKind::Opaque
            && kind == TypeKind::Opaque
        {
            return;
        }
        // `typedef struct node node;` adds nothing in a model with a single namespace.
        if matches!(&kind, TypeKind::Typedef(CType::Named(target)) if target == name) {
            self.types
                .entry(name.to_string())
                .or_insert_with(|| TypeDef {
                    name: name.to_string(),
                    kind: TypeKind::Opaque,
                });
            return;
        }
        self.types.insert(
            name.to_string(),
            TypeDef {
                name: name.to_string(),
                kind,
            },
        );
    }

    pub fn extend(&mut self, other: TypeLibrary) {
        for (name, def) in other.types {
            self.insert(&name, def.kind);
        }
        self.functions.extend(other.functions);
    }

    /// Follows typedefs until something concrete is found.
    pub fn resolve<'a>(&'a self, mut ty: &'a CType) -> &'a CType {
        for _ in 0..32 {
            match ty {
                CType::Named(name) => match self.types.get(name).map(|d| &d.kind) {
                    Some(TypeKind::Typedef(target)) => ty = target,
                    _ => return ty,
                },
                _ => return ty,
            }
        }
        ty
    }

    /// Size and alignment, or `None` when the type is incomplete.
    pub fn layout(&self, ty: &CType, model: DataModel) -> Option<(u64, u64)> {
        Self::layout_among(&[self], ty, model)
    }

    /// The same with types from several sets. Earlier ones come first.
    pub fn layout_among(sets: &[&Self], ty: &CType, model: DataModel) -> Option<(u64, u64)> {
        Self::layout_within(sets, ty, model, 0)
    }

    fn layout_within(
        sets: &[&Self],
        ty: &CType,
        model: DataModel,
        depth: u8,
    ) -> Option<(u64, u64)> {
        if depth > 32 {
            return None;
        }
        let scalar = |size: u64| Some((size, size.clamp(1, 16)));
        match ty {
            CType::Void | CType::Unstated | CType::Function(_) => None,
            CType::Bool | CType::Char => scalar(1),
            CType::WChar { size } | CType::Int { size, .. } => scalar(u64::from(*size)),
            CType::Float { size: 10 } if model.pointer == 4 => Some((12, 4)),
            CType::Float { size: 10 } => Some((16, 16)),
            CType::Float { size } => scalar(u64::from(*size)),
            CType::Unknown { size } => Some((
                *size,
                if size.is_power_of_two() && *size <= 8 {
                    *size
                } else {
                    1
                },
            )),
            CType::Pointer(_) => scalar(u64::from(model.pointer)),
            CType::Array(element, len) => {
                let (size, align) = Self::layout_within(sets, element, model, depth + 1)?;
                Some((size.checked_mul(*len)?, align))
            }
            CType::Named(name) => match find(sets, name)? {
                TypeKind::Typedef(target) => Self::layout_within(sets, target, model, depth + 1),
                TypeKind::Enum { size, .. } => scalar(u64::from(*size)),
                TypeKind::Struct { size, fields } | TypeKind::Union { size, fields } => {
                    let align = fields
                        .iter()
                        .filter_map(|f| Self::layout_within(sets, &f.ty, model, depth + 1))
                        .map(|(_, align)| align)
                        .max()
                        .unwrap_or(1);
                    Some((*size, packed(*size, fields, align)))
                }
                TypeKind::Opaque => None,
            },
        }
    }
}
