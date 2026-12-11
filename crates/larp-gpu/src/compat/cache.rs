//! Pipeline blobs and translated shaders: kept in system memory, spilled to disk.
//!
//! Every substitute makes the layer compile more: a mesh shader becomes two
//! programs, a pixel shader without barycentrics becomes another. The results
//! are large (gigabytes over a session) and they are read once, when the
//! pipeline is made. That makes them the best possible use of system memory:
//! they are exactly the `ram::Heat::Once` case.
//!
//! Two layers, in this order: a map in system memory, then a file on disk. Card
//! memory holds none of it.

use std::collections::HashMap;

/// What a blob is keyed by: the translated program and the device that will
/// compile it. The device matters: a blob compiled for one driver is not valid
/// for another (`PR #376` keeps the native scoping).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlobKey {
    /// Hash of the translated program, as `larp-shader` computes it.
    pub program: u64,
    /// Adapter LUID and driver version, so a blob is never reused across them.
    pub adapter: u64,
    pub driver: u64,
}

/// A compiled pipeline, as the device gave it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    pub bytes: Vec<u8>,
}

/// The two layers.
#[derive(Debug, Default)]
pub struct BlobCache {
    /// System memory. Bounded by [`BlobCache::ram_budget`], oldest evicted first.
    pub ram: HashMap<BlobKey, Blob>,
    pub ram_budget: usize,
    /// The directory under the Larp cache folder.
    pub dir: Option<std::path::PathBuf>,
}

impl BlobCache {
    /// The blob, from memory, else from the disk file named after its key.
    ///
    /// A blob that fails to load is not an error: the layer compiles the
    /// program again and writes a new one.
    pub fn get(&mut self, key: &BlobKey) -> Option<Blob> {
        let _ = key;
        todo!("look in `ram`, then read `dir/<key>`; promote what was found into `ram`")
    }

    /// Stores a blob, subject to the budget.
    pub fn put(&mut self, key: BlobKey, blob: Blob) {
        let _ = (key, blob);
        todo!("insert, evict the oldest until `ram_budget` holds, write the file")
    }

    /// The file name of a key: stable across runs, and never a path the caller
    /// controls (the key is a hash, not a string from the title).
    pub fn file_name(key: &BlobKey) -> String {
        format!("{:016x}-{:016x}-{:016x}.blob", key.program, key.adapter, key.driver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_names_the_device_too() {
        let key = BlobKey { program: 1, adapter: 2, driver: 3 };
        assert_eq!(
            BlobCache::file_name(&key),
            "0000000000000001-0000000000000002-0000000000000003.blob"
        );
    }
}
