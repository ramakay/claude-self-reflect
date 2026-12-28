//! The Mac program is linked with chained fixups (`build.rs`), so a hook does not pay for
//! correcting pointers it never reads. A linker that drops the flag makes every hook slower
//! and nothing else shows it.
#![cfg(target_os = "macos")]

use std::io::Read;

const MACH_O_64: u32 = 0xfeed_facf;
const CHAINED_FIXUPS: u32 = 0x8000_0034;
const DYLD_INFO: [u32; 2] = [0x22, 0x8000_0022];

#[test]
fn the_program_starts_with_chained_fixups() {
    let mut head = Vec::new();
    std::fs::File::open(env!("CARGO_BIN_EXE_csr-engine"))
        .and_then(|file| file.take(64 * 1024).read_to_end(&mut head))
        .expect("the program is readable");
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap());
    assert_eq!(word(0), MACH_O_64);
    let mut at = 32;
    let mut commands = Vec::new();
    for _ in 0..word(16) {
        commands.push(word(at));
        at += word(at + 4) as usize;
    }
    assert!(commands.contains(&CHAINED_FIXUPS), "{commands:x?}");
    assert!(!commands.iter().any(|command| DYLD_INFO.contains(command)));
}
