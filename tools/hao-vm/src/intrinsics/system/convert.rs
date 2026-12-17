//! `Convert`, including base64.

use super::*;

// -------------------------------------------------------------- Convert ------

pub(super) fn convert_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::ToStringConv => {
            let s = match emu.pop() {
                Value::Str(s) => s,
                Value::I32(n) => n.to_string(),
                Value::I64(n) => n.to_string(),
                Value::F64(f, _) => f.to_string(),
                _ => return None,
            };
            emu.push(Value::Str(s));
        }
        Op::ToInt32Conv => {
            let n: i32 = pop_str(emu)?.trim().parse().ok()?;
            emu.push(Value::I32(n));
        }
        Op::ToInt64Conv => {
            let n: i64 = pop_str(emu)?.trim().parse().ok()?;
            emu.push(Value::I64(n));
        }
        Op::ToBooleanConv => {
            let b = match pop_str(emu)?.trim().to_ascii_lowercase().as_str() {
                "true" => 1,
                "false" => 0,
                _ => return None,
            };
            emu.push(Value::I32(b));
        }
        _ => unreachable!(),
    }
    Some(())
}

pub(super) fn base64_apply(op: Op, emu: &mut Emulator) -> Option<()> {
    match op {
        Op::FromBase64 => {
            let bytes = base64_decode(&pop_str(emu)?)?;
            emu.push(Value::byte_array(&bytes));
        }
        Op::ToBase64 => {
            let bytes = emu.pop().as_bytes()?;
            emu.push(Value::Str(base64_encode(&bytes)));
        }
        _ => unreachable!(),
    }
    Some(())
}

// ------------------------------------------------------------- base64 --------

pub(super) const B64: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(super) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64[(n >> 18 & 63) as usize] as char);
        out.push(B64[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(super) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut n = 0u32;
        let mut pad = 0;
        for i in 0..4 {
            n <<= 6;
            match chunk.get(i) {
                Some(b'=') | None => pad += 1,
                Some(&c) => n |= val(c)?,
            }
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}
