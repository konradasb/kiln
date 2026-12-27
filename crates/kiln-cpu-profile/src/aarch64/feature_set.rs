//! Sets of aarch64 features, and their conversion from and to the values of registers.

use std::fmt::{self, Display, Formatter};

use super::ArmIdRegister;
use super::feature_table::{ArmFeature, FEATURES};

/// The mask of a field.
const FIELD: u64 = 0xf;

/// The number of bits of a field.
const FIELD_BITS: usize = 4;

/// A set of named aarch64 features. Bit `n` represents the feature `n` of the table.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArmFeatureSet(u128);

/// The treatment of features that are newer than this version of Kiln, and have no name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnnamedFeatures {
    /// The guest gets the unnamed features of the host.
    Visible,
    /// The guest does not get them.
    Hidden,
}

impl ArmFeatureSet {
    /// Returns the features in these registers.
    #[must_use]
    pub fn read(value: impl Fn(ArmIdRegister) -> u64) -> Self {
        Self::select(|feature| field(value(feature.register), feature.shift) >= feature.least)
    }

    /// Returns the features with these names. Unknown names are ignored.
    #[must_use]
    pub fn named<'names>(names: impl IntoIterator<Item = &'names str>) -> Self {
        let sets = names.into_iter().filter_map(Self::of_name);
        sets.fold(Self::default(), Self::union)
    }

    /// Returns the set of the feature with this name, if Kiln knows the name.
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        let set = Self::select(|feature| feature.name == name);
        (!set.is_empty()).then_some(set)
    }

    /// Returns the names of all known features.
    pub fn all_names() -> impl Iterator<Item = &'static str> {
        FEATURES.iter().map(|feature| feature.name)
    }

    /// Returns the names of the features in the set.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.features().map(|feature| feature.name)
    }

    /// Returns whether the set is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }

    /// Returns the features of both sets.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns the features that are in both sets.
    #[must_use]
    pub fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Returns the features that are not in `other`.
    #[must_use]
    pub fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns this set, and the features that include one of its features: the higher values of
    /// the same field.
    pub(super) fn with_dependents(self) -> Self {
        Self::select(|feature| {
            let mut own = self.features().filter(|own| own.is_in_field_of(feature));
            own.any(|own| own.least <= feature.least)
        })
    }

    /// Returns a feature of the set, and another feature that it includes but that the set lacks.
    pub(crate) fn first_unmet(self) -> Option<(&'static str, &'static str)> {
        let absent = Self::select(|_| true).without(self);
        self.features().find_map(|feature| {
            let mut absent = absent.features().filter(|one| one.is_in_field_of(feature));
            let needed = absent.find(|one| one.least < feature.least)?;
            Some((feature.name, needed.name))
        })
    }

    /// Returns the value of a register with only the features of this set. `value` is the value on
    /// the host. Fixed fields do not change.
    #[must_use]
    pub fn limit(self, register: ArmIdRegister, value: u64, unnamed: UnnamedFeatures) -> u64 {
        let mut limited = value;
        for shift in feature_fields(register) {
            let offered = field(value, shift);
            let mut named = FEATURES
                .iter()
                .filter(|one| one.register == register && one.shift == shift)
                .filter(|one| one.least <= offered);
            let is_complete = named
                .clone()
                .all(|one| self.names().any(|name| name == one.name));
            if is_complete && unnamed == UnnamedFeatures::Visible {
                continue;
            }
            let highest = named.rfind(|one| self.names().any(|name| name == one.name));
            limited &= !(FIELD << shift);
            limited |= highest.map_or(0, |one| one.least) << shift;
        }
        limited
    }

    /// Returns the features that satisfy the predicate.
    fn select(is_wanted: impl Fn(&ArmFeature) -> bool) -> Self {
        let bits = FEATURES.iter().enumerate();
        let bits = bits.filter(|(_, feature)| is_wanted(feature));
        Self(bits.fold(0, |set, (position, _)| set | 1 << position))
    }

    /// Returns the table entries of the features in the set.
    fn features(self) -> impl Iterator<Item = &'static ArmFeature> {
        let entries = FEATURES.iter().enumerate();
        let entries = entries.filter(move |(position, _)| self.0 & 1 << position != 0);
        entries.map(|(_, feature)| feature)
    }
}

impl ArmFeature {
    /// Returns whether both features are values of the same field.
    fn is_in_field_of(&self, other: &Self) -> bool {
        self.register == other.register && self.shift == other.shift
    }
}

/// Lists the features by name.
impl Display for ArmFeatureSet {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for (position, name) in self.names().enumerate() {
            if position > 0 {
                formatter.write_str(", ")?;
            }
            formatter.write_str(name)?;
        }
        Ok(())
    }
}

/// Returns the field of a register at this position.
fn field(value: u64, shift: u32) -> u64 {
    value >> shift & FIELD
}

/// Returns the positions of the fields of a register that a profile can change.
fn feature_fields(register: ArmIdRegister) -> impl Iterator<Item = u32> {
    let fixed = register.fixed_fields();
    let fields = (0..u64::BITS).step_by(FIELD_BITS);
    fields.filter(move |shift| !fixed.contains(shift))
}
