//! The general, segment and control registers of a vCPU.

use kvm_bindings::{kvm_dtable, kvm_regs, kvm_segment};
use kvm_ioctls::VcpuFd;

use super::super::refused;
use crate::{DescriptorTable, GeneralRegisters, HypervisorError, Segment, SystemRegisters};

/// Reads the general registers of a vCPU.
pub(in crate::kvm) fn general_registers(
    vcpu: &VcpuFd,
) -> Result<GeneralRegisters, HypervisorError> {
    let registers = vcpu
        .get_regs()
        .map_err(refused("read the general registers"))?;
    Ok(GeneralRegisters {
        rax: registers.rax,
        rbx: registers.rbx,
        rcx: registers.rcx,
        rdx: registers.rdx,
        rsi: registers.rsi,
        rdi: registers.rdi,
        rsp: registers.rsp,
        rbp: registers.rbp,
        r8: registers.r8,
        r9: registers.r9,
        r10: registers.r10,
        r11: registers.r11,
        r12: registers.r12,
        r13: registers.r13,
        r14: registers.r14,
        r15: registers.r15,
        rip: registers.rip,
        rflags: registers.rflags,
    })
}

/// Writes the general registers of a vCPU.
pub(in crate::kvm) fn set_general_registers(
    vcpu: &VcpuFd,
    registers: &GeneralRegisters,
) -> Result<(), HypervisorError> {
    vcpu.set_regs(&kvm_regs {
        rax: registers.rax,
        rbx: registers.rbx,
        rcx: registers.rcx,
        rdx: registers.rdx,
        rsi: registers.rsi,
        rdi: registers.rdi,
        rsp: registers.rsp,
        rbp: registers.rbp,
        r8: registers.r8,
        r9: registers.r9,
        r10: registers.r10,
        r11: registers.r11,
        r12: registers.r12,
        r13: registers.r13,
        r14: registers.r14,
        r15: registers.r15,
        rip: registers.rip,
        rflags: registers.rflags,
    })
    .map_err(refused("write the general registers"))
}

/// Reads the segment and control registers of a vCPU.
pub(in crate::kvm) fn system_registers(vcpu: &VcpuFd) -> Result<SystemRegisters, HypervisorError> {
    let registers = vcpu
        .get_sregs()
        .map_err(refused("read the system registers"))?;
    Ok(SystemRegisters {
        cs: segment(&registers.cs),
        ds: segment(&registers.ds),
        es: segment(&registers.es),
        fs: segment(&registers.fs),
        gs: segment(&registers.gs),
        ss: segment(&registers.ss),
        tr: segment(&registers.tr),
        ldt: segment(&registers.ldt),
        gdt: descriptor_table(registers.gdt),
        idt: descriptor_table(registers.idt),
        cr0: registers.cr0,
        cr2: registers.cr2,
        cr3: registers.cr3,
        cr4: registers.cr4,
        cr8: registers.cr8,
        efer: registers.efer,
        apic_base: registers.apic_base,
    })
}

/// Writes the segment and control registers of a vCPU.
pub(in crate::kvm) fn set_system_registers(
    vcpu: &VcpuFd,
    registers: &SystemRegisters,
) -> Result<(), HypervisorError> {
    // The structure of KVM also contains the pending interrupts. Read it first, so that they do not
    // change.
    let mut kvm = vcpu
        .get_sregs()
        .map_err(refused("read the system registers"))?;
    kvm.cs = kvm_segment_from(registers.cs);
    kvm.ds = kvm_segment_from(registers.ds);
    kvm.es = kvm_segment_from(registers.es);
    kvm.fs = kvm_segment_from(registers.fs);
    kvm.gs = kvm_segment_from(registers.gs);
    kvm.ss = kvm_segment_from(registers.ss);
    kvm.tr = kvm_segment_from(registers.tr);
    kvm.ldt = kvm_segment_from(registers.ldt);
    kvm.gdt = kvm_table_from(registers.gdt);
    kvm.idt = kvm_table_from(registers.idt);
    kvm.cr0 = registers.cr0;
    kvm.cr2 = registers.cr2;
    kvm.cr3 = registers.cr3;
    kvm.cr4 = registers.cr4;
    kvm.cr8 = registers.cr8;
    kvm.efer = registers.efer;
    kvm.apic_base = registers.apic_base;
    vcpu.set_sregs(&kvm)
        .map_err(refused("write the system registers"))
}

/// Converts a segment from the structure of KVM, which has a field per attribute.
fn segment(kvm: &kvm_segment) -> Segment {
    let attributes = u16::from(kvm.type_ & 0xf)
        | u16::from(kvm.s & 1) << 4
        | u16::from(kvm.dpl & 3) << 5
        | u16::from(kvm.present & 1) << 7
        | u16::from(kvm.avl & 1) << 8
        | u16::from(kvm.l & 1) << 9
        | u16::from(kvm.db & 1) << 10
        | u16::from(kvm.g & 1) << 11;
    Segment {
        base: kvm.base,
        limit: kvm.limit,
        selector: kvm.selector,
        attributes,
    }
}

/// Converts a segment to the structure of KVM.
fn kvm_segment_from(segment: Segment) -> kvm_segment {
    let [low, high] = segment.attributes.to_le_bytes();
    let present = low >> 7;
    kvm_segment {
        base: segment.base,
        limit: segment.limit,
        selector: segment.selector,
        type_: low & 0xf,
        s: low >> 4 & 1,
        dpl: low >> 5 & 3,
        present,
        avl: high & 1,
        l: high >> 1 & 1,
        db: high >> 2 & 1,
        g: high >> 3 & 1,
        unusable: present ^ 1,
        padding: 0,
    }
}

/// Converts a descriptor table from the structure of KVM.
fn descriptor_table(kvm: kvm_dtable) -> DescriptorTable {
    DescriptorTable {
        base: kvm.base,
        limit: kvm.limit,
    }
}

/// Converts a descriptor table to the structure of KVM.
fn kvm_table_from(table: DescriptorTable) -> kvm_dtable {
    kvm_dtable {
        base: table.base,
        limit: table.limit,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_match_the_layout_of_a_descriptor() {
        // A 64-bit code segment: present, execute and read, accessed.
        let code = kvm_segment_from(Segment {
            attributes: 0xa9b,
            ..Default::default()
        });
        assert_eq!((code.type_, code.s, code.dpl, code.present), (0xb, 1, 0, 1));
        assert_eq!((code.avl, code.l, code.db, code.g), (0, 1, 0, 1));
        assert_eq!(code.unusable, 0);
        assert_eq!(kvm_segment_from(Segment::default()).unusable, 1);
    }

    #[test]
    fn attribute_conversions_are_lossless() {
        for attributes in 0..0x1000 {
            let original = Segment {
                base: 1,
                limit: 2,
                selector: 3,
                attributes,
            };
            assert_eq!(segment(&kvm_segment_from(original)), original);
        }
    }
}
