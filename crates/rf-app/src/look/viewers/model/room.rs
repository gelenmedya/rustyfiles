//! The memory that reading one model may take.
//!
//! A few hundred kilobytes, packed or repeated, can become gigabytes, and a program that asks for more than there is ends at once. So
//! the limit is for the whole file and not for each list in it: whatever a reader makes that can be long, it takes from here first.
use super::mesh::TooLarge;
use anyhow::Result;

/// All lists of one model together, besides the file itself and its triangles, which have limits of their own.
const ALL: usize = 1 << 30;

/// What is left. A reader that throws its lists away puts back the copy it made before.
#[derive(Clone, Copy)]
pub struct Room(usize);

/// What one of many entries takes in a table or a list. (These double when they are full, and then the old one is still there.)
pub const fn entry<T>() -> usize { (size_of::<T>()+1)*7/2 }

impl Default for Room {
    fn default() -> Self { Self(ALL) }
}

impl Room {
    pub fn of(bytes: usize) -> Self { Self(bytes) }

    pub fn take(&mut self, bytes: usize) -> Result<()> {
        self.0 = self.0.checked_sub(bytes).ok_or(TooLarge)?;
        Ok(())
    }

    /// Puts back what was taken between two moments; what was taken since then stays taken.
    pub fn back(&mut self, before: Room, after: Room) { self.0 += before.0-after.0; }

    /// An empty list with a place for `n` values.
    pub fn list<T>(&mut self, n: usize) -> Result<Vec<T>> {
        self.take(n.checked_mul(size_of::<T>()).ok_or(TooLarge)?)?;
        let mut list = Vec::new();
        list.try_reserve_exact(n).map_err(|_| TooLarge)?;
        Ok(list)
    }
}
