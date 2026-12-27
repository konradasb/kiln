//! The flattened format of a device tree (version 17 of the Devicetree Specification).
//!
//! ```text
//! header │ reserved memory (none) │ structure: nodes and properties │ strings: property names
//! ```

use kiln_units::ByteSize;

use crate::DeviceTreeError;
use crate::tree::{Node, Property};

/// The number at the start of a device tree.
const MAGIC: u32 = 0xd00d_feed;

/// The version of the format.
const VERSION: u32 = 17;

/// The oldest version whose readers can read this format.
const COMPATIBLE_VERSION: u32 = 16;

/// The size of the header, which consists of ten numbers.
const HEADER_SIZE: usize = 40;

/// The size of the list of reserved memory, which contains only its end mark.
const RESERVATIONS_SIZE: usize = 16;

/// The offset of the structure.
const STRUCTURE_OFFSET: usize = HEADER_SIZE + RESERVATIONS_SIZE;

/// The maximum size of a device tree for Linux on aarch64.
const SIZE_LIMIT: ByteSize = ByteSize::from_mib(2);

/// The marks in the structure.
mod mark {
    /// The start of a node. The name follows.
    pub(super) const NODE_START: u32 = 1;
    /// The end of a node.
    pub(super) const NODE_END: u32 = 2;
    /// A property. The length, the offset of the name, and the value follow.
    pub(super) const PROPERTY: u32 = 3;
    /// The end of the structure.
    pub(super) const END: u32 = 9;
}

/// The two variable parts of a device tree.
#[derive(Default)]
struct Encoder {
    /// The nodes and properties.
    structure: Vec<u8>,
    /// The names of the properties, each with a terminating zero.
    strings: Vec<u8>,
}

/// Returns the flattened form of a tree.
pub(crate) fn encode(root: &Node) -> Result<Vec<u8>, DeviceTreeError> {
    let mut encoder = Encoder::default();
    encoder.add_node(root);
    encoder.add_number(mark::END);
    let Encoder { structure, strings } = encoder;

    let strings_offset = STRUCTURE_OFFSET + structure.len();
    let size = strings_offset + strings.len();
    if ByteSize::from_usize(size) > SIZE_LIMIT {
        return Err(DeviceTreeError::TooLarge {
            size: ByteSize::from_usize(size),
            limit: SIZE_LIMIT,
        });
    }
    let header = [
        MAGIC,
        number(size),
        number(STRUCTURE_OFFSET),
        number(strings_offset),
        number(HEADER_SIZE),
        VERSION,
        COMPATIBLE_VERSION,
        0, // the boot processor
        number(strings.len()),
        number(structure.len()),
    ];
    let mut blob: Vec<_> = header.into_iter().flat_map(u32::to_be_bytes).collect();
    blob.extend([0; RESERVATIONS_SIZE]);
    blob.extend(structure);
    blob.extend(strings);
    Ok(blob)
}

impl Encoder {
    /// Adds a node with its properties and child nodes.
    fn add_node(&mut self, node: &Node) {
        self.add_number(mark::NODE_START);
        self.structure.extend(node.name.bytes());
        self.structure.push(0);
        self.align();
        for property in &node.properties {
            self.add_property(property);
        }
        for child in &node.children {
            self.add_node(child);
        }
        self.add_number(mark::NODE_END);
    }

    /// Adds a property.
    fn add_property(&mut self, Property { name, value }: &Property) {
        self.add_number(mark::PROPERTY);
        self.add_number(number(value.len()));
        let name = self.string_offset(name);
        self.add_number(name);
        self.structure.extend(value);
        self.align();
    }

    /// Adds a number to the structure.
    fn add_number(&mut self, number: u32) {
        self.structure.extend(number.to_be_bytes());
    }

    /// Pads the structure to a multiple of 4 bytes.
    fn align(&mut self) {
        let size = self.structure.len().next_multiple_of(4);
        self.structure.resize(size, 0);
    }

    /// Returns the offset of a property name in the strings, and adds the name if it is new.
    fn string_offset(&mut self, name: &str) -> u32 {
        let mut offset = 0;
        for string in self.strings.split_inclusive(|byte| *byte == 0) {
            if string.strip_suffix(&[0]) == Some(name.as_bytes()) {
                return number(offset);
            }
            offset += string.len();
        }
        self.strings.extend(name.bytes().chain([0]));
        number(offset)
    }
}

/// Converts a size or an offset. A value that does not fit belongs to a tree above the size limit,
/// which [`encode`] rejects.
fn number(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}
