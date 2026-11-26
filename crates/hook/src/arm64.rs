//! `AArch64` instruction analysis for inline hooks, the arm64 counterpart of
//! [`x86`](crate::x86).
//!
//! Every instruction is four bytes, so decoding is a handful of bitmask tests
//! rather than a full disassembler. Only what the hook engine needs lives here:
//! whether a displaced prologue can run from a trampoline, and the small reads
//! locators share. Discord's own `discord-phoenix` on Apple Silicon is the
//! same Rust as the x86 desktop builds, so the locators differ from
//! [`crate::x86`] only in how an address is formed, not in what they look for.

/// A 32-bit little-endian word at `code[at..]`, or `None` past the end.
#[must_use]
pub fn word_at(code: &[u8], at: usize) -> Option<u32> {
   let bytes = code.get(at..at + 4)?;
   Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Whether `word` reads or writes the PC.
///
/// Its position in the binary decides where it goes, so moving it to a
/// trampoline changes what it does. Covers `ADR`, `ADRP`, the
/// compare-and-branch and test-and-branch forms, every conditional and
/// unconditional immediate branch, `BL`, and the `LDR`/`LDRSW` literal loads
/// that read from a PC-relative pool.
#[must_use]
pub const fn pc_relative(word: u32) -> bool {
   // ADR / ADRP: op[31] . immlo . 1 0000 . immhi . Rd
   (word & 0x1F00_0000) == 0x1000_0000
      // Unconditional branch immediate: B (0x14000000) and BL (0x94000000).
      || (word & 0x7C00_0000) == 0x1400_0000
      // Conditional branch immediate: B.cond, 0101 010x.
      || (word & 0xFE00_0000) == 0x5400_0000
      // Compare-and-branch: CBZ / CBNZ, x011 010x.
      || (word & 0x7E00_0000) == 0x3400_0000
      // Test-and-branch: TBZ / TBNZ, x011 011x.
      || (word & 0x7E00_0000) == 0x3600_0000
      // LDR / LDRSW (literal): 0x011 000.
      || (word & 0x3B00_0000) == 0x1800_0000
}

/// Whether the bytes displaced by a hook can run unchanged from a trampoline:
/// a whole number of instructions, none of which reads the PC.
#[must_use]
pub fn relocatable(code: &[u8], _ip: usize) -> bool {
   if code.is_empty() || !code.len().is_multiple_of(4) {
      return false;
   }
   (0..code.len())
      .step_by(4)
      .all(|at| word_at(code, at).is_some_and(|word| !pc_relative(word)))
}

/// Target of a `BL`/`B` immediate branch at `ip`, if `word` is one.
#[must_use]
pub const fn branch_target(word: u32, ip: usize) -> Option<usize> {
   if (word & 0x7C00_0000) != 0x1400_0000 {
      return None;
   }
   // 26-bit signed word offset.
   let imm = ((word & 0x03FF_FFFF) << 2).cast_signed() << 4 >> 4;
   Some(ip.wrapping_add_signed(imm as isize))
}

/// The page-relative address an `ADRP xD, #page` at `ip` forms (its low 12
/// bits are zero; an `ADD` after it carries the rest).
#[must_use]
pub const fn adrp_page(word: u32, ip: usize) -> Option<usize> {
   if (word & 0x9F00_0000) != 0x9000_0000 {
      return None;
   }
   let imm = (((word >> 5) & 0x7_FFFF) << 2 | (word >> 29) & 3).cast_signed() << 11 >> 11;
   Some((ip & !0xFFF).wrapping_add_signed((imm as isize) << 12))
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn flags_pc_relative_shapes() {
      assert!(pc_relative(0x9000_0000)); // adrp x0, .
      assert!(pc_relative(0x1000_0000)); // adr  x0, .
      assert!(pc_relative(0x9400_0000)); // bl   .
      assert!(pc_relative(0x1400_0000)); // b    .
      assert!(pc_relative(0x5400_0000)); // b.eq .
      assert!(pc_relative(0x3400_0000)); // cbz  .
      assert!(pc_relative(0x3600_0000)); // tbz  .
      assert!(pc_relative(0x5800_0050)); // ldr  x16, .
      // Position-independent prologue instructions stay put.
      assert!(!pc_relative(0xD503_237F)); // pacibsp
      assert!(!pc_relative(0xA9BF_7BFD)); // stp x29, x30, [sp, #-16]!
      assert!(!pc_relative(0xD10043FF)); // sub sp, sp, #16
      assert!(!pc_relative(0xAA00_03F3)); // mov x19, x0
   }

   #[test]
   fn relocatable_rejects_pc_relative_and_partials() {
      // pacibsp; stp; mov sp, fp — all position independent.
      let good = [
         0x7F, 0x23, 0x03, 0xD5, 0xFD, 0x7B, 0xBF, 0xA9, 0xFD, 0x03, 0x00, 0x91,
      ];
      assert!(relocatable(&good, 0x1000));
      // Ends mid-instruction.
      assert!(!relocatable(&good[..10], 0x1000));
      // Contains an adrp.
      let bad = [0x00, 0x00, 0x00, 0x90, 0xFD, 0x7B, 0xBF, 0xA9];
      assert!(!relocatable(&bad, 0x1000));
   }

   #[test]
   fn reads_branch_and_adrp_targets() {
      // bl #0x40 at 0x1000 -> 0x1040.
      assert_eq!(branch_target(0x9400_0010, 0x1000), Some(0x1040));
      // adrp x0, forming the current page from mid-page.
      assert_eq!(adrp_page(0x9000_0000, 0x1234), Some(0x1000));
   }
}
