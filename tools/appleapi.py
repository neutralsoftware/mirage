#!/usr/bin/env python3
"""Turns the Rust bindings to Apple's frameworks into Mirage's catalog of functions and types.

    python3 -I tools/appleapi.py folder/with/unpacked/crates crates/mirage-core/catalogs/apple.txt.gz

The declarations come from the crates of the `objc2` project (Zlib, Apache-2.0 or MIT), which are on
https://static.crates.io/crates/. Every `objc2-*` crate of a framework and `dispatch2` count.

The catalog has one line per name, sorted: a letter for the kind, the name, a tab, and C. Types are
`T`, functions `F` and variables `V`. `C` is a class, followed by the class it extends. `M` is a method,
such as `-[NSString length]`. `S` is a selector that means the same wherever it is used.
"""

import gzip
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

PRIMITIVES = {
    "c_void": "void", "c_char": "char", "c_schar": "signed char", "c_uchar": "unsigned char", "c_short": "short",
    "c_ushort": "unsigned short", "c_int": "int", "c_uint": "unsigned int", "c_long": "long",
    "c_ulong": "unsigned long", "c_longlong": "long long", "c_ulonglong": "unsigned long long",
    "c_float": "float", "c_double": "double", "u8": "uint8_t", "i8": "int8_t", "u16": "uint16_t",
    "i16": "int16_t", "u32": "uint32_t", "i32": "int32_t", "u64": "uint64_t", "i64": "int64_t",
    "usize": "size_t", "isize": "ssize_t", "f32": "float", "f64": "double", "bool": "BOOL", "Bool": "BOOL",
    "NSInteger": "NSInteger", "NSUInteger": "NSUInteger", "Boolean": "Boolean", "AnyClass": "objc_class", "AnyProtocol": "Protocol", "Imp": "IMP",
    "Sel": "SEL",
}
SIGNED = {"NSInteger", "int", "long", "int32_t", "int64_t", "short", "int16_t", "int8_t", "long long", "OSStatus", "SInt32", "CFIndex", "ssize_t"}
SMALL = {"uint8_t": 1, "int8_t": 1, "unsigned char": 1, "char": 1, "uint16_t": 2, "int16_t": 2, "short": 2, "unsigned short": 2}
WIDE = {"NSInteger", "NSUInteger", "long", "unsigned long", "int64_t", "uint64_t", "size_t", "CFIndex", "CFOptionFlags", "long long", "unsigned long long", "ssize_t"}
KEYWORDS = {"default", "class", "new", "delete", "this", "operator", "template", "register", "union", "struct", "int", "char", "long", "float", "double", "short", "void", "switch", "case", "auto", "extern", "volatile"}
# Part of the runtime or the C library rather than of a framework.
# Types that hold any number, although some constants have them.
PLAIN = {"NSInteger", "NSUInteger", "CFIndex", "CFOptionFlags", "OSStatus", "CFTypeID", "CGError", "BOOL", "SInt32", "UInt32", "OSType"} - {"CGError"}

PRELUDE = {
    "Tobjc_object": "struct objc_object { Class isa; };",
    "Tobjc_class": "struct objc_class { struct objc_class *isa; struct objc_class *superclass; void *cache; void *vtable; void *data; };",
    "TClass": "typedef struct objc_class *Class;",
    "Tid": "typedef struct objc_object *id;",
    "Tobjc_super": "struct objc_super { id receiver; Class super_class; };",
    "TNSConstantString": "struct NSConstantString { Class isa; int flags; char *characters; unsigned long length; };",
    "Tobjc_selector": "struct objc_selector;",
    "TSEL": "typedef struct objc_selector *SEL;",
    "TBOOL": "typedef bool BOOL;",
    "TBoolean": "typedef unsigned char Boolean;",
    "TFixed": "typedef int Fixed;",
    "TFract": "typedef int Fract;",
    "TOSType": "typedef unsigned int OSType;",
    "TResType": "typedef unsigned int ResType;",
    "TFourCharCode": "typedef unsigned int FourCharCode;",
    "TOSStatus": "typedef int OSStatus;",
    "TOSErr": "typedef short OSErr;",
    "TUniChar": "typedef unsigned short UniChar;",
    "TSInt8": "typedef signed char SInt8;",
    "TUInt8": "typedef unsigned char UInt8;",
    "TSInt16": "typedef short SInt16;",
    "TUInt16": "typedef unsigned short UInt16;",
    "TSInt32": "typedef int SInt32;",
    "TUInt32": "typedef unsigned int UInt32;",
    "TSInt64": "typedef long long SInt64;",
    "TUInt64": "typedef unsigned long long UInt64;",
    "TFloat32": "typedef float Float32;",
    "TFloat64": "typedef double Float64;",
    "TByteCount": "typedef unsigned long ByteCount;",
    "TItemCount": "typedef unsigned long ItemCount;",
    "TOptionBits": "typedef unsigned int OptionBits;",
    "Tmach_port_t": "typedef unsigned int mach_port_t;",
    "Tmach_vm_address_t": "typedef unsigned long long mach_vm_address_t;",
    "Tmach_vm_size_t": "typedef unsigned long long mach_vm_size_t;",
    "Tkern_return_t": "typedef int kern_return_t;",
    "Tio_object_t": "typedef unsigned int io_object_t;",
    "Ttask_t": "typedef unsigned int task_t;",
    "Tvm_address_t": "typedef unsigned long vm_address_t;",
    "Tvm_size_t": "typedef unsigned long vm_size_t;",
    "TAbsoluteTime": "typedef unsigned long long AbsoluteTime;",
    "TNumVersion": "typedef unsigned int NumVersion;",
    "TSize": "typedef long Size;",
    "Tboolean_t": "typedef unsigned int boolean_t;",
    "TGLint": "typedef int GLint;",
    "TGLenum": "typedef unsigned int GLenum;",
    "TGLsizei": "typedef int GLsizei;",
    "TGLbitfield": "typedef unsigned int GLbitfield;",
    "TByte": "typedef unsigned char Byte;",
    "Ttask_port_t": "typedef unsigned int task_port_t;",
    "TUTF32Char": "typedef unsigned int UTF32Char;",
    "TUniCharCount": "typedef unsigned long UniCharCount;",
    "TLangCode": "typedef short LangCode;",
    "TRegionCode": "typedef short RegionCode;",
    "TScriptCode": "typedef short ScriptCode;",
    "TCGImagePropertyOrientation": "typedef unsigned int CGImagePropertyOrientation;",
    "TCGRectEdge": "typedef unsigned int CGRectEdge;",
    "Tdev_t": "typedef int dev_t;",
    "Tid_t": "typedef unsigned int id_t;",
    "Tsa_family_t": "typedef unsigned char sa_family_t;",
    "Tclockid_t": "typedef unsigned int clockid_t;",
    "THandle": "typedef char **Handle;",
    "TPtr": "typedef char *Ptr;",
    "TSRefCon": "typedef void *SRefCon;",
    "TCGLContextObj": "typedef void *CGLContextObj;",
    "TCGLPixelFormatObj": "typedef void *CGLPixelFormatObj;",
    "TConstStr255Param": "typedef unsigned char *ConstStr255Param;",
    "TStr255": "typedef unsigned char Str255[256];",
    "TStr63": "typedef unsigned char Str63[64];",
    "TStr32": "typedef unsigned char Str32[33];",
    "TStr31": "typedef unsigned char Str31[32];",
    "Tio_name_t": "typedef char io_name_t[128];",
    "Tio_string_t": "typedef char io_string_t[512];",
    "TIMP": "typedef id (*IMP)(id, SEL, ...);",
    "TNSObject": "struct NSObject { Class isa; };",
    "TNSProxy": "struct NSProxy { Class isa; };",
    "TCGFloat": "typedef double CGFloat;",
    "TNSInteger": "typedef long NSInteger;",
    "TNSUInteger": "typedef unsigned long NSUInteger;",
    "TNSRange": "struct NSRange { NSUInteger location; NSUInteger length; };",
    "TNSComparisonResult": "enum NSComparisonResult : long { NSOrderedAscending = -1, NSOrderedSame = 0, NSOrderedDescending = 1 };",
    "TBlock_descriptor": "struct Block_descriptor { unsigned long reserved; unsigned long size; };",
    "TBlock_layout": "struct Block_layout { Class isa; int flags; int reserved; void (*invoke)(void *, ...); Block_descriptor *descriptor; };",
    "TNSZone": "struct NSZone;",
    "FNSLog": "void NSLog(NSString *format, ...);",
    "FNSStringFromClass": "NSString *NSStringFromClass(Class class_name);",
    "FCFStringCreateWithFormat": "CFStringRef CFStringCreateWithFormat(CFAllocatorRef alloc, CFDictionaryRef options, CFStringRef format, ...);",
    "FCFStringAppendFormat": "void CFStringAppendFormat(CFMutableStringRef string, CFDictionaryRef options, CFStringRef format, ...);",
    "Fobjc_getClass": "Class objc_getClass(char *name);",
    "Fobjc_lookUpClass": "Class objc_lookUpClass(char *name);",
    "Fobjc_opt_class": "Class objc_opt_class(id object);",
    "Fobjc_opt_self": "id objc_opt_self(id object);",
    "Fobjc_opt_new": "id objc_opt_new(Class class_name);",
    "Fobjc_alloc": "id objc_alloc(Class class_name);",
    "Fobjc_alloc_init": "id objc_alloc_init(Class class_name);",
    "Fobjc_allocWithZone": "id objc_allocWithZone(Class class_name);",
    "Fobjc_msgSend": "id objc_msgSend(id self, SEL op, ...);",
    "Fobjc_msgSendSuper": "id objc_msgSendSuper(objc_super *super, SEL op, ...);",
    "Fobjc_msgSendSuper2": "id objc_msgSendSuper2(objc_super *super, SEL op, ...);",
    "Fobject_getClass": "Class object_getClass(id object);",
    "Fobject_getClassName": "char *object_getClassName(id object);",
    "Fclass_getName": "char *class_getName(Class class_name);",
    "Fobjc_opt_isKindOfClass": "BOOL objc_opt_isKindOfClass(id object, Class class_name);",
    "Fobjc_opt_respondsToSelector": "BOOL objc_opt_respondsToSelector(id object, SEL selector);",
    "Fsel_registerName": "SEL sel_registerName(char *name);",
    "Fsel_getName": "char *sel_getName(SEL selector);",
    "FNSSelectorFromString": "SEL NSSelectorFromString(NSString *name);",
    "FNSStringFromSelector": "NSString *NSStringFromSelector(SEL selector);",
    "FNSClassFromString": "Class NSClassFromString(NSString *name);",
    "Fobjc_getAssociatedObject": "id objc_getAssociatedObject(id object, void *key);",
    "Fobjc_setAssociatedObject": "void objc_setAssociatedObject(id object, void *key, id value, uintptr_t policy);",
    "Fobjc_enumerationMutation": "void objc_enumerationMutation(id object);",
    "Fobjc_loadWeakRetained": "id objc_loadWeakRetained(id *location);",
    "Fobjc_storeWeak": "id objc_storeWeak(id *location, id object);",
    "Fobjc_initWeak": "id objc_initWeak(id *location, id object);",
    "Fobjc_destroyWeak": "void objc_destroyWeak(id *location);",
    "Fobjc_copyWeak": "void objc_copyWeak(id *to, id *from);",
    "Fobjc_copyStruct": "void objc_copyStruct(void *dst, void *src, ptrdiff_t size, BOOL is_atomic, BOOL has_objects);",
    "Fobjc_getProperty": "id objc_getProperty(id object, SEL selector, ptrdiff_t offset, BOOL is_atomic);",
    "Fobjc_setProperty": "void objc_setProperty(id object, SEL selector, ptrdiff_t offset, id value, BOOL is_atomic, BOOL is_copy);",
    "Fobjc_sync_enter": "int objc_sync_enter(id object);",
    "Fobjc_sync_exit": "int objc_sync_exit(id object);",
    "Fobjc_exception_throw": "__attribute__((noreturn)) void objc_exception_throw(id exception);",
    "Fobjc_begin_catch": "id objc_begin_catch(void *exception);",
    "Fobjc_end_catch": "void objc_end_catch(void);",
    "F_Block_copy": "void *_Block_copy(void *block);",
    "F_Block_release": "void _Block_release(void *block);",
    "F_Block_object_assign": "void _Block_object_assign(void *to, void *object, int flags);",
    "F_Block_object_dispose": "void _Block_object_dispose(void *object, int flags);",
    "FUIApplicationMain": "int UIApplicationMain(int argc, char **argv, NSString *principalClassName, NSString *delegateClassName);",
    "FNSApplicationMain": "int NSApplicationMain(int argc, char **argv);",
    "Fdispatch_once": "void dispatch_once(dispatch_once_t *predicate, dispatch_block_t block);",
    "Tdispatch_once_t": "typedef long dispatch_once_t;",
    "M+[NSString stringWithFormat:]": "NSString *(NSString *format, ...)",
    "M-[NSString initWithFormat:]": "NSString *(NSString *format, ...)",
    "M+[NSString localizedStringWithFormat:]": "NSString *(NSString *format, ...)",
    "M-[NSString stringByAppendingFormat:]": "NSString *(NSString *format, ...)",
    "M-[NSMutableString appendFormat:]": "void (NSString *format, ...)",
    "M+[NSPredicate predicateWithFormat:]": "NSPredicate *(NSString *format, ...)",
    "M+[NSException raise:format:]": "void (NSString *name, NSString *format, ...)",
    "M+[NSArray arrayWithObjects:]": "NSArray *(id firstObject, ...)",
    "M+[NSSet setWithObjects:]": "NSSet *(id firstObject, ...)",
    "M+[NSDictionary dictionaryWithObjectsAndKeys:]": "NSDictionary *(id firstObject, ...)",
    "SstringWithFormat:": "NSString *(NSString *format, ...)",
    "SinitWithFormat:": "NSString *(NSString *format, ...)",
    "SstringByAppendingFormat:": "NSString *(NSString *format, ...)",
    "SappendFormat:": "void (NSString *format, ...)",
    "SpredicateWithFormat:": "NSPredicate *(NSString *format, ...)",
    "Sraise:format:": "void (NSString *name, NSString *format, ...)",
    "SarrayWithObjects:": "NSArray *(id firstObject, ...)",
    "SdictionaryWithObjectsAndKeys:": "NSDictionary *(id firstObject, ...)",
    "CNSObject": "",
    "CNSProxy": "",
}


def clean(text):
    """Removes comments and the attributes that do not matter."""
    text = re.sub(r"//[^\n]*", "", text)
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    out, at = [], 0
    while True:
        start = text.find("#[", at)
        if start < 0:
            out.append(text[at:])
            break
        out.append(text[at:start])
        end = balanced(text, start + 1)
        attribute = text[start:end]
        if re.match(r"#\[(doc\(alias|unsafe\((method\(|super))", attribute):
            out.append(attribute)
        at = end
    return re.sub(r"\s+", " ", "".join(out))


GENERIC = re.compile(r"(Object|Key|Value|Element|Unit|Result|Content|Cell|Candidate|Section\w*|Item\w*)(Identifier)?Type|[A-Z]|Result|Key|Element")
PAIRS = {"(": ")", "[": "]", "{": "}", "<": ">"}


def balanced(text, start):
    """The end of the bracket that opens at `start`."""
    open_, close = text[start], PAIRS[text[start]]
    depth, at = 0, start
    while at < len(text):
        c = text[at]
        if c == '"' and open_ != "<":
            at = text.index('"', at + 1)
        elif c == open_:
            depth += 1
        elif c == close and not (c == ">" and text[at - 1] == "-"):
            depth -= 1
            if depth == 0:
                return at + 1
        at += 1
    return len(text)


def split(text):
    """Parts between commas that are not inside of brackets."""
    parts, depth, last = [], 0, 0
    for at, c in enumerate(text):
        if c in "([{<":
            depth += 1
        elif c in ")]}" or (c == ">" and text[at - 1] != "-"):
            depth -= 1
        elif c == "," and depth == 0:
            parts.append(text[last:at].strip())
            last = at + 1
    parts.append(text[last:].strip())
    return [part for part in parts if part]


def camel(name):
    if name.startswith("r#"):
        name = name[2:]
    first, *rest = name.strip("_").split("_")
    name = first + "".join(word[:1].upper() + word[1:] for word in rest)
    return name + "_" if name in KEYWORDS else name


class Writer:
    def __init__(self):
        self.lines = dict(PRELUDE)
        self.references = {"CFType": "CFTypeRef"}  # Struct to the name of a pointer to it, for types without contents.
        self.values = defaultdict(dict)  # Constants by the type they have.
        self.selectors = defaultdict(list)
        self.traits = {}
        self.known = set()
        self.classes = {"NSObject", "NSProxy"}
        self.aliases = {}  # Names for other types.
        self.objects = {"AnyObject", "NSObject"}
        self.simple = {}
        self.numbers = {}
        self.is_core = True

    # Types: a function from a name to its declaration, and what is needed to point to it.

    def type(self, text, own=None):
        text = text.strip().rstrip(",").strip()
        text = re.sub(r"^(&|\*)\s*('\w+\s+)?(mut\s+|const\s+)?", r"\1", text)
        if text[:1] in "&*" and text[:1]:
            return self.pointer(self.type(text[1:], own))
        if text.startswith("("):
            return ("void",)
        if text == "!":
            return ("void",)
        if text.startswith("["):
            inner, _, size = text[1:-1].rpartition(";")
            size = re.sub(r"\s*as usize|usize$|(?<=\d)_(?=\d)", "", size).strip()
            size = self.numbers.get(size, size)
            return ("array", self.type(inner, own), size if size.isdigit() else "1")
        if re.match(r'(unsafe )?(extern "[^"]*" )?fn ?\(', text):
            start = text.index("(")
            end = balanced(text, start)
            args = [self.type(re.sub(r"^\w+:(?!:)\s*", "", arg), own) for arg in split(text[start + 1 : end - 1])]
            ret = text[end:].strip()
            return ("fn", self.type(ret[2:], own) if ret.startswith("->") else ("void",), args)
        if text.startswith("dyn "):
            return ("object",)
        generic = text.find("<")
        name, inner = (text, "") if generic < 0 else (text[:generic], text[generic + 1 : balanced(text, generic) - 1])
        name = name.strip().split("::")[-1]
        if name in ("Option", "MaybeUninit", "Cell", "UnsafeCell", "ManuallyDrop"):
            return self.type(inner, own)
        if name in ("NonNull", "Retained", "CFRetained", "DispatchRetained", "Allocated"):
            return self.pointer(self.type(inner, own))
        if name in ("Block", "DynBlock", "RcBlock"):
            return ("name", "Block_layout")
        if name == "Self":
            return ("name", own) if own else ("object",)
        if name in ("AnyObject", "ProtocolObject") or GENERIC.fullmatch(name) and name not in self.known:
            return ("object",)
        return ("name", PRIMITIVES.get(name, name))

    def pointer(self, target):
        if target[0] == "object":
            return ("name", "id")
        if target[0] == "name":
            if target[1] == "objc_class":
                return ("name", "Class")
            if target[1] in self.references:
                return ("name", self.references[target[1]])
            # `NSNotificationName` is a pointer already.
            if self.is_string(target[1]):
                return target
        return ("pointer", target)

    def is_string(self, name):
        for _ in range(8):
            if name not in self.aliases:
                return False
            name = self.aliases[name]
            if name in self.classes or name in self.references:
                return True
        return False

    def declare(self, ty, name=""):
        kind = ty[0]
        if kind == "void":
            return f"void {name}".strip()
        if kind == "object":
            return f"objc_object {name}".strip()
        if kind == "name":
            return f"{ty[1]} {name}".strip()
        if kind == "pointer":
            if ty[1][0] in ("array", "fn"):
                return self.declare(ty[1], f"(*{name})")
            return self.declare(ty[1], f"*{name}")
        if kind == "array":
            return self.declare(ty[1], f"{name}[{ty[2]}]")
        args = ", ".join(self.declare(self.decay(arg)) for arg in ty[2]) or "void"
        return self.declare(ty[1], f"(*{name})({args})")

    @staticmethod
    def decay(ty):
        return ("pointer", ty[1]) if ty[0] == "array" else ty

    # Declarations.

    def add(self, kind, name, text):
        self.lines.setdefault(kind + name, re.sub(r"\s+", " ", text).replace("* ", "*").strip())

    def collect(self, text):
        """What other declarations need to know in advance."""
        for name in re.findall(r"pub (?:struct|type|union|enum) (\w+)", text):
            self.known.add(name)
        for match in re.finditer(r'((?:#\[doc\(alias = "\w+"\)\] )+)pub struct (\w+)(?: ?\{ inner| ?;|<[^{;]*> ?(?:\{ inner|;))', text):
            for alias in re.findall(r'"(\w+(?:Ref|_t))"', match[1]):
                self.references.setdefault(match[2], alias)
        for match in re.finditer(r"#\[unsafe\(super\([^)]*\)\)\](?: #\[[^\]]*\])* pub struct (\w+)", text):
            self.classes.add(match[1])
        for match in re.finditer(r"pub const (\w+): [\w:]+ = (\d+);", text):
            self.numbers[match[1]] = match[2]
        for match in re.finditer(r"pub type (\w+)(?:<[^=]*>)? = (\w+);", text):
            self.aliases[match[1]] = match[2]
        for match in re.finditer(r"unsafe impl(?:<[^{]*?>)? (\w+) for (\w+) ?(?:<[^{]*?> )?\{\}", text):
            self.traits.setdefault(match[1], match[2])

    def read(self, text):
        for match in re.finditer(r"#\[unsafe\(super\(([^)]*)\)\)\](?: #\[[^\]]*\])* pub struct (\w+)", text):
            base = re.sub(r"<.*", "", split(match[1])[0]).strip()
            self.add("C", match[2], base)
            self.add("T", match[2], f"struct {match[2]};")
        for match in re.finditer(r"pub struct (\w+)\(pub (?:\(crate\) )?([\w:]+)\);", text):
            base = self.type(match[2])
            if base[0] == "name":
                self.simple[match[1]] = base[1]
        for match in re.finditer(r"pub (struct|union) (\w+) ?\{", text):
            self.record(match[1], match[2], text[match.end() : balanced(text, match.end() - 1) - 1])
        for name, alias in self.references.items():
            self.add("T", name, f"struct {name};")
            self.add("T", alias, f"typedef {name} *{alias};")
        for match in re.finditer(r"pub type (\w+)(?:<[^=]*>)? = ((?:\[[^\]]*\]|[^;\[])*);", text):
            ty = self.type(match[2])
            if self.is_string(match[1]):
                ty = self.pointer(ty)
            self.add("T", match[1], f"typedef {self.declare(ty, match[1])};")
        for match in re.finditer(r"pub const (\w+): ([\w:]+) = ([^;]*);", text):
            self.constant(match[2], match[1], match[3])
        for match in re.finditer(r"impl (\w+)(?:: [\w:]+)? \{((?: ?#\[doc\(alias = \"\w+\"\)\] (?:pub )?const [^;]*;)+)", text):
            for alias, value in re.findall(r'#\[doc\(alias = "(\w+)"\)\] (?:pub )?const \w+(?:: Self)? = ([^;]*);', match[2]):
                self.constant(match[1], alias, value)
        for match in re.finditer(r'extern "C(?:-unwind)?" \{', text):
            self.functions(text[match.end() : balanced(text, match.end() - 1) - 1])
        for match in re.finditer(r"extern_methods!\(", text):
            owner = re.search(r"(?:impl(?:<[^{;]*>)? (\w+)|trait (\w+))[^{;]*\{[^{}]*$", text[max(0, match.start() - 600) : match.start()])
            if owner:
                name = owner[1] or self.traits.get(owner[2], "NSObject")
                self.methods(name, text[match.end() : balanced(text, match.end() - 1) - 1])
        for match in re.finditer(r"extern_protocol!\(", text):
            body = text[match.end() : balanced(text, match.end() - 1) - 1]
            name = re.search(r"trait (\w+)", body)
            if name:
                self.methods(name[1], body)

    def record(self, keyword, name, body):
        if "inner: [u8; 0]" in body or name in self.references:
            return self.add("T", name, f"struct {name};")
        fields = []
        for part in split(re.sub(r"#\[[^\]]*\]", "", body)):
            match = re.match(r"(?:pub(?:\([^)]*\))? )?(\w+): (.*)", part)
            if not match or "PhantomData" in match[2]:
                continue
            if match[2].startswith("("):
                return None
            fields.append(self.declare(self.type(match[2]), camel(match[1])) + ";")
        return self.add("T", name, f"{keyword} {name} {{ {' '.join(fields)} }};" if fields else f"struct {name};")

    def constant(self, ty, name, value):
        ty = ty.split("::")[-1]
        if ty in PLAIN:
            return  # Every number would look like the constant.
        value = re.sub(r"\bSelf\((.*)\)$", r"\1", value.strip())
        value = re.sub(rf"\b{ty}\((.*)\)$", r"\1", value)
        value = re.sub(r"(\w+::)*(\w+)(\.0|\.bits\(\))", lambda m: self.value_of(ty, m[2]), value)
        value = re.sub(r" as \w+|(?<=[0-9a-fA-F])_(?=[0-9a-fA-F])|(?<=\d)[iu](?:8|16|32|64|size)\b", "", value)
        if not re.fullmatch(r"[-0-9a-fA-FxX |<>()&+*~]+", value) or not value.strip("() "):
            return
        if "**" in value or re.search(r"<<\s*\(?(\d{3,}|0x)", value):
            return
        try:
            number = eval(value, {"__builtins__": {}})  # Digits and operators only.
        except Exception:
            return
        if isinstance(number, int) and abs(number) < 1 << 64:
            self.values[ty].setdefault(name, number)

    def value_of(self, ty, name):
        for known in (name, ty + name):
            if known in self.values[ty]:
                return str(self.values[ty][known])
        found = [value for known, value in self.values[ty].items() if known.endswith(name)]
        return str(found[0]) if found else "unknown"

    def parameters(self, text, own):
        this, params = False, []
        for n, part in enumerate(split(text)):
            if n == 0 and re.match(r"&?(mut )?self\b|this:", part):
                this = True
                continue
            name, _, ty = part.partition(":")
            if "MainThreadMarker" in ty or not ty:
                continue
            params.append(self.declare(self.decay(self.type(ty, own)), camel(name.strip())))
        return this, params

    def functions(self, body):
        for match in re.finditer(r"\bfn (\w+)(<[^(]*>)?\(", body):
            end = balanced(body, match.end() - 1)
            _, params = self.parameters(body[match.end() : end - 1], None)
            ret = re.match(r"\s*->\s*([^;]*?)(?: where [^;]*)?;", body[end:])
            noreturn = "__attribute__((noreturn)) " if ret and ret[1].strip() == "!" else ""
            ty = self.type(ret[1]) if ret else ("void",)
            text = self.declare(ty, f"{match[1]}({', '.join(params) or 'void'})")
            self.add("F", match[1], f"{noreturn}{text};")
        for match in re.finditer(r"pub static (?:mut )?(\w+): ([^;]*);", body):
            ty = match[2]
            # A reference to an object is the object, which C spells as a pointer.
            self.add("V", match[1], self.declare(self.type(ty)))

    def methods(self, owner, body):
        for match in re.finditer(r"#\[unsafe\(method\(([^)]*)\)\)\]", body):
            selector = match[1].replace(" ", "")
            head = re.match(r"(?: ?#\[[^\]]*\])* ?(?:pub )?(?:unsafe )?fn (?:r#)?(\w+)", body[match.end() :])
            if not head:
                continue
            start = match.end() + head.end()
            if body[start] == "<":
                start = balanced(body, start)
            end = balanced(body, start)
            this, params = self.parameters(body[start + 1 : end - 1], owner)
            ret = re.match(r"\s*->\s*([^;]*?)(?: where [^;]*)?;", body[end:])
            text = ret[1].strip() if ret else ""
            if selector.endswith(":_"):
                selector = selector[:-1]
                params.append("NSError **error")
                text = split(text[7:-1])[0] if text.startswith("Result<") else text
                text = "bool" if text == "()" else text
            ty = self.type(text, owner) if text else ("void",)
            if selector.count(":") != len(params) or ty[0] == "fn":
                continue
            line = f"{self.declare(ty)} ({', '.join(params) or 'void'})"
            self.add("M", f"{'-' if this else '+'}[{owner} {selector}]", line)
            self.selectors[selector].append((self.declare(ty), tuple(params), owner, self.is_core))

    def finish(self):
        for name, base in self.simple.items():
            values = self.values.pop(name, None)
            if values:
                self.enum(name, base, values)
            else:
                self.add("T", name, f"typedef {base} {name};")
        # Constants of a type that is just another name for a number.
        for name, values in self.values.items():
            text = self.lines.get("T" + name, "")
            match = re.fullmatch(r"typedef ([\w ]+?) (\w+);", text)
            base = match and self.plain(match[1])
            if base and name not in ("CFTimeInterval", "OSType", "OSStatus", "FourCharCode"):
                del self.lines["T" + name]
                self.enum(name, base, values)
        for selector, uses in self.selectors.items():
            self.selector(selector, uses)
        self.fill_gaps()

    def fill_gaps(self):
        """Types from elsewhere are only names, and what contains them cannot be more."""
        built_in = set(PRIMITIVES.values()) | {"typedef", "struct", "union", "unsigned", "signed", "FILE", "sockaddr"}
        built_in |= {"pid_t", "uid_t", "gid_t", "mode_t", "off_t", "ptrdiff_t", "uintptr_t", "intptr_t", "va_list"}
        word = re.compile(r"(?:^|[(,;{] ?|typedef )([A-Za-z_]\w*)(?= [*\w(]| ?\*|$)")
        for key, text in list(self.lines.items()):
            if key[0] in "TFMVS" and not text.startswith("enum"):
                body = text[text.find("{") :] if text.startswith(("struct", "union")) else text
                for name in word.findall(body):
                    if name not in built_in and "T" + name not in self.lines:
                        self.lines["T" + name] = f"struct {name};"
        changed = True
        while changed:
            changed = False
            for key, text in list(self.lines.items()):
                if key[0] != "T" or not text.startswith(("struct", "union")) or "{" not in text:
                    continue
                for name in re.findall(r"[{;] (\w+) \w+(?:\[\d+\])*(?=;)", text):
                    for _ in range(8):
                        alias = re.fullmatch(r"typedef (\w+) \w+(\[\d+\])*;", self.lines.get("T" + name, ""))
                        if not alias:
                            break
                        name = alias[1]
                    if self.lines.get("T" + name, "") == f"struct {name};":
                        self.lines[key] = f"struct {key[1:]};"
                        changed = True
                        break

    def plain(self, name):
        for _ in range(8):
            if name in SIGNED or name in WIDE or name in SMALL or name in ("unsigned int", "uint32_t"):
                return name
            match = re.fullmatch(r"typedef ([\w ]+?) (\w+);", self.lines.get("T" + name, ""))
            if not match:
                return None
            name = match[1]
        return None

    def enum(self, name, base, values):
        base = self.plain(base) or "int"
        text = ", ".join(f"{known} = {value}" for known, value in values.items())
        self.add("T", name, f"enum {name} : {base} {{ {text} }};")

    def selector(self, selector, uses):
        """What a message means when nobody knows who gets it."""
        # `length` counts characters far more often than meters.
        uses = [use[:3] for use in uses if use[3]] or [use[:3] for use in uses]
        results = Counter(ret for ret, _, _ in uses)
        shapes = Counter(tuple(re.sub(r"\w+$", "", p) for p in params) for _, params, _ in uses)
        ret, count = results.most_common(1)[0]
        is_pointer = lambda text: text.endswith("*") or text == "id"
        if count < len(uses):
            # The own class, for `instancetype`, or several classes.
            if not all(is_pointer(text) for text in results):
                if count < len(uses) * 0.8:
                    return
            else:
                ret = "id"
        elif len(uses) == 1 and ret == f"{uses[0][2]} *":
            ret = "id"
        shape, count = shapes.most_common(1)[0]
        params = next(p for _, p, _ in uses if tuple(re.sub(r"\w+$", "", x) for x in p) == shape)
        if count < len(uses) * 0.8:
            params = [p if is_pointer(shape[n].strip()) is False else f"id {p.split()[-1].strip('*')}" for n, p in enumerate(params)]
            if len({tuple(is_pointer(x.strip()) for x in s) for s in shapes}) > 1:
                return
        self.add("S", selector, f"{ret} ({', '.join(params) or 'void'})")


def main():
    folder, output = Path(sys.argv[1]), sys.argv[2]
    order = ["objc2-core-foundation", "objc2-foundation", "dispatch2", "objc2-core-graphics", "objc2-app-kit"]
    crates = sorted(folder.iterdir(), key=lambda p: next((n for n, o in enumerate(order) if p.name.startswith(o + "-0")), len(order)))
    texts = [
        (clean(path.read_text()), crate.name.startswith(("objc2-foundation-0", "objc2-core-foundation-0")))
        for crate in crates
        for path in sorted((crate / "src").rglob("*.rs"))
        if "helpers" not in str(path)
    ]
    writer = Writer()
    for text, _ in texts:
        writer.collect(text)
    for text, writer.is_core in texts:
        writer.read(text)
    writer.finish()
    out = "".join(f"{key}\t{writer.lines[key]}\n" for key in sorted(writer.lines, key=lambda key: key.encode()))
    with open(output, "wb") as file:
        file.write(gzip.compress(out.encode(), 9, mtime=0))
    print(dict(Counter(key[0] for key in writer.lines)), len(out.encode()), "bytes")


main()
