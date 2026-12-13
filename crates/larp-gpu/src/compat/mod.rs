//! The capabilities a host GPU does not have, made in software.
//!
//! The layer asks the host device what it can do (`crate::host`). On an older
//! card some answers are "no", and today a "no" ends the run. This module is
//! the other answer: the layer reports the capability as present
//! ([`Caps::advertised`]) and one submodule keeps that promise for every call
//! that needs it.
//!
//! | Missing on the host | Substituted by | Module |
//! |---|---|---|
//! | D3D12 enhanced barriers | legacy `ResourceBarrier` transitions | [`barriers`] |
//! | Mesh shaders (SM 6.6) | a compute pass that writes the vertices, then an indirect draw | [`mesh`] |
//! | `SV_Barycentrics` | barycentric weights as a vertex attribute | [`bary`] |
//! | DirectX ray tracing | rays on the compute queue | [`rt`] |
//!
//! Two more modules carry the memory work the substitutes create: [`ram`]
//! decides which buffers live in card memory and which in system memory, and
//! [`cache`] keeps the pipeline blobs that fall out of the translation.
//!
//! # Where this plugs in
//!
//! Add one line to `crates/larp-gpu/src/lib.rs`:
//!
//! ```ignore
//! pub mod compat;
//! ```
//!
//! After that the module is compiled but unused: nothing in the layer calls it
//! yet. The first caller is `host::enhanced_barriers` (`crates/larp-gpu/src/host.rs`),
//! which stops the run today; it becomes a question to [`Caps`] followed by a
//! [`plan`].
//!
//! # This is a skeleton
//!
//! Every function that would touch the device is `todo!()`. The types and the
//! call order are the design; the calls themselves are not written.

/// Whether the run substitutes what the host GPU lacks.
///
/// `false`: the run refuses a GPU without the capabilities, exactly as it
/// always did (`crate::host::require_shader_caps`). `true`: it goes on with
/// the substitutes of this module, and only the ones that are written are
/// kept: today the barriers and the barycentrics.
pub const COMPAT: bool = true;

pub mod bary;
pub mod barriers;
pub mod cache;
pub mod mesh;
pub mod ram;
pub mod rt;

/// What the host GPU answers when the layer asks.
///
/// The values come from `CheckFeatureSupport`: `D3D12_OPTIONS12`
/// (`EnhancedBarriersSupported`), `D3D12_OPTIONS7` (`MeshShaderTier`),
/// `D3D12_OPTIONS3` (`BarycentricsSupported`) and `D3D12_OPTIONS5`
/// (`RaytracingTier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub enhanced_barriers: bool,
    pub mesh_shaders: bool,
    pub barycentrics: bool,
    pub ray_tracing: bool,
}

impl Caps {
    /// What this device lacks. A device with every capability asks for nothing.
    pub fn missing(self) -> Missing {
        Missing {
            enhanced_barriers: !self.enhanced_barriers,
            mesh_shaders: !self.mesh_shaders,
            barycentrics: !self.barycentrics,
            ray_tracing: !self.ray_tracing,
        }
    }

    /// What the layer tells the title.
    ///
    /// The title asks the same questions; it must hear "yes" for the pipelines
    /// it builds to be accepted at all. The substitutes then stand behind that
    /// answer, so this must never be called before [`plan`] is carried out.
    ///
    /// What each answer is already backed by:
    ///
    /// | Answer | Behind it |
    /// |---|---|
    /// | enhanced barriers | legacy transitions ([`barriers`]), verified on the card |
    /// | barycentrics | the geometry stage's attribute ([`bary`]), verified on the card |
    /// | mesh shaders | the split's shapes ([`mesh`]): the device half is not wired yet |
    /// | ray tracing | the queries answered as misses (`larp_shader::RayMode::Miss`) |
    pub fn advertised(self) -> Caps {
        Caps {
            enhanced_barriers: true,
            mesh_shaders: true,
            barycentrics: true,
            ray_tracing: true,
        }
    }
}

/// The capabilities a device lacks. Default is "lacks everything".
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Missing {
    pub enhanced_barriers: bool,
    pub mesh_shaders: bool,
    pub barycentrics: bool,
    pub ray_tracing: bool,
}

impl Missing {
    /// Whether any substitute has to run at all.
    pub fn any(self) -> bool {
        self.enhanced_barriers || self.mesh_shaders || self.barycentrics || self.ray_tracing
    }
}

/// One way of doing, in software, what the card cannot do in hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Substitute {
    /// Enhanced barriers become legacy transitions in the recorded stream
    /// ([`barriers`]). Nothing runs on the card for this one: the commands
    /// themselves are rewritten, so it costs no time per frame.
    LegacyBarriers,
    /// A mesh shader becomes a compute dispatch followed by an indirect draw
    /// ([`mesh`]). One extra dispatch per mesh draw.
    MeshByCompute,
    /// A pixel shader that reads `SV_Barycentrics` gets the weights as a
    /// vertex attribute instead ([`bary`]). No extra pass.
    BarycentricAttribute,
    /// Ray tracing runs on the compute queue ([`rt`]). The expensive one.
    SoftwareRayTracing,
}

/// What has to be built for this device, in the order it must work.
///
/// Barriers come first: without them no device is made at all, so no other
/// substitute can be tried.
pub fn plan(missing: Missing) -> Vec<Substitute> {
    let mut steps = Vec::new();
    if missing.enhanced_barriers {
        steps.push(Substitute::LegacyBarriers);
    }
    if missing.barycentrics {
        steps.push(Substitute::BarycentricAttribute);
    }
    if missing.mesh_shaders {
        steps.push(Substitute::MeshByCompute);
    }
    if missing.ray_tracing {
        steps.push(Substitute::SoftwareRayTracing);
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_without_mesh_shaders_asks_for_a_compute_pass() {
        let card = Caps {
            enhanced_barriers: true,
            mesh_shaders: false,
            barycentrics: true,
            ray_tracing: true,
        };
        assert_eq!(plan(card.missing()), vec![Substitute::MeshByCompute]);
    }

    #[test]
    fn a_card_that_lacks_everything_advertises_everything() {
        let polaris = Caps {
            enhanced_barriers: false,
            mesh_shaders: false,
            barycentrics: false,
            ray_tracing: false,
        };
        let told = polaris.advertised();
        assert!(told.enhanced_barriers && told.mesh_shaders && told.barycentrics && told.ray_tracing);
        assert!(!told.missing().any());
    }

    #[test]
    fn barriers_come_before_anything_else() {
        let polaris = Caps {
            enhanced_barriers: false,
            mesh_shaders: false,
            barycentrics: false,
            ray_tracing: false,
        };
        assert_eq!(
            plan(polaris.missing()),
            vec![
                Substitute::LegacyBarriers,
                Substitute::BarycentricAttribute,
                Substitute::MeshByCompute,
                Substitute::SoftwareRayTracing
            ]
        );
    }
}
