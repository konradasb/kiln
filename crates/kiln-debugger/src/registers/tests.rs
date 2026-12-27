use std::collections::BTreeSet;
use std::convert::Infallible;

use super::*;

/// Returns registers in which each value is the number of the register.
fn numbered(architecture: Architecture) -> Registers {
    let names: Vec<_> = architecture.registers().map(|r| r.name).collect();
    let number = |name| names.iter().position(|other| *other == name).unwrap();
    let read = |name| {
        let value = u128::try_from(number(name)).unwrap();
        Ok::<_, Infallible>((name != "ymm0h").then_some(value))
    };
    Registers::read(architecture, read).unwrap()
}

#[test]
fn names_are_unique() {
    for architecture in [Architecture::X86_64, Architecture::Aarch64] {
        let names: Vec<_> = architecture.registers().map(|r| r.name).collect();
        let unique: BTreeSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
        assert!(names.contains(&architecture.program_counter()));
    }
}

#[test]
fn numbers_match_those_of_gdb() {
    let registers = numbered(Architecture::X86_64);
    let expected = [
        ("rax", 0),
        ("rsp", 7),
        ("rip", 16),
        ("eflags", 17),
        ("gs", 23),
    ];
    for (name, number) in expected {
        assert_eq!(registers.value(name), number);
    }
    assert_eq!(registers.program_counter(), 16);
    let registers = numbered(Architecture::Aarch64);
    for (name, number) in [("x0", 0), ("x30", 30), ("sp", 31), ("pc", 32), ("cpsr", 33)] {
        assert_eq!(registers.value(name), number);
    }
}

#[test]
fn values_have_the_size_of_their_register() {
    let mut registers = numbered(Architecture::X86_64);
    assert_eq!(registers.encode(1).unwrap(), b"0100000000000000");
    assert_eq!(registers.encode(17).unwrap(), b"11000000");
    assert_eq!(registers.encode(24).unwrap(), b"18000000000000000000");
    let unavailable = registers.values.iter().position(Option::is_none).unwrap();
    assert_eq!(registers.encode(unavailable).unwrap(), [b'x'; 32]);
    assert_eq!(registers.encode(1000), None);

    registers.decode(1, b"efcdab8967452301").unwrap();
    assert_eq!(registers.value("rbx"), 0x0123_4567_89ab_cdef);
    let old = numbered(Architecture::X86_64);
    let changes: Vec<_> = registers.changes_since(&old).collect();
    assert_eq!(changes, [("rbx", 0x0123_4567_89ab_cdef)]);
    for (number, text) in [
        (1, &b"00"[..]),
        (17, b"0000000000000000"),
        (unavailable, &[b'0'; 32]),
        (1000, b"00"),
        (1, b"xxxxxxxxxxxxxxxx"),
    ] {
        assert_eq!(registers.decode(number, text), Err(GuestError::Invalid));
    }
}

#[test]
fn large_registers_keep_all_bits() {
    let mut registers = numbered(Architecture::Aarch64);
    let number = registers.architecture.registers();
    let number = number.take_while(|register| register.name != "v1").count();
    let text = b"000102030405060708090a0b0c0d0e0f";
    registers.decode(number, text).unwrap();
    assert_eq!(registers.encode(number).unwrap(), text);
    let old = numbered(Architecture::Aarch64);
    let changes: Vec<_> = registers.changes_since(&old).collect();
    let value = 0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100;
    assert_eq!(changes, [("v1", value)]);
}

#[test]
fn all_values_survive_the_encoding() {
    for architecture in [Architecture::X86_64, Architecture::Aarch64] {
        let registers = numbered(architecture);
        let text = registers.encode_all();
        let mut copy = registers.clone();
        for value in copy.values.iter_mut().flatten() {
            *value = 0;
        }
        copy.decode_all(&text).unwrap();
        assert_eq!(copy, registers);
        // GDB may send only the general registers.
        copy.decode_all(&text[..16]).unwrap();
        assert_eq!(copy.decode_all(&text[..17]), Err(GuestError::Invalid));
    }
}
