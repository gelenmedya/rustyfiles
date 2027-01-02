//! The memory that reading one model may take.
//!
//! A few hundred kilobytes, packed or repeated, can become gigabytes, and a program that asks for more than there is ends at once. So
//! the limit is for the whole file and not for each list in it: whatever a reader makes that can be long, it takes from here first.
use anyhow::{Context, Result};

/// All lists of one model together, besides the file itself and its triangles, which have limits of their own.
const ALL: usize = 1 << 30;

/// What is left. A reader that throws its lists away puts back the copy it made before.
#[derive(Clone, Copy)]
pub struct Room(usize);

impl Default for Room {
    fn default() -> Self { Self(ALL) }
}

impl Room {
    #[cfg(test)]
    pub fn of(bytes: usize) -> Self { Self(bytes) }

    pub fn take(&mut self, bytes: usize) -> Result<()> {
        self.0 = self.0.checked_sub(bytes).context("too large")?;
        Ok(())
    }

    /// An empty list with a place for `n` values.
    pub fn list<T>(&mut self, n: usize) -> Result<Vec<T>> {
        self.take(n.checked_mul(size_of::<T>()).context("too large")?)?;
        let mut list = Vec::new();
        list.try_reserve_exact(n)?;
        Ok(list)
    }
}
