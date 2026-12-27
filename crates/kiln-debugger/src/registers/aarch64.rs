//! The registers of aarch64.

use super::{Feature, Register};

/// The views of a vector register.
const VECTORS: &str = r#"<vector id="v2d" type="ieee_double" count="2"/><vector id="v2u" type="uint64" count="2"/><vector id="v2i" type="int64" count="2"/><vector id="v4f" type="ieee_single" count="4"/><vector id="v4u" type="uint32" count="4"/><vector id="v4i" type="int32" count="4"/><vector id="v8u" type="uint16" count="8"/><vector id="v8i" type="int16" count="8"/><vector id="v16u" type="uint8" count="16"/><vector id="v16i" type="int8" count="16"/><vector id="v1u" type="uint128" count="1"/><vector id="v1i" type="int128" count="1"/><union id="vnd"><field name="f" type="v2d"/><field name="u" type="v2u"/><field name="s" type="v2i"/></union><union id="vns"><field name="f" type="v4f"/><field name="u" type="v4u"/><field name="s" type="v4i"/></union><union id="vnh"><field name="u" type="v8u"/><field name="s" type="v8i"/></union><union id="vnb"><field name="u" type="v16u"/><field name="s" type="v16i"/></union><union id="vnq"><field name="u" type="v1u"/><field name="s" type="v1i"/></union><union id="aarch64v"><field name="d" type="vnd"/><field name="s" type="vns"/><field name="h" type="vnh"/><field name="b" type="vnb"/><field name="q" type="vnq"/></union>"#;

/// The groups of registers. GDB knows the names of the first two. The names in the last one are those
/// of QEMU, which the GDB scripts of Linux use.
pub(super) const FEATURES: &[Feature] = &[
    Feature {
        name: "org.gnu.gdb.aarch64.core",
        types: "",
        registers: CORE,
    },
    Feature {
        name: "org.gnu.gdb.aarch64.fpu",
        types: VECTORS,
        registers: &[
            vector("v0"),
            vector("v1"),
            vector("v2"),
            vector("v3"),
            vector("v4"),
            vector("v5"),
            vector("v6"),
            vector("v7"),
            vector("v8"),
            vector("v9"),
            vector("v10"),
            vector("v11"),
            vector("v12"),
            vector("v13"),
            vector("v14"),
            vector("v15"),
            vector("v16"),
            vector("v17"),
            vector("v18"),
            vector("v19"),
            vector("v20"),
            vector("v21"),
            vector("v22"),
            vector("v23"),
            vector("v24"),
            vector("v25"),
            vector("v26"),
            vector("v27"),
            vector("v28"),
            vector("v29"),
            vector("v30"),
            vector("v31"),
            Register::new("fpsr", 4, "int"),
            Register::new("fpcr", 4, "int"),
        ],
    },
    Feature {
        name: "org.kiln.aarch64.system",
        types: "",
        registers: &[
            Register::wide("SP_EL0"),
            Register::wide("ELR_EL1"),
            Register::wide("SPSR_EL1"),
            Register::wide("ESR_EL1"),
            Register::wide("FAR_EL1"),
            Register::wide("SCTLR_EL1"),
            Register::wide("TCR_EL1"),
            Register::wide("TTBR0_EL1"),
            Register::wide("TTBR1_EL1"),
            Register::wide("VBAR_EL1"),
            Register::wide("TPIDR_EL0"),
            Register::wide("TPIDR_EL1"),
        ],
    },
];

/// The registers without which GDB rejects a description.
const CORE: &[Register] = &[
    Register::wide("x0"),
    Register::wide("x1"),
    Register::wide("x2"),
    Register::wide("x3"),
    Register::wide("x4"),
    Register::wide("x5"),
    Register::wide("x6"),
    Register::wide("x7"),
    Register::wide("x8"),
    Register::wide("x9"),
    Register::wide("x10"),
    Register::wide("x11"),
    Register::wide("x12"),
    Register::wide("x13"),
    Register::wide("x14"),
    Register::wide("x15"),
    Register::wide("x16"),
    Register::wide("x17"),
    Register::wide("x18"),
    Register::wide("x19"),
    Register::wide("x20"),
    Register::wide("x21"),
    Register::wide("x22"),
    Register::wide("x23"),
    Register::wide("x24"),
    Register::wide("x25"),
    Register::wide("x26"),
    Register::wide("x27"),
    Register::wide("x28"),
    Register::wide("x29"),
    Register::wide("x30"),
    Register::new("sp", 8, "data_ptr"),
    Register::new("pc", 8, "code_ptr"),
    Register::narrow("cpsr"),
];

/// Returns a vector register, whose lower half is a floating-point register.
const fn vector(name: &'static str) -> Register {
    Register::new(name, 16, "aarch64v")
}
