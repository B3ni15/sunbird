//! Locators for Desktop Phoenix on macOS (`Discord`, an arm64 Mach-O).
//!
//! The binary is the same Rust as the x86 desktop builds, so every struct
//! layout and the overall shape of each locator matches [`super::desktop`];
//! only how an address is formed differs. x86 loads a string with `lea
//! rip-relative`; arm64 builds it with `adrp xN, page; add xN, xN, :lo12:`.
//! This module shares the x86 module's public API (the same types and function
//! signatures), so `runtime-desktop` compiles unchanged on arm64. Locators not
//! yet reverse-engineered on arm64 return an error, which turns their feature
//! off rather than guessing.

use std::collections::{
   HashMap,
   HashSet,
};

use phoenix_hook::{
   arm64,
   image::Image,
};

use crate::{
   Found,
   one,
};

/// Maps each address in `targets` to the `adrp` instructions that form it.
///
/// One pass over the executable segments pairs every `adrp xN, page` with its
/// following `add`/`ldr xN, xN, :lo12:`. The arm64 counterpart of the x86 `lea`
/// reference search, indexed so a locator scans the 199 MB image once rather
/// than per target.
fn loads_of(image: &Image<'_>, targets: &HashSet<usize>) -> HashMap<usize, Vec<usize>> {
   let mut loads: HashMap<usize, Vec<usize>> = HashMap::new();
   for segment in image.segments.iter().filter(|segment| segment.executable) {
      let bytes = &segment.bytes;
      for (i, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
         let w = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
         let Some(page) = arm64::adrp_page(w, segment.addr + i * 4) else {
            continue;
         };
         let rd = w & 0x1F;
         for k in 1..=4 {
            let Some(next) = bytes.get((i + k) * 4..(i + k) * 4 + 4) else {
               break;
            };
            let n = u32::from_le_bytes([next[0], next[1], next[2], next[3]]);
            let same = ((n >> 5) & 0x1F) == rd;
            let lo = if (n & 0xFFC0_0000) == 0x9100_0000 && (n & 0x1F) == rd && same {
               ((n >> 10) & 0xFFF) as usize
            } else if (n & 0xFFC0_0000) == 0xF940_0000 && same {
               ((n >> 10) & 0xFFF) as usize * 8
            } else {
               continue;
            };
            let target = page | lo;
            if targets.contains(&target) {
               loads.entry(target).or_default().push(segment.addr + i * 4);
            }
            break;
         }
      }
   }
   loads
}

/// The access-gate check the runtime forces to pass.
///
/// The startup notice dispatcher calls this small function before it renders
/// the "This app isn't available for your account" gate; the gate shows only
/// while it returns false, so making it return true keeps the gate away.
///
/// Found from the unique `DESKTOP_ACCESS_GATE_TITLE` string: the code that
/// loads it is the gate's render function, whose one pointer load sits in the
/// dispatcher, two instructions after the `bl` to the check.
pub fn access_gate(image: &Image<'_>) -> Found<usize> {
   let title = one(
      "access gate title",
      &image.find_bytes(b"DESKTOP_ACCESS_GATE_TITLE"),
   )?;
   let title_load = one("access gate title load", &targets_loads(image, title))?;
   let render = image
      .function_containing(title_load)
      .ok_or("access gate render has no function start")?;
   // The dispatcher loads the render function's address to pass it on.
   let site = one("access gate dispatch", &targets_loads(image, render))?;
   // `bl check; tbnz w0, #0, skip; adrp xN, render` — the check is two
   // instructions before the render pointer load, guarded by the tbnz.
   let tbnz = image
      .read(site - 4, 4)
      .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
      .ok_or("access gate dispatch is unmapped")?;
   if tbnz & 0x7F00_001F != 0x3700_0000 || (tbnz >> 19) & 0x1F != 0 {
      return Err(format!("access gate dispatch at {site:#x}: no tbnz w0, #0"));
   }
   let bl = image
      .read(site - 8, 4)
      .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
      .ok_or("access gate dispatch is unmapped")?;
   let check = arm64::branch_target(bl, site - 8)
      .ok_or_else(|| format!("access gate dispatch at {site:#x}: no bl to the check"))?;
   if !image.is_code(check) {
      return Err(format!("access gate check {check:#x} is not code"));
   }
   Ok(check)
}

/// The `adrp` sites that form `target`, as a plain list.
fn targets_loads(image: &Image<'_>, target: usize) -> Vec<usize> {
   let set = std::iter::once(target).collect();
   loads_of(image, &set).remove(&target).unwrap_or_default()
}

/// Page 24's sidebar name `Phoenix` and its id `DESKTOP_PHOENIX`, the two
/// string literals the runtime relabels in place.
pub struct SettingsLabel {
   pub name: usize,
   pub id:   usize,
}

/// Finds the one loader that builds both page 24 label strings.
///
/// It loads the `DESKTOP_PHOENIX` id address and, a few instructions earlier,
/// the `Phoenix` name address. Unlike x86's COFF builds, the Mach-O keeps the
/// two strings apart, like the ELF build.
pub fn settings_label_parts(image: &Image<'_>) -> Found<SettingsLabel> {
   let names: HashSet<usize> = image.find_bytes(b"Phoenix").into_iter().collect();
   let ids: HashSet<usize> = image.find_bytes(b"DESKTOP_PHOENIX").into_iter().collect();
   if names.is_empty() || ids.is_empty() {
      return Err("settings label strings are missing".to_owned());
   }
   let targets: HashSet<usize> = names.union(&ids).copied().collect();
   let loads = loads_of(image, &targets);

   // Each id load, paired with a name load in the handful of instructions
   // before it: that one loader builds both for the page 24 sidebar entry.
   let mut found = Vec::new();
   for &id in &ids {
      let Some(id_loads) = loads.get(&id) else {
         continue;
      };
      for &id_load in id_loads {
         for &name in &names {
            if loads.get(&name).is_some_and(|name_loads| {
               name_loads
                  .iter()
                  .any(|&name_load| id_load.wrapping_sub(name_load) < 0x40)
            }) {
               found.push((name, id));
            }
         }
      }
   }
   found.sort_unstable();
   found.dedup();
   let (name, id) = one("settings label loader", &found)?;
   Ok(SettingsLabel { name, id })
}
