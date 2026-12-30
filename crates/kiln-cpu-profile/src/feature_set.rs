//! Sets of CPU features.

use std::fmt::{self, Display, Formatter};

use crate::feature_table::WORDS;
use crate::feature_word::{FeatureWord, Half, Place, Register};

/// A set of CPU features. The set can contain unnamed features, which are newer than this version
/// of Kiln.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FeatureSet([u32; WORDS.len()]);

impl FeatureSet {
    /// Returns the features in these words.
    #[must_use]
    pub fn read(word: impl Fn(&Place) -> u32) -> Self {
        Self(
            WORDS
                .each_ref()
                .map(|known| word(&known.place) & !known.ignored),
        )
    }

    /// Returns each word with the features of the set.
    pub fn words(&self) -> impl Iterator<Item = (&'static FeatureWord, u32)> {
        WORDS.iter().zip(self.0)
    }

    /// Returns the features with these names. Unknown names are ignored.
    #[must_use]
    pub fn named<'names>(names: impl IntoIterator<Item = &'names str>) -> Self {
        let mut set = Self::default();
        for name in names {
            set = set | Self::of_name(name).unwrap_or_default();
        }
        set
    }

    /// Returns the set of the feature with this name, if Kiln knows the name.
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        let mut found = None;
        for (position, word) in WORDS.iter().enumerate() {
            let mut names = word.names.iter();
            if let Some((bit, _)) = names.find(|(_, known)| *known == name) {
                let mut set = Self::default();
                set.0[position] = 1 << bit;
                found = Some(set);
            }
        }
        found
    }

    /// Returns the features that report a vulnerability. All others in `IA32_ARCH_CAPABILITIES`
    /// report the absence of a vulnerability, or offer a mitigation. A guest must see these
    /// features if any host in its fleet has them.
    #[must_use]
    pub(crate) fn vulnerabilities() -> Self {
        Self::named(["rsba", "rrsba"])
    }

    /// Returns the names of all known features.
    pub fn all_names() -> impl Iterator<Item = &'static str> {
        let names = WORDS.iter().flat_map(|word| word.names);
        names.map(|(_, name)| *name)
    }

    /// Returns the names of the features, without the unnamed ones.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.bits().filter_map(|(word, bit)| word.name(bit))
    }

    /// Returns a description of each feature: its name, or the position of an unnamed one.
    pub fn descriptions(&self) -> impl Iterator<Item = String> {
        self.bits().map(|(word, bit)| match word.name(bit) {
            Some(name) => name.to_owned(),
            None => format!("bit {bit} of {}", word.place),
        })
    }

    /// Returns the unnamed features. The components of the extended state are excluded, because
    /// they follow from other features.
    #[must_use]
    pub fn unnamed(&self) -> Self {
        let named = Self::named(self.names());
        let mut set = self.without(&named);
        for (word, bits) in WORDS.iter().zip(&mut set.0) {
            if word.names.is_empty() {
                *bits = 0;
            }
        }
        set
    }

    /// Returns whether the set is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }

    /// Returns whether the set contains all features of `other`.
    #[must_use]
    pub fn contains(&self, other: &Self) -> bool {
        other.without(self).is_empty()
    }

    /// Returns the features that are not in `other`.
    #[must_use]
    pub fn without(&self, other: &Self) -> Self {
        self.combine(other, |own, other| own & !other)
    }

    /// Returns the features in the words that satisfy the predicate.
    pub(crate) fn only(&self, is_wanted: impl Fn(&Place) -> bool) -> Self {
        let mut set = *self;
        for (word, bits) in WORDS.iter().zip(&mut set.0) {
            if !is_wanted(&word.place) {
                *bits = 0;
            }
        }
        set
    }

    /// Combines each word with the same word of another set.
    fn combine(&self, other: &Self, combine: impl Fn(u32, u32) -> u32) -> Self {
        let mut set = *self;
        for (own, other) in set.0.iter_mut().zip(other.0) {
            *own = combine(*own, other);
        }
        set
    }

    /// Returns the bit of each feature, and its word.
    fn bits(&self) -> impl Iterator<Item = (&'static FeatureWord, u32)> {
        self.words().flat_map(|(word, bits)| {
            let set = (0..u32::BITS).filter(move |bit| bits & 1 << bit != 0);
            set.map(move |bit| (word, bit))
        })
    }
}

impl std::ops::BitOr for FeatureSet {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.combine(&other, |own, other| own | other)
    }
}

impl std::ops::BitAnd for FeatureSet {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        self.combine(&other, |own, other| own & other)
    }
}

/// Lists the features by name, and unnamed ones by their position.
impl Display for FeatureSet {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let descriptions: Vec<_> = self.descriptions().collect();
        formatter.write_str(&descriptions.join(", "))
    }
}

impl Display for Place {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cpuid {
                function,
                index,
                register,
            } => {
                let register = match register {
                    Register::Eax => "EAX",
                    Register::Ebx => "EBX",
                    Register::Ecx => "ECX",
                    Register::Edx => "EDX",
                };
                let index = index.unwrap_or(0);
                write!(formatter, "{register} in CPUID {function:#x}.{index}")
            }
            Self::Capabilities(Half::Low) => {
                formatter.write_str("the low half of IA32_ARCH_CAPABILITIES")
            }
            Self::Capabilities(Half::High) => {
                formatter.write_str("the high half of IA32_ARCH_CAPABILITIES")
            }
        }
    }
}
