//! Enhanced barriers, written as legacy barriers.
//!
//! D3D12 has two ways to say "the GPU must wait before it touches this
//! resource". The old one names the state before and the state after
//! (`ResourceBarrier`). The new one names only what the GPU does before and
//! after (`ID3D12GraphicsCommandList7::Barrier`), and lets a texture be made in
//! a layout (`InitialLayout`).
//!
//! The new form carries more information: a layout is not the same thing as a
//! resource state, and the *current* layout of a resource is not written down
//! anywhere the layer can read. It follows that the translation cannot be a
//! lookup table alone: the layer has to remember, per resource, where it left
//! it. That memory is [`Tracker`].
//!
//! A GLOBAL barrier changes no layout. The legacy API has no such barrier, and
//! none is needed: dropping it is correct.

use std::collections::HashMap;

/// A texture layout of the new API, as far as this layer can tell them apart.
///
/// The real enum has more values (`D3D12_BARRIER_LAYOUT`). These are the ones a
/// transition needs to be told apart: everything else can be COMMON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Undefined,
    Common,
    CopySource,
    CopyDest,
    ShaderResource,
    RenderTarget,
    DepthWrite,
    Present,
}

/// A resource state of the old API (`D3D12_RESOURCE_STATES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Common,
    CopySource,
    CopyDest,
    ShaderResource,
    RenderTarget,
    DepthWrite,
    Present,
}

/// One texture barrier of the new API, with the fields a transition needs.
#[derive(Debug, Clone, Copy)]
pub struct TextureBarrier {
    /// The resource, as the layer indexes it.
    pub resource: u64,
    pub subresource: u32,
    pub before: Layout,
    pub after: Layout,
}

/// One barrier group of the new API.
#[derive(Debug, Clone, Default)]
pub struct BarrierGroup {
    pub textures: Vec<TextureBarrier>,
    /// The group's kind. A GLOBAL group has no resources and changes no
    /// layout, so it produces no legacy barrier.
    pub global: bool,
}

/// One legacy barrier, ready to be pushed into a `Vec<D3D12_RESOURCE_BARRIER>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyResourceBarrier {
    pub resource: u64,
    pub subresource: u32,
    pub before: State,
    pub after: State,
}

/// The layout each resource was last left in.
///
/// Without this, a "before" state cannot be produced: the title names only the
/// access pairs, and the driver does not hand the layout back.
#[derive(Debug, Default)]
pub struct Tracker {
    layouts: HashMap<(u64, u32), Layout>,
}

impl Tracker {
    /// The layout a transition starts from. A resource the tracker has not seen
    /// starts in [`Layout::Undefined`], which every transition may leave.
    pub fn before(&self, resource: u64, subresource: u32) -> Layout {
        self.layouts
            .get(&(resource, subresource))
            .copied()
            .unwrap_or(Layout::Undefined)
    }

    /// Records where a transition left the resource.
    pub fn set(&mut self, resource: u64, subresource: u32, layout: Layout) {
        self.layouts.insert((resource, subresource), layout);
    }

    /// Everything waiting for the first use of a resource: called when the
    /// layer releases it, so the map does not grow for the whole session.
    pub fn forget(&mut self, resource: u64) {
        self.layouts.retain(|(r, _), _| *r != resource);
    }

    /// The legacy barriers that do what these groups ask.
    ///
    /// A barrier whose before and after are the same state is dropped: the old
    /// API rejects a transition to the state the resource is already in, and
    /// the new API allows it (it is a no-op there).
    pub fn translate(&mut self, _groups: &[BarrierGroup]) -> Vec<LegacyResourceBarrier> {
        todo!("one LegacyResourceBarrier per texture whose state changes; GLOBAL groups produce nothing")
    }
}

/// The old-API state a layout means.
///
/// `RenderTarget` covers the depth write states too, in the old API; the
/// subresource a depth texture has makes the difference, and the layer knows it
/// from the resource, not from the layout.
pub fn state_of(layout: Layout) -> State {
    match layout {
        Layout::Undefined | Layout::Common => State::Common,
        Layout::CopySource => State::CopySource,
        Layout::CopyDest => State::CopyDest,
        Layout::ShaderResource => State::ShaderResource,
        Layout::RenderTarget => State::RenderTarget,
        Layout::DepthWrite => State::DepthWrite,
        Layout::Present => State::Present,
    }
}

/// A texture the title made in a layout (`CreateCommittedResource3`), as the
/// old API makes it: created in a state, then left in the layout it wants.
///
/// The old API cannot create a texture directly in a layout, so the layer
/// creates it in [`State::Common`] and records one transition before its first
/// use. That transition is why [`Tracker`] must know the resource before the
/// first command list touches it.
pub fn created_in(resource: u64, subresource: u32, wanted: Layout) -> (Layout, Option<LegacyResourceBarrier>) {
    if wanted == Layout::Common || wanted == Layout::Undefined {
        return (wanted, None);
    }
    (
        wanted,
        Some(LegacyResourceBarrier {
            resource,
            subresource,
            before: State::Common,
            after: state_of(wanted),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unseen_texture_starts_undefined() {
        let tracker = Tracker::default();
        assert_eq!(tracker.before(7, 0), Layout::Undefined);
    }

    #[test]
    fn the_tracker_remembers_where_a_transition_left_it() {
        let mut tracker = Tracker::default();
        tracker.set(7, 0, Layout::ShaderResource);
        assert_eq!(tracker.before(7, 0), Layout::ShaderResource);
        tracker.forget(7);
        assert_eq!(tracker.before(7, 0), Layout::Undefined);
    }

    #[test]
    fn a_texture_made_in_common_needs_no_transition() {
        assert_eq!(created_in(1, 0, Layout::Common), (Layout::Common, None));
    }

    #[test]
    fn a_texture_made_in_a_layout_is_created_common_and_transitioned_once() {
        let (layout, barrier) = created_in(1, 0, Layout::RenderTarget);
        assert_eq!(layout, Layout::RenderTarget);
        assert_eq!(
            barrier,
            Some(LegacyResourceBarrier {
                resource: 1,
                subresource: 0,
                before: State::Common,
                after: State::RenderTarget
            })
        );
    }
}
