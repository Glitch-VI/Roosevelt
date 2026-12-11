//! Where the memory lives: card memory, system memory, or the disk.
//!
//! The substitutes need room the card may not have: a BVH for software ray
//! tracing, vertex buffers for the mesh pass, a copy of every pipeline. System
//! memory is the right place for most of it, because most of it is not needed
//! every frame.
//!
//! The rule is bandwidth, not size. The card reads its own memory at
//! [`VRAM_GB_S`] and system memory at [`PCIE_GB_S`] over the bus. So:
//!
//! - **The working set of a frame stays in card memory.** Geometry, render
//!   targets, the vertex buffers a mesh pass writes: reading them over the bus
//!   would cost about ten times more.
//! - **Everything used once, or rarely, goes to system memory**: pipeline
//!   blobs, BVH nodes of distant objects, texture levels the camera never
//!   reaches, staging buffers.
//!
//! A machine with 32 GB of system memory can therefore run a card with 8 GB,
//! but it cannot make the card faster. This module moves things; it adds no
//! throughput.

/// Rough read bandwidth of the card's own memory, in GB/s (RX 580: about 224).
/// The layer asks the adapter for the real value; this is the fallback.
pub const VRAM_GB_S: f32 = 224.0;

/// Rough read bandwidth of system memory over the bus, in GB/s (PCIe 3.0 x16
/// measured, not the theoretical number).
pub const PCIE_GB_S: f32 = 12.0;

/// A resource the manager can move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Managed {
    pub resource: u64,
    pub bytes: u64,
    /// How often a frame touches it. Decides the tier.
    pub heat: Heat,
}

/// How often the GPU touches a resource, as the layer can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Heat {
    /// Read once when loaded: a texture level, a blob.
    Once,
    /// Read by some frames, not all: distant geometry, pre-built levels.
    Sometimes,
    /// Read by every frame: the frame's working set.
    EveryFrame,
}

/// Where a resource is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The card's own memory.
    Vram,
    /// System memory, reachable by the GPU over the bus.
    Ram,
    /// The disk, through the cache.
    Disk,
}

/// What the budgets are and what they hold.
#[derive(Debug)]
pub struct Residency {
    /// Card memory the layer may use. Less than the card has: the driver and
    /// the title's own allocations need room.
    pub vram_budget: u64,
    /// System memory the layer may use for copies it can drop.
    pub ram_budget: u64,
    /// What is where.
    pub placed: Vec<(u64, Tier)>,
}

impl Default for Residency {
    fn default() -> Self {
        Self {
            vram_budget: 6 * 1024 * 1024 * 1024,
            ram_budget: 24 * 1024 * 1024 * 1024,
            placed: Vec::new(),
        }
    }
}

impl Residency {
    /// The tier a resource should live in.
    ///
    /// [`Heat::EveryFrame`] never goes to system memory, even when card memory
    /// is full: the frame would then be read across the bus every frame, which
    /// costs more than the substitute saves.
    pub fn tier_for(&self, resource: &Managed) -> Tier {
        match resource.heat {
            Heat::EveryFrame => Tier::Vram,
            Heat::Sometimes | Heat::Once => {
                if self.ram_budget > resource.bytes {
                    Tier::Ram
                } else {
                    Tier::Disk
                }
            }
        }
    }

    /// Moves resources until card memory is inside its budget.
    ///
    /// Order: coldest first. A resource that is in use this frame must not be
    /// moved, whatever its heat says; the caller marks those.
    pub fn rebalance(&mut self, _candidates: &[Managed], _in_use: &[u64]) {
        todo!("move the coldest candidates out of card memory until `vram_budget` holds, skipping `in_use`")
    }

    /// The copy itself: a `CopyBufferRegion` on the copy queue, with a barrier
    /// on each side. Called by the mover thread, never from the recording
    /// thread.
    pub fn move_to(&mut self, _resource: u64, _tier: Tier) {
        todo!("stage on the copy queue, barrier, record the new tier")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn managed(bytes: u64, heat: Heat) -> Managed {
        Managed { resource: 1, bytes, heat }
    }

    #[test]
    fn the_frames_working_set_never_leaves_card_memory() {
        let residency = Residency::default();
        assert_eq!(residency.tier_for(&managed(1 << 30, Heat::EveryFrame)), Tier::Vram);
    }

    #[test]
    fn what_is_read_once_goes_to_system_memory() {
        let residency = Residency::default();
        assert_eq!(residency.tier_for(&managed(1 << 30, Heat::Once)), Tier::Ram);
    }

    #[test]
    fn a_tight_system_memory_budget_sends_it_to_the_disk_instead() {
        let residency = Residency { ram_budget: 1024, ..Residency::default() };
        assert_eq!(residency.tier_for(&managed(1 << 30, Heat::Once)), Tier::Disk);
    }
}
