//! The description of the registers for the debugger, which is XML.

use std::fmt::Write;

use crate::Architecture;

/// Returns the document `target.xml` for an architecture.
pub(crate) fn target_description(architecture: Architecture) -> String {
    let name = match architecture {
        Architecture::X86_64 => "i386:x86-64",
        Architecture::Aarch64 => "aarch64",
    };
    let mut document = format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE target SYSTEM \"gdb-target.dtd\">\n\
         <target version=\"1.0\">\n<architecture>{name}</architecture>\n"
    );
    // A write to a string cannot fail.
    for feature in architecture.features() {
        let _ = writeln!(
            document,
            "<feature name=\"{}\">{}",
            feature.name, feature.types
        );
        for register in feature.registers {
            let bits = register.size.saturating_mul(8);
            let _ = writeln!(
                document,
                "<reg name=\"{}\" bitsize=\"{bits}\" type=\"{}\"/>",
                register.name, register.kind
            );
        }
        document.push_str("</feature>\n");
    }
    document.push_str("</target>\n");
    document
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_register_is_described() {
        let document = target_description(Architecture::X86_64);
        assert_eq!(document.matches("<reg ").count(), 82);
        assert!(document.contains("<reg name=\"rip\" bitsize=\"64\" type=\"code_ptr\"/>"));
        assert!(document.contains("<reg name=\"st0\" bitsize=\"80\" type=\"i387_ext\"/>"));
        assert!(document.ends_with("</feature>\n</target>\n"));
        let document = target_description(Architecture::Aarch64);
        assert_eq!(document.matches("<reg ").count(), 80);
        assert!(document.contains("<architecture>aarch64</architecture>"));
    }
}
