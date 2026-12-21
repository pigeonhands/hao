//! The frame header in front of every method's bytecode: how many local slots
//! and operand-stack slots one call of the method needs.

use hao::dotnet::il::MethodBody;

use super::isa::OperandCipher;

/// The sizes of the two arrays the interpreter allocates for a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// Slots of the locals array: one per declared local.
    pub local_count: u16,
    /// Slots of the operand stack: the deepest the method's stack gets.
    pub stack_slots: u16,
}

impl FrameHeader {
    /// Encoded length in bytes: two little-endian `u16`s.
    pub const LEN: usize = 4;

    /// The frame `body` needs, or `None` if its stack is inconsistent or its
    /// locals don't fit a `u16` (malformed IL).
    ///
    /// Every method the VM accepts returns a value.
    pub fn of(body: &MethodBody) -> Option<Self> {
        let deepest = body.stack_heights(true).ok()?.into_iter().flatten().max()?;
        Some(Self {
            local_count: u16::try_from(body.locals.len()).ok()?,
            // One slot at least: the compiler's typed-zero prologue pushes a
            // value before storing it.
            stack_slots: deepest.max(1),
        })
    }

    /// The header's bytes, enciphered like any other `u16` operand.
    pub fn encode(&self, cipher: &OperandCipher) -> [u8; Self::LEN] {
        let [l0, l1] = (self.local_count ^ cipher.u16_key).to_le_bytes();
        let [s0, s1] = (self.stack_slots ^ cipher.u16_key).to_le_bytes();
        [l0, l1, s0, s1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::OpCode;
    use hao::prelude::*;

    #[test]
    fn sizes_come_from_the_body() {
        let body = Emitter::build(|e| {
            let sum = e.declare_local(TypeSig::INT32);
            e.declare_local(TypeSig::INT32);
            e.ldarg(0).ldarg(1).ldarg(2).op(OpCode::Add).op(OpCode::Add);
            e.stloc(sum).ldloc(sum).ret();
        });
        let frame = FrameHeader::of(&body).unwrap();
        assert_eq!((frame.local_count, frame.stack_slots), (2, 3));
    }

    #[test]
    fn a_method_that_never_pushes_still_gets_a_slot() {
        let body = Emitter::build(|e| {
            let top = e.label();
            e.mark(top);
            e.branch(OpCode::Br, top);
        });
        assert_eq!(FrameHeader::of(&body).unwrap().stack_slots, 1);
    }

    #[test]
    fn an_underflowing_body_has_no_frame() {
        let body = Emitter::build(|e| {
            e.op(OpCode::Add).ret();
        });
        assert_eq!(FrameHeader::of(&body), None);
    }

    #[test]
    fn the_header_is_enciphered() {
        let frame = FrameHeader {
            local_count: 1,
            stack_slots: 0x0203,
        };
        let cipher = OperandCipher {
            u16_key: 0x00FF,
            ..OperandCipher::identity()
        };
        assert_eq!(frame.encode(&OperandCipher::identity()), [1, 0, 3, 2]);
        assert_eq!(frame.encode(&cipher), [0xFE, 0, 0xFC, 2]);
    }
}
