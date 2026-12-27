//! A device tree in memory: nodes with properties and child nodes.
//!
//! The nodes are values, so a node cannot remain open, and properties cannot follow child nodes. The
//! flattened format prohibits both.

/// A node of the device tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Node {
    /// The name, with the address of the device after `@`.
    pub(crate) name: String,
    /// The properties.
    pub(crate) properties: Vec<Property>,
    /// The child nodes.
    pub(crate) children: Vec<Node>,
}

/// A property of a node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Property {
    /// The name.
    pub(crate) name: String,
    /// The value, in big-endian byte order.
    pub(crate) value: Vec<u8>,
}

impl Node {
    /// Returns an empty node.
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            properties: Vec::new(),
            children: Vec::new(),
        }
    }

    /// Returns an empty node for a device at an address.
    pub(crate) fn at(name: &str, address: u64) -> Self {
        Self::new(format!("{name}@{address:x}"))
    }

    /// Adds a child node.
    pub(crate) fn child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }

    /// Adds a property with this value.
    pub(crate) fn bytes(mut self, name: &str, value: Vec<u8>) -> Self {
        self.properties.push(Property {
            name: name.to_owned(),
            value,
        });
        self
    }

    /// Adds a property without a value. Its presence is the information.
    pub(crate) fn flag(self, name: &str) -> Self {
        self.bytes(name, Vec::new())
    }

    /// Adds a property with 32-bit numbers, which are called cells.
    pub(crate) fn cells(self, name: &str, cells: &[u32]) -> Self {
        let value = cells.iter().flat_map(|cell| cell.to_be_bytes()).collect();
        self.bytes(name, value)
    }

    /// Adds a property with 64-bit numbers. Each number consists of two cells.
    pub(crate) fn numbers(self, name: &str, numbers: &[u64]) -> Self {
        let bytes = numbers.iter().flat_map(|number| number.to_be_bytes());
        self.bytes(name, bytes.collect())
    }

    /// Adds a property with a list of strings.
    pub(crate) fn texts(self, name: &str, texts: &[&str]) -> Self {
        let bytes = texts.iter().flat_map(|text| text.bytes().chain([0]));
        self.bytes(name, bytes.collect())
    }

    /// Adds a property with a string.
    pub(crate) fn text(self, name: &str, text: &str) -> Self {
        self.texts(name, &[text])
    }
}
