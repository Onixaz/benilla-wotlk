//! The query's stamp (`0xce04c4`): each doodad and game object answers a facet query once, however
//! many chunks and groups list it. The client stamps the def (`def+0x2c`) with the query's number;
//! this keeps the defs met by their address.

/// The defs one facet query has met.
#[derive(Debug, Default)]
pub struct Visited(Vec<usize>);

impl Visited {
    /// Whether the def at `p` is stamped already.
    pub fn has<T>(&self, p: *const T) -> bool {
        self.0.contains(&(p as usize))
    }

    /// Stamps the def at `p`.
    pub fn stamp<T>(&mut self, p: *const T) {
        self.0.push(p as usize);
    }
}
