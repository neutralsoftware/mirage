//! Frame layout from the first instructions of a function.
//!
//! Debug information places variables relative to registers. The decompiler counts from the
//! stack pointer at entry, so the distance between the two has to be measured.

use ghidra_decompiler::opcodes::OpCode;
use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
use mirage_core::{Address, ArchKind};

use crate::debug::Storage;
use crate::image::Image;
use crate::lift::{Lifter, Place};

/// Offsets from the stack pointer at entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// Frame pointer after the prologue, when one is set up.
    pub frame_pointer: Option<i64>,
    /// Stack pointer after the prologue.
    pub stack_pointer: i64,
    /// Bytes the call itself pushed.
    return_address: i64,
}

impl Frame {
    pub fn resolve(&self, storage: Storage) -> Option<i64> {
        match storage {
            Storage::CallFrame(offset) => Some(offset + self.return_address),
            Storage::FramePointer(offset) => Some(self.frame_pointer? + offset),
            Storage::StackPointer(offset) => Some(self.stack_pointer + offset),
        }
    }
}

pub fn measure(image: &Image, lifter: Option<&Lifter>, address: Address) -> Frame {
    if let Some(lifter) = lifter {
        return lifted(image.info.arch, lifter, address).unwrap_or_default();
    }
    let code = image.slice(address);
    match image.info.arch {
        ArchKind::X86_64 => x86(code, 64),
        ArchKind::X86 => x86(code, 32),
        ArchKind::Aarch64 => arm64(code),
        _ => Frame::default(),
    }
}

/// Follows the stack pointer through p-code up to the first call or jump.
fn lifted(arch: ArchKind, lifter: &Lifter, address: Address) -> Option<Frame> {
    #[derive(Clone, Copy)]
    enum Value {
        Constant(u64),
        Stack(i64),
    }
    let (stack, frames): (_, &[&str]) = match arch {
        ArchKind::Arm => ("sp", &["r11", "r7"]),
        ArchKind::Mips | ArchKind::Mips64 => ("sp", &["s8"]),
        ArchKind::PowerPc | ArchKind::PowerPc64 => ("r1", &["r31"]),
        ArchKind::Riscv32 | ArchKind::Riscv64 => ("sp", &["s0"]),
        ArchKind::LoongArch32 | ArchKind::LoongArch64 => ("sp", &["fp"]),
        _ => return None,
    };
    let stack = lifter.register(stack)?;
    let mut known = vec![(stack, Value::Stack(0))];
    let mut ops = Vec::new();
    let mut at = address;
    'code: for _ in 0..40 {
        let Some(length) = lifter.read(at, &mut ops) else {
            break;
        };
        at += length;
        for op in &ops {
            let value = |n: usize| -> Option<Value> {
                let input = op.inputs().get(n)?;
                if input.place == Place::Constant {
                    return Some(Value::Constant(input.offset));
                }
                known.iter().find(|k| k.0 == *input).map(|k| k.1)
            };
            let signed = |n: u64, size: u32| {
                let bits = 64 - size.clamp(1, 8) * 8;
                (n << bits) as i64 >> bits
            };
            let result = match op.code {
                OpCode::Branch
                | OpCode::Branchind
                | OpCode::Call
                | OpCode::Callind
                | OpCode::Return => break 'code,
                OpCode::Copy => value(0),
                OpCode::IntAdd | OpCode::IntSub => {
                    let sign = if op.code == OpCode::IntSub { -1 } else { 1 };
                    match (value(0), value(1)) {
                        (Some(Value::Stack(base)), Some(Value::Constant(n))) => {
                            Some(Value::Stack(base + sign * signed(n, op.inputs()[1].size)))
                        }
                        (Some(Value::Constant(n)), Some(Value::Stack(base))) if sign == 1 => {
                            Some(Value::Stack(base + signed(n, op.inputs()[0].size)))
                        }
                        (Some(Value::Constant(a)), Some(Value::Constant(b))) => {
                            Some(Value::Constant(a.wrapping_add_signed(sign * b as i64)))
                        }
                        _ => None,
                    }
                }
                OpCode::IntMult => match (value(0), value(1)) {
                    (Some(Value::Constant(a)), Some(Value::Constant(b))) => {
                        Some(Value::Constant(a.wrapping_mul(b)))
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(out) = op.out {
                known.retain(|k| k.0 != out);
                known.extend(result.map(|value| (out, value)));
            }
        }
    }
    let offset = |register| match known.iter().find(|k| k.0 == register)?.1 {
        Value::Stack(offset) => Some(offset),
        Value::Constant(_) => None,
    };
    Some(Frame {
        frame_pointer: frames
            .iter()
            .find_map(|name| offset(lifter.register(name)?)),
        stack_pointer: offset(stack)?,
        return_address: 0,
    })
}

fn x86(code: &[u8], bits: u32) -> Frame {
    let word = i64::from(bits / 8);
    let mut frame = Frame {
        return_address: word,
        ..Frame::default()
    };
    let mut sp = 0i64;
    let mut decoder = Decoder::new(bits, &code[..code.len().min(160)], DecoderOptions::NONE);
    let mut size_in_rax = None;
    for _ in 0..32 {
        if !decoder.can_decode() {
            break;
        }
        let i = decoder.decode();
        let is_sp = |r: Register| matches!(r, Register::RSP | Register::ESP);
        let is_bp = |r: Register| matches!(r, Register::RBP | Register::EBP);
        match i.mnemonic() {
            Mnemonic::Push => sp -= word,
            Mnemonic::Mov if is_bp(i.op0_register()) && is_sp(i.op1_register()) => {
                frame.frame_pointer = Some(sp);
            }
            Mnemonic::Lea if is_bp(i.op0_register()) && is_sp(i.memory_base()) => {
                frame.frame_pointer = Some(sp + i.memory_displacement64() as i64);
            }
            // Large frames probe the stack with a helper that takes the size in EAX.
            Mnemonic::Mov
                if matches!(i.op0_register(), Register::EAX | Register::RAX)
                    && matches!(i.op1_kind(), OpKind::Immediate32 | OpKind::Immediate32to64) =>
            {
                size_in_rax = Some(i.immediate(1) as i64);
            }
            Mnemonic::Sub if is_sp(i.op0_register()) => {
                if i.op1_kind() == OpKind::Register {
                    sp -= size_in_rax.unwrap_or(0);
                } else {
                    sp -= i.immediate(1) as i64;
                }
            }
            Mnemonic::Call if size_in_rax.is_some() => {}
            // Argument spills are mixed into the prologue by MSVC.
            Mnemonic::Mov | Mnemonic::Endbr64 | Mnemonic::Endbr32 | Mnemonic::Lea => {}
            _ => break,
        }
    }
    frame.stack_pointer = sp;
    frame
}

fn arm64(code: &[u8]) -> Frame {
    let mut frame = Frame::default();
    let mut sp = 0i64;
    for chunk in code.as_chunks::<4>().0.iter().take(24) {
        let word = u32::from_le_bytes(*chunk);
        let (rd, rn) = (word & 31, word >> 5 & 31);
        let shift = if word >> 22 & 1 == 1 { 12 } else { 0 };
        let immediate = i64::from(word >> 10 & 0xfff) << shift;
        if word & 0xff80_0000 == 0xd100_0000 && rd == 31 && rn == 31 {
            sp -= immediate;
        } else if word & 0xff80_0000 == 0x9100_0000 && rn == 31 && rd == 29 {
            frame.frame_pointer = Some(sp + immediate);
        } else if word & 0xffc0_0000 == 0xa980_0000 && rn == 31 {
            // stp ..., [sp, #-n]!
            let scaled = (word >> 15 & 0x7f) as i64;
            sp += (if scaled >= 64 { scaled - 128 } else { scaled }) * 8;
        } else if word & 0xffe0_0c00 == 0xf800_0c00 && rn == 31 {
            // str ..., [sp, #-n]!
            let offset = (word >> 12 & 0x1ff) as i64;
            sp += if offset >= 256 { offset - 512 } else { offset };
        } else if word & 0x7c00_0000 == 0x1400_0000 || word & 0xfe00_0000 == 0xd600_0000 {
            break;
        }
    }
    frame.stack_pointer = sp;
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x86_64_frame_pointer_and_locals() {
        // push rbp; mov rbp,rsp; sub rsp,0x20; xor eax,eax
        let frame = x86(
            &[0x55, 0x48, 0x89, 0xe5, 0x48, 0x83, 0xec, 0x20, 0x31, 0xc0],
            64,
        );
        assert_eq!(frame.frame_pointer, Some(-8));
        assert_eq!(frame.stack_pointer, -0x28);
        assert_eq!(frame.resolve(Storage::FramePointer(-4)), Some(-12));
        assert_eq!(frame.resolve(Storage::CallFrame(-20)), Some(-12));
        assert_eq!(frame.resolve(Storage::StackPointer(0x20)), Some(-8));
    }

    #[test]
    fn arm64_both_styles() {
        // sub sp,sp,#0x30; stp x29,x30,[sp,#0x20]; add x29,sp,#0x20
        let code: Vec<u8> = [0xd100_c3ffu32, 0xa902_7bfd, 0x9100_83fd]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let frame = arm64(&code);
        assert_eq!(frame.frame_pointer, Some(-0x10));
        assert_eq!(frame.stack_pointer, -0x30);
        // stp x29,x30,[sp,#-0x20]!; mov x29,sp
        let code: Vec<u8> = [0xa9be_7bfdu32, 0x9100_03fd]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        assert_eq!(arm64(&code).frame_pointer, Some(-0x20));
    }
}
