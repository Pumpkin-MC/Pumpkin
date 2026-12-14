//! A fixed-capacity list on the stack, for per-tick scratch lists that should not allocate.

/// Up to `N` `Copy` items, kept inline: no heap allocation, no allocator lock.
pub struct StackList<T: Copy, const N: usize> {
    items: [T; N],
    len: usize,
}

impl<T: Copy, const N: usize> StackList<T, N> {
    /// An empty list; `fill` only initialises the unused slots and is never read.
    #[must_use]
    pub const fn new(fill: T) -> Self {
        Self {
            items: [fill; N],
            len: 0,
        }
    }

    /// Collects `iter`. Callers size `N` from a registry the items come from, so it never
    /// overflows; in debug builds an overflow panics, in release the rest is dropped.
    #[must_use]
    pub fn collect(fill: T, iter: impl IntoIterator<Item = T>) -> Self {
        let mut list = Self::new(fill);
        for item in iter {
            list.push(item);
        }
        list
    }

    /// Appends `item`; see [`Self::collect`] for a full list.
    pub fn push(&mut self, item: T) {
        debug_assert!(self.len < N, "StackList capacity {N} exceeded");
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = item;
            self.len += 1;
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.items[..self.len]
    }
}

impl<T: Copy, const N: usize> std::ops::Deref for StackList<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

#[cfg(test)]
mod tests {
    use super::StackList;

    #[test]
    fn keeps_items_in_order_up_to_capacity() {
        let list = StackList::<u8, 3>::collect(0, [7, 8, 9]);
        assert_eq!(&*list, &[7, 8, 9]);
        let mut empty = StackList::<u8, 2>::new(0);
        assert!(empty.is_empty());
        empty.push(4);
        assert_eq!(empty.as_slice(), &[4]);
    }
}
