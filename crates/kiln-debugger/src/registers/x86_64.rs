//! The registers of x86-64.

use super::{Feature, Register};

/// The flags of the processor, which debuggers show by name.
const FLAGS: &str = r#"<flags id="i386_eflags" size="4"><field name="CF" start="0" end="0"/><field name="" start="1" end="1"/><field name="PF" start="2" end="2"/><field name="AF" start="4" end="4"/><field name="ZF" start="6" end="6"/><field name="SF" start="7" end="7"/><field name="TF" start="8" end="8"/><field name="IF" start="9" end="9"/><field name="DF" start="10" end="10"/><field name="OF" start="11" end="11"/><field name="NT" start="14" end="14"/><field name="RF" start="16" end="16"/><field name="VM" start="17" end="17"/><field name="AC" start="18" end="18"/><field name="VIF" start="19" end="19"/><field name="VIP" start="20" end="20"/><field name="ID" start="21" end="21"/></flags>"#;

/// The views of a vector register, and the flags of its control register.
const VECTORS: &str = r#"<vector id="v4f" type="ieee_single" count="4"/><vector id="v2d" type="ieee_double" count="2"/><vector id="v16i8" type="int8" count="16"/><vector id="v8i16" type="int16" count="8"/><vector id="v4i32" type="int32" count="4"/><vector id="v2i64" type="int64" count="2"/><union id="vec128"><field name="v4_float" type="v4f"/><field name="v2_double" type="v2d"/><field name="v16_int8" type="v16i8"/><field name="v8_int16" type="v8i16"/><field name="v4_int32" type="v4i32"/><field name="v2_int64" type="v2i64"/><field name="uint128" type="uint128"/></union><flags id="i386_mxcsr" size="4"><field name="IE" start="0" end="0"/><field name="DE" start="1" end="1"/><field name="ZE" start="2" end="2"/><field name="OE" start="3" end="3"/><field name="UE" start="4" end="4"/><field name="PE" start="5" end="5"/><field name="DAZ" start="6" end="6"/><field name="IM" start="7" end="7"/><field name="DM" start="8" end="8"/><field name="ZM" start="9" end="9"/><field name="OM" start="10" end="10"/><field name="UM" start="11" end="11"/><field name="PM" start="12" end="12"/><field name="FZ" start="15" end="15"/></flags>"#;

/// The groups of registers. GDB knows the names of all but the last. It combines the vector
/// registers into `ymm0` to `ymm15`.
pub(super) const FEATURES: &[Feature] = &[
    Feature {
        name: "org.gnu.gdb.i386.core",
        types: FLAGS,
        registers: CORE,
    },
    Feature {
        name: "org.gnu.gdb.i386.segments",
        types: "",
        registers: &[Register::wide("fs_base"), Register::wide("gs_base")],
    },
    Feature {
        name: "org.gnu.gdb.i386.sse",
        types: VECTORS,
        registers: &[
            vector("xmm0", "vec128"),
            vector("xmm1", "vec128"),
            vector("xmm2", "vec128"),
            vector("xmm3", "vec128"),
            vector("xmm4", "vec128"),
            vector("xmm5", "vec128"),
            vector("xmm6", "vec128"),
            vector("xmm7", "vec128"),
            vector("xmm8", "vec128"),
            vector("xmm9", "vec128"),
            vector("xmm10", "vec128"),
            vector("xmm11", "vec128"),
            vector("xmm12", "vec128"),
            vector("xmm13", "vec128"),
            vector("xmm14", "vec128"),
            vector("xmm15", "vec128"),
            Register::new("mxcsr", 4, "i386_mxcsr"),
        ],
    },
    Feature {
        name: "org.gnu.gdb.i386.avx",
        types: "",
        registers: &[
            vector("ymm0h", "uint128"),
            vector("ymm1h", "uint128"),
            vector("ymm2h", "uint128"),
            vector("ymm3h", "uint128"),
            vector("ymm4h", "uint128"),
            vector("ymm5h", "uint128"),
            vector("ymm6h", "uint128"),
            vector("ymm7h", "uint128"),
            vector("ymm8h", "uint128"),
            vector("ymm9h", "uint128"),
            vector("ymm10h", "uint128"),
            vector("ymm11h", "uint128"),
            vector("ymm12h", "uint128"),
            vector("ymm13h", "uint128"),
            vector("ymm14h", "uint128"),
            vector("ymm15h", "uint128"),
        ],
    },
    Feature {
        name: "org.kiln.x86.system",
        types: "",
        registers: &[
            Register::wide("k_gs_base"),
            Register::wide("cr0"),
            Register::wide("cr2"),
            Register::wide("cr3"),
            Register::wide("cr4"),
            Register::wide("cr8"),
            Register::wide("efer"),
        ],
    },
];

/// The registers without which GDB rejects a description.
const CORE: &[Register] = &[
    Register::wide("rax"),
    Register::wide("rbx"),
    Register::wide("rcx"),
    Register::wide("rdx"),
    Register::wide("rsi"),
    Register::wide("rdi"),
    Register::new("rbp", 8, "data_ptr"),
    Register::new("rsp", 8, "data_ptr"),
    Register::wide("r8"),
    Register::wide("r9"),
    Register::wide("r10"),
    Register::wide("r11"),
    Register::wide("r12"),
    Register::wide("r13"),
    Register::wide("r14"),
    Register::wide("r15"),
    Register::new("rip", 8, "code_ptr"),
    Register::new("eflags", 4, "i386_eflags"),
    Register::narrow("cs"),
    Register::narrow("ss"),
    Register::narrow("ds"),
    Register::narrow("es"),
    Register::narrow("fs"),
    Register::narrow("gs"),
    floating_point("st0"),
    floating_point("st1"),
    floating_point("st2"),
    floating_point("st3"),
    floating_point("st4"),
    floating_point("st5"),
    floating_point("st6"),
    floating_point("st7"),
    floating_point_control("fctrl"),
    floating_point_control("fstat"),
    floating_point_control("ftag"),
    floating_point_control("fiseg"),
    floating_point_control("fioff"),
    floating_point_control("foseg"),
    floating_point_control("fooff"),
    floating_point_control("fop"),
];

/// Returns a floating-point register.
const fn floating_point(name: &'static str) -> Register {
    Register::new(name, 10, "i387_ext")
}

/// Returns a control register of the floating-point unit.
const fn floating_point_control(name: &'static str) -> Register {
    Register::new(name, 4, "int")
}

/// Returns a vector register, or the upper half of one.
const fn vector(name: &'static str, kind: &'static str) -> Register {
    Register::new(name, 16, kind)
}
