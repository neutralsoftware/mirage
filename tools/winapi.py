#!/usr/bin/env python3
"""Turns Microsoft's metadata of the Windows API into Mirage's catalog of functions and types.

    python3 -I tools/winapi.py Windows.Win32.winmd Windows.Wdk.winmd crates/mirage-core/catalogs/windows.txt.gz

The metadata comes with the `windows-bindgen` crate (MIT or Apache-2.0), up to version 0.66:
https://static.crates.io/crates/windows-bindgen/windows-bindgen-0.66.0.crate

The catalog has one line per name, sorted: a letter for the kind, the name, a tab, and C. Types are
`T`, or `t` and `a` when they look different on x86 and ARM64. Functions are `F`, or `f` when only
x86 has them. `G` turns a GUID into its name.
"""

import gzip
import re
import struct
import sys
from collections import defaultdict

TYPE_REF, TYPE_DEF, FIELD, METHOD, PARAM, INTERFACE = 1, 2, 4, 6, 8, 9
MEMBER_REF, CONSTANT, ATTRIBUTE, LAYOUT, IMPL_MAP, NESTED = 10, 11, 12, 15, 28, 41

# Columns of every table: a number of bytes, a heap, a table, or a choice of tables.
CODED = {
    "TypeDefOrRef": (2, [2, 1, 27]),
    "HasConstant": (2, [4, 8, 23]),
    "HasCustomAttribute": (5, [6, 4, 1, 2, 8, 9, 10, 0, 14, 23, 20, 17, 26, 27, 32, 35, 38, 39, 40, 42, 44, 43]),
    "HasFieldMarshal": (1, [4, 8]),
    "HasDeclSecurity": (2, [2, 6, 32]),
    "MemberRefParent": (3, [2, 1, 26, 6, 27]),
    "HasSemantics": (1, [20, 23]),
    "MethodDefOrRef": (1, [6, 10]),
    "MemberForwarded": (1, [4, 6]),
    "Implementation": (2, [38, 35, 39]),
    "CustomAttributeType": (3, [None, None, 6, 10, None]),
    "ResolutionScope": (2, [0, 26, 35, 1]),
    "TypeOrMethodDef": (1, [2, 6]),
}
SCHEMA = {
    0: [2, "S", "G", "G", "G"],
    1: ["ResolutionScope", "S", "S"],
    2: [4, "S", "S", "TypeDefOrRef", (4,), (6,)],
    4: [2, "S", "B"],
    6: [4, 2, 2, "S", "B", (8,)],
    8: [2, 2, "S"],
    9: [(2,), "TypeDefOrRef"],
    10: ["MemberRefParent", "S", "B"],
    11: [2, "HasConstant", "B"],
    12: ["HasCustomAttribute", "CustomAttributeType", "B"],
    13: ["HasFieldMarshal", "B"],
    14: [2, "HasDeclSecurity", "B"],
    15: [2, 4, (2,)],
    16: [4, (4,)],
    17: ["B"],
    18: [(2,), (20,)],
    20: [2, "S", "TypeDefOrRef"],
    21: [(2,), (23,)],
    23: [2, "S", "B"],
    24: [2, (6,), "HasSemantics"],
    25: [(2,), "MethodDefOrRef", "MethodDefOrRef"],
    26: ["S"],
    27: ["B"],
    28: [2, "MemberForwarded", "S", (26,)],
    29: [4, (4,)],
    32: [4, 2, 2, 2, 2, 4, "B", "S", "S"],
    35: [2, 2, 2, 2, 4, "B", "S", "S", "B"],
    41: [(2,), (2,)],
    42: [2, 2, "TypeOrMethodDef", "S"],
}


class Metadata:
    def __init__(self, path):
        data = open(path, "rb").read()
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        count, optional = struct.unpack_from("<H12xH", data, pe + 6)
        magic = struct.unpack_from("<H", data, pe + 24)[0]
        directory = pe + 24 + (96 if magic == 0x10B else 112) + 14 * 8
        sections = []
        for n in range(count):
            at = pe + 24 + optional + n * 40
            size, rva, raw_size, raw = struct.unpack_from("<IIII", data, at + 8)
            sections.append((rva, max(size, raw_size), raw))

        def offset(rva):
            for start, size, raw in sections:
                if start <= rva < start + size:
                    return rva - start + raw
            raise ValueError(hex(rva))

        cli = offset(struct.unpack_from("<I", data, directory)[0])
        root = offset(struct.unpack_from("<I", data, cli + 8)[0])
        assert data[root : root + 4] == b"BSJB"
        length = struct.unpack_from("<I", data, root + 12)[0]
        at = root + 16 + length
        streams = {}
        for _ in range(struct.unpack_from("<H", data, at + 2)[0]):
            start, size = struct.unpack_from("<II", data, at + 4)
            end = data.index(b"\0", at + 12)
            streams[data[at + 12 : end].decode()] = data[root + start : root + start + size]
            at = at + 12 + (end - at - 12 + 4) // 4 * 4 - 4
        self.strings, self.blobs = streams["#Strings"], streams["#Blob"]
        self.read_tables(streams["#~"])

    def read_tables(self, data):
        heaps, valid = struct.unpack_from("<6xBxQ", data)
        counts, at = {}, 24
        for table in range(64):
            if valid >> table & 1:
                counts[table] = struct.unpack_from("<I", data, at)[0]
                at += 4
        width = {"S": 4 if heaps & 1 else 2, "G": 4 if heaps & 2 else 2, "B": 4 if heaps & 4 else 2}

        def size(column):
            if isinstance(column, int):
                return column
            if isinstance(column, tuple):
                return 4 if counts.get(column[0], 0) >= 1 << 16 else 2
            if column in width:
                return width[column]
            bits, tables = CODED[column]
            most = max(counts.get(t, 0) for t in tables if t is not None)
            return 4 if most >= 1 << (16 - bits) else 2

        self.rows = defaultdict(list)
        for table, count in sorted(counts.items()):
            sizes = [size(c) for c in SCHEMA[table]]
            row = struct.Struct("<" + "".join({1: "B", 2: "H", 4: "I"}[s] for s in sizes))
            for values in row.iter_unpack(data[at : at + row.size * count]):
                self.rows[table].append(values)
            at += row.size * count

    def string(self, at):
        return self.strings[at : self.strings.index(b"\0", at)].decode()

    def blob(self, at):
        size, at = compressed(self.blobs, at)
        return self.blobs[at : at + size]


def compressed(data, at):
    first = data[at]
    if first < 0x80:
        return first, at + 1
    if first < 0xC0:
        return (first & 0x3F) << 8 | data[at + 1], at + 2
    return (first & 0x1F) << 24 | data[at + 1] << 16 | data[at + 2] << 8 | data[at + 3], at + 4


PRIMITIVES = {
    1: "void", 2: "BOOLEAN", 3: "WCHAR", 4: "int8_t", 5: "uint8_t", 6: "int16_t", 7: "uint16_t",
    8: "int32_t", 9: "uint32_t", 10: "int64_t", 11: "uint64_t", 12: "float", 13: "double",
    24: "intptr_t", 25: "uintptr_t", 28: "void *",
}
SIZES = {
    "BOOLEAN": 1, "WCHAR": 2, "int8_t": 1, "uint8_t": 1, "int16_t": 2, "uint16_t": 2,
    "int32_t": 4, "uint32_t": 4, "int64_t": 8, "uint64_t": 8,
}
# Names that mean something else in C, or that the metadata spells in its own way.
RENAMED = {"PWSTR": "LPWSTR", "PSTR": "LPSTR", "Guid": "GUID"}
WINDOW_PARAMS = {"HWND": "hWnd", "WPARAM": "wParam", "LPARAM": "lParam"}
# Several names can stand for one number. The first one is what people see.
PREFERRED = {
    "S_OK", "ERROR_SUCCESS", "STATUS_SUCCESS", "STATUS_WAIT_0", "STATUS_PENDING", "WS_OVERLAPPEDWINDOW", "WS_OVERLAPPED",
    "WS_THICKFRAME", "WS_MINIMIZE", "WS_MINIMIZEBOX", "WS_MAXIMIZEBOX", "DT_LEFT", "GENERIC_READ", "GENERIC_WRITE",
}
IDENTIFIER = re.compile(r"[A-Za-z_]\w*")
KEYWORDS = {"default", "class", "new", "delete", "this", "operator", "template", "register", "union", "struct"}


class Writer:
    def __init__(self, lines):
        self.lines = lines
        self.groups = defaultdict(dict)

    def read(self, path):
        m = self.m = Metadata(path)
        rows = m.rows
        self.attributes = defaultdict(list)
        for parent, kind, value in rows[ATTRIBUTE]:
            tag, row = parent & 31, parent >> 5
            table = CODED["HasCustomAttribute"][1][tag]
            if kind & 7 == 3:
                owner = rows[MEMBER_REF][(kind >> 3) - 1][0]
                name = m.string(rows[TYPE_REF][(owner >> 3) - 1][1]) if owner & 7 == 1 else ""
            else:
                name = self.owner_of_method(kind >> 3)
            self.attributes[table, row].append((name, value))
        self.constants = {}
        for kind, parent, value in rows[CONSTANT]:
            if parent & 3 == 0:
                self.constants[parent >> 2] = (kind & 0xFF, m.blob(value))
        self.nested = defaultdict(list)
        self.outer = {}
        for inner, outer in rows[NESTED]:
            self.nested[outer].append(inner)
            self.outer[inner] = outer
        self.packing = {owner: pack for pack, _, owner in rows[LAYOUT]}
        self.bases = {row: base for row, base in rows[INTERFACE]}
        self.imports = {row[1] >> 1 for row in rows[IMPL_MAP]}
        self.by_name = {}
        for n in range(1, len(rows[TYPE_DEF]) + 1):
            self.by_name.setdefault(m.string(rows[TYPE_DEF][n - 1][1]), n)
        for n in range(1, len(rows[TYPE_DEF]) + 1):
            if n not in self.outer:
                self.type(n)

    def owner_of_method(self, method):
        types = self.m.rows[TYPE_DEF]
        low, high = 0, len(types)
        while low + 1 < high:
            middle = (low + high) // 2
            low, high = (middle, high) if types[middle][5] <= method else (low, middle)
        return self.m.string(types[low][1])

    def has(self, table, row, name):
        return any(known == name for known, _ in self.attributes[table, row])

    def argument(self, table, row, name):
        """The text that an attribute has as its argument."""
        for known, value in self.attributes[table, row]:
            if known == name:
                blob = self.m.blob(value)
                if len(blob) > 3 and blob[2] != 0xFF:
                    size, at = compressed(blob, 2)
                    return blob[at : at + size].decode(errors="replace")
        return None

    def range(self, table, column, row, target):
        rows = self.m.rows[table]
        first = rows[row - 1][column]
        last = rows[row][column] if row < len(rows) else len(self.m.rows[target]) + 1
        return range(first, last)

    def base_name(self, base):
        if base == 0:
            return ""
        tag, row = base & 3, base >> 2
        return self.m.string(self.m.rows[[TYPE_DEF, TYPE_REF][tag]][row - 1][1])

    # Signatures. A type is a function from a name to its declaration.

    def signature(self, blob, at):
        kind = blob[at]
        at += 1
        if kind in (0x0F, 0x10):
            inner, at = self.signature(blob, at)
            return (lambda name, inner=inner: inner(f"*{name}")), at
        if kind in (0x11, 0x12):
            token, at = compressed(blob, at)
            row, table = token >> 2, [TYPE_DEF, TYPE_REF][token & 3]
            name = self.m.string(self.m.rows[table][row - 1][1])
            definition = row if table == TYPE_DEF else self.by_name.get(name)
            if table == TYPE_DEF and row in self.outer:
                return (lambda text, row=row: self.record(row, text)), at
            if table == TYPE_REF and self.m.rows[TYPE_REF][row - 1][0] & 3 == 3:
                return (lambda text, name=name: self.nested_reference(name, text)), at
            name = RENAMED.get(name, name)
            # Interfaces are always used through pointers, which the metadata leaves out.
            star = "*" if definition and self.is_interface(definition) else ""
            return (lambda text, name=name, star=star: f"{name} {star}{text}"), at
        if kind == 0x14:
            inner, at = self.signature(blob, at)
            _, at = compressed(blob, at)
            count, at = compressed(blob, at)
            sizes = []
            for _ in range(count):
                size, at = compressed(blob, at)
                sizes.append(size)
            lows, at = compressed(blob, at)
            for _ in range(lows):
                _, at = compressed(blob, at)
            return (lambda name, inner=inner, size=(sizes or [1])[0]: inner(f"{name}[{size}]")), at
        if kind in (0x1F, 0x20):
            _, at = compressed(blob, at)
            return self.signature(blob, at)
        name = PRIMITIVES.get(kind, "void *")
        return (lambda text, name=name: f"{name} {text}"), at

    def nested_reference(self, name, text):
        for row in self.nested.get(self.current, []):
            if self.m.string(self.m.rows[TYPE_DEF][row - 1][1]) == name:
                return self.record(row, text)
        return f"void *{text}"

    def is_interface(self, row):
        return self.m.rows[TYPE_DEF][row - 1][0] & 0x20 != 0

    def prototype(self, method, name, this=None):
        _, _, _, _, sig, _ = self.m.rows[METHOD][method - 1]
        blob = self.m.blob(sig)
        count, at = compressed(blob, 1)
        result, at = self.signature(blob, at)
        names = {}
        for param in self.range(METHOD, 5, method, PARAM):
            _, position, text = self.m.rows[PARAM][param - 1]
            enum = self.argument(PARAM, param, "AssociatedEnumAttribute")
            names[position] = (self.m.string(text), enum)
        params = [f"{this} *this"] if this else []
        for n in range(1, count + 1):
            ty, at = self.signature(blob, at)
            text, enum = names.get(n, (f"arg{n}", None))
            text = text + "_" if text in KEYWORDS else text
            if re.fullmatch(r"param\d+", text):
                # Not a name. What windows get has the same names everywhere, though.
                known = ty("").strip()
                is_message = known == "uint32_t" and n > 1 and params[-1] == "HWND hWnd"
                text = "uMsg" if is_message else WINDOW_PARAMS.get(known, "")
            declared = ty(text)
            if enum and re.fullmatch(r"u?int\d+_t \w+", declared):
                declared = f"{enum} {text}"
            elif name.startswith("CreateFile") and text == "dwDesiredAccess":
                declared = f"FILE_ACCESS_RIGHTS {text}"
            elif text in ("Msg", "uMsg", "msg", "wMsg") and declared.startswith("uint32_t "):
                declared = f"WINDOW_MESSAGE {text}"
            params.append(declared.strip())
        if blob[0] & 0x0F == 5:
            params.append("...")
        return result(f"{name}({', '.join(params) or 'void'})")

    # Definitions.

    def add(self, kind, name, text):
        self.lines.setdefault(kind + name, re.sub(r"\s+", " ", text).replace("* ", "*").strip())

    def record(self, row, name):
        flags, own, _, _, fields, _ = self.m.rows[TYPE_DEF][row - 1]
        previous, self.current = getattr(self, "current", None), row
        keyword = "union" if flags & 0x18 == 0x10 else "struct"
        own_name = self.m.string(own)
        parts = []
        for field in self.range(TYPE_DEF, 4, row, FIELD):
            attributes, text, sig = self.m.rows[FIELD][field - 1]
            if attributes & 0x10:
                continue
            ty, _ = self.signature(self.m.blob(sig), 1)
            text = self.m.string(text)
            bits = [value for known, value in self.attributes[FIELD, field] if known == "NativeBitfieldAttribute"]
            if bits:
                parts += self.bit_fields(ty, bits)
                continue
            enum = self.argument(FIELD, field, "AssociatedEnumAttribute")
            declared = ty(text + "_" if text in KEYWORDS else text)
            if enum and re.fullmatch(r"u?int\d+_t \w+", declared):
                declared = f"{enum} {text}"
            elif own_name == "MSG" and text == "message":
                declared = f"WINDOW_MESSAGE {text}"
            parts.append(declared + ";")
        self.current = previous
        own = own_name if row not in self.outer else ""
        return f"{keyword} {own} {{ {' '.join(parts)} }} {name}"

    def bit_fields(self, ty, bits):
        out, position = [], 0
        for value in sorted(bits, key=lambda value: self.bit_field(value)[1]):
            name, start, count = self.bit_field(value)
            if start > position:
                out.append(ty(f": {start - position}") + ";")
            out.append(ty(f"{name} : {count}") + ";")
            position = start + count
        return out

    def bit_field(self, value):
        blob = self.m.blob(value)
        size, at = compressed(blob, 2)
        name = blob[at : at + size].decode()
        return (name, *struct.unpack_from("<QQ", blob, at + size))

    def architecture(self, table, row):
        """Which processors something is for: x86, x64, ARM64."""
        for known, value in self.attributes[table, row]:
            if known == "SupportedArchitectureAttribute":
                return struct.unpack_from("<I", self.m.blob(value), 2)[0]
        return 7

    def value(self, field):
        kind, blob = self.constants[field]
        form = {2: "B", 3: "H", 4: "b", 5: "B", 6: "h", 7: "H", 8: "i", 9: "I", 10: "q", 11: "Q"}.get(kind)
        return struct.unpack("<" + form, blob)[0] if form else None

    def type(self, row):
        flags, name, _, base, _, _ = self.m.rows[TYPE_DEF][row - 1]
        name, base = self.m.string(name), self.base_name(base)
        if name == "Apis":
            return self.functions(row)
        if not IDENTIFIER.fullmatch(name) or name.endswith("Attribute"):
            return None
        if flags & 0x20:
            return self.interface(row, name)
        arch = self.architecture(TYPE_DEF, row)
        kind = {1: "t", 4: "a"}.get(arch, "T")
        if base == "MulticastDelegate":
            methods = self.range(TYPE_DEF, 5, row, METHOD)
            invoke = [n for n in methods if self.m.string(self.m.rows[METHOD][n - 1][3]) == "Invoke"]
            if invoke:
                self.add(kind, name, f"typedef {self.prototype(invoke[0], f'(*{name})')};")
        elif base == "Enum":
            self.enum(row, name)
        elif base == "ValueType" and name not in RENAMED:
            for known, value in self.attributes[TYPE_DEF, row]:
                if known == "GuidAttribute":
                    return self.add("G", self.guid(self.m.blob(value)[2:18]), f"CLSID_{name}")
            if self.has(TYPE_DEF, row, "NativeTypedefAttribute") or self.has(TYPE_DEF, row, "MetadataTypedefAttribute"):
                field = self.range(TYPE_DEF, 4, row, FIELD)[0]
                ty, _ = self.signature(self.m.blob(self.m.rows[FIELD][field - 1][2]), 1)
                if name not in ("HRESULT", "NTSTATUS"):
                    self.add(kind, name, f"typedef {ty(name)};")
            else:
                pack = self.packing.get(row, 0)
                text = self.record(row, "") + ";"
                self.add(kind, name, f"\x01{pack}\x02{text}" if pack else text)
        return None

    def enum(self, row, name):
        size, signed, variants = 4, False, []
        for field in self.range(TYPE_DEF, 4, row, FIELD):
            attributes, text, sig = self.m.rows[FIELD][field - 1]
            if attributes & 0x10:
                value = self.value(field)
                if value is not None:
                    variants.append(f"{self.m.string(text)} = {value}")
            else:
                ty, _ = self.signature(self.m.blob(sig), 1)
                underlying = ty("").strip()
        if name == "FILE_ACCESS_RIGHTS":
            generic = {"GENERIC_READ": 1 << 31, "GENERIC_WRITE": 1 << 30, "GENERIC_EXECUTE": 1 << 29, "GENERIC_ALL": 1 << 28}
            variants = [f"{known} = {value}" for known, value in generic.items()] + variants
        variants.sort(key=lambda variant: variant.split()[0] not in PREFERRED)
        self.add("T", name, f"enum {name} : {underlying} {{ {', '.join(variants)} }};")

    def interface(self, row, name):
        methods, bases, at = [], [], row
        while at:
            bases.append(at)
            base = self.bases.get(at, 0)
            at = 0
            if base:
                known = self.base_name(base)
                at = base >> 2 if base & 3 == 0 else self.by_name.get(known, 0)
                if not at and known != "IUnknown":
                    return
        seen = defaultdict(int)
        for base in reversed(bases):
            for method in self.range(TYPE_DEF, 5, base, METHOD):
                text = self.m.string(self.m.rows[METHOD][method - 1][3])
                seen[text] += 1
                text += "" if seen[text] == 1 else str(seen[text])
                methods.append(self.prototype(method, f"(*{text})", name) + ";")
        self.add("T", f"{name}Vtbl", f"struct {name}Vtbl {{ {' '.join(methods)} }};")
        self.add("T", name, f"struct {name} {{ {name}Vtbl *lpVtbl; }};")
        for known, value in self.attributes[TYPE_DEF, row]:
            if known == "GuidAttribute":
                self.add("G", self.guid(self.m.blob(value)[2:18]), f"IID_{name}")

    @staticmethod
    def guid(raw):
        a, b, c = struct.unpack_from("<IHH", raw)
        return f"{a:08x}-{b:04x}-{c:04x}-{raw[8:10].hex()}-{raw[10:16].hex()}"

    def functions(self, row):
        is_interface = self.m.string(self.m.rows[TYPE_DEF][row - 1][2]).startswith("Windows.Win32.UI.")
        for method in self.range(TYPE_DEF, 5, row, METHOD):
            if method not in self.imports:
                continue
            name = self.m.string(self.m.rows[METHOD][method - 1][3])
            noreturn = "__attribute__((noreturn)) " if self.has(METHOD, method, "DoesNotReturnAttribute") else ""
            kind = "F" if self.architecture(METHOD, method) & 6 else "f"
            self.add(kind, name, noreturn + self.prototype(method, name) + ";")
        for field in self.range(TYPE_DEF, 4, row, FIELD):
            name = self.m.string(self.m.rows[FIELD][field - 1][1])
            blob = self.m.blob(self.m.rows[FIELD][field - 1][2])
            if field not in self.constants:
                for known, value in self.attributes[FIELD, field]:
                    if known == "GuidAttribute":
                        self.add("G", self.guid(self.m.blob(value)[2:18]), name)
                continue
            value = self.value(field)
            if value is None:
                continue
            if name.startswith("WM_") and value <= 0x8000 and is_interface:
                # The ends of a range share a number with a real message.
                if not name.endswith(("FIRST", "LAST")):
                    self.groups["WINDOW_MESSAGE"].setdefault(value, name)
            elif blob[1] == 0x11:
                token, _ = compressed(blob, 2)
                of = self.m.string(self.m.rows[[TYPE_DEF, TYPE_REF][token & 3]][(token >> 2) - 1][1])
                if of in ("HRESULT", "NTSTATUS"):
                    if name in PREFERRED:
                        self.groups[of][value] = name
                    self.groups[of].setdefault(value, name)

    def finish(self):
        for name, values in self.groups.items():
            underlying = "uint32_t" if name == "WINDOW_MESSAGE" else "int32_t"
            text = ", ".join(f"{known} = {value}" for value, known in sorted(values.items()))
            self.add("T", name, f"enum {name} : {underlying} {{ {text} }};")


def main():
    *inputs, output = sys.argv[1:]
    lines = {}
    writer = Writer(lines)
    for path in inputs:
        writer.read(path)
    writer.finish()
    packed = re.compile("\x01(\\d+)\x02(.*)")
    out = []
    for name in sorted(lines, key=lambda name: name.encode()):
        text = lines[name]
        match = packed.fullmatch(text)
        if match:
            text = f"#pragma pack({match[1]})\v{match[2]}\v#pragma pack()"
        out.append(f"{name}\t{text}\n")
    text = "".join(out).encode()
    with open(output, "wb") as file:
        file.write(gzip.compress(text, 9, mtime=0))
    kinds = defaultdict(int)
    for name in lines:
        kinds[name[0]] += 1
    print(dict(kinds), len(text), "bytes")


main()
