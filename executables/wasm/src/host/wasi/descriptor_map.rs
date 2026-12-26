use alloc::{boxed::Box, vec::Vec};

/// Values by descriptor number, in one sorted vector.
///
/// A guest has at most `MAXIMUM_OPEN_DESCRIPTORS` descriptors, which bounds the
/// move of the later entries. The code is smaller than one tree for each type
/// of value (xila-project/applications#397). Each value has its own block: a
/// descriptor has more than 100 bytes, and the free places of a vector of
/// descriptors would use more memory than the tree.
pub struct DescriptorMap<T>(Vec<(u32, Box<T>)>);

// A derived implementation would need `T: Default`.
impl<T> Default for DescriptorMap<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> DescriptorMap<T> {
    fn position(&self, number: &u32) -> Result<usize, usize> {
        self.0.binary_search_by_key(number, |(number, _)| *number)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn contains_key(&self, number: &u32) -> bool {
        self.position(number).is_ok()
    }

    pub(crate) fn get(&self, number: &u32) -> Option<&T> {
        let position = self.position(number).ok()?;
        self.0.get(position).map(|(_, value)| &**value)
    }

    pub(crate) fn get_mut(&mut self, number: &u32) -> Option<&mut T> {
        let position = self.position(number).ok()?;
        self.0.get_mut(position).map(|(_, value)| &mut **value)
    }

    /// Returns the value that `value` replaces.
    pub(crate) fn insert(&mut self, number: u32, value: T) -> Option<T> {
        match self.position(&number) {
            Ok(position) => Some(core::mem::replace(&mut *self.0[position].1, value)),
            Err(position) => {
                self.0.insert(position, (number, Box::new(value)));
                None
            }
        }
    }

    pub(crate) fn remove(&mut self, number: &u32) -> Option<T> {
        let position = self.position(number).ok()?;
        Some(*self.0.remove(position).1)
    }

    #[cfg(test)]
    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.0.iter_mut().map(|(_, value)| &mut **value)
    }
}

#[cfg(test)]
mod tests {
    use super::DescriptorMap;

    #[test]
    fn a_value_keeps_its_number_when_other_numbers_come_and_go() {
        let mut map = DescriptorMap::default();
        for number in [3, 0, u32::MAX, 1] {
            assert_eq!(map.insert(number, number.wrapping_mul(2)), None);
        }
        assert_eq!(map.len(), 4);
        assert_eq!(map.insert(1, 7), Some(2));
        assert_eq!(map.remove(&0), Some(0));
        assert_eq!(map.remove(&0), None);
        assert!(!map.contains_key(&0));
        assert_eq!(map.get(&1), Some(&7));
        assert_eq!(map.get(&2), None);
        *map.get_mut(&3).unwrap() += 1;
        assert_eq!(map.get(&3), Some(&7));
        assert_eq!(map.get(&u32::MAX), Some(&u32::MAX.wrapping_mul(2)));
        assert_eq!(map.values_mut().count(), 3);
    }
}
