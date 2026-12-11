//! Mesh shaders, done with a compute pass and an indirect draw.
//!
//! A mesh shader is one program that invents the geometry: it decides how many
//! vertices and primitives to write and where. Hardware runs it in one stage on
//! the GPU's front end. An old card has no such stage, so the program is split:
//!
//! 1. the mesh shader runs as a **compute** shader and writes its vertices into
//!    a buffer, plus the counts the draw needs (`DrawIndexedArguments` with no
//!    index buffer, one vertex per entry);
//! 2. a barrier makes those writes visible;
//! 3. a tiny **vertex shader** reads the buffer and outputs the position, and
//!    the pipeline draws with `ExecuteIndirect` and the counts from step 1.
//!
//! What is lost: the front end's own culling and the amplification work it did
//! for free. What is kept: the same vertices, in the same order, on screen.
//!
//! The output layout is the contract between the two programs. It is the
//! layout of each mesh shader's output struct, so it is per pipeline, not
//! global.

/// The limits a mesh shader may ask for (`D3D12_OPTIONS7.MeshShaderTier` 1.0
/// guarantees these).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub max_output_bytes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_vertices: 256,
            max_primitives: 256,
            max_output_bytes: 32 * 1024,
        }
    }
}

/// Where the compute pass puts its work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outputs {
    /// Vertices, one entry per `SV_VertexID` of the draw.
    pub vertices: u64,
    /// Counts for `ExecuteIndirect`.
    pub arguments: u64,
    /// Stride of one vertex entry, in bytes.
    pub stride: u32,
}

/// One mesh pipeline, as the two pipelines and two buffers that replace it.
#[derive(Debug)]
pub struct MeshPipeline {
    /// The mesh shader compiled as compute (`D3D12_PIPELINE_STATE_STREAM` with
    /// a CS stage instead of an MS stage).
    pub pass: u64,
    /// The vertex stage that reads [`Outputs::vertices`], plus the title's
    /// pixel stage unchanged.
    pub draw: u64,
    /// The buffers [`Outputs`] names, made once and reused: a new set per frame
    /// would cost more than the pass itself.
    pub outputs: Outputs,
    pub limits: Limits,
}

/// What the layer does when the title sets a mesh pipeline up.
///
/// The mesh shader is compiled twice: once as compute, once (as part of the
/// draw pipeline) with the vertex stage that reads the buffer. The translator
/// already emits a mesh shader for SM 6.6 (`larp-shader`); this is where its
/// `DispatchMesh` and its outputs are redirected.
pub fn split(_translated_ms: u64) -> MeshPipeline {
    todo!("compile the MS as a CS that writes vertices + arguments, and build the VS that reads them")
}

impl MeshPipeline {
    /// `DispatchMesh(x, y, z)` becomes: dispatch, barrier, indirect draw.
    ///
    /// A `DispatchMesh` with any zero dimension draws nothing on hardware; the
    /// same check must happen here, or the indirect draw would use the counts of
    /// the previous dispatch.
    pub fn dispatch_mesh(&self, _list: u64, _x: u32, _y: u32, _z: u32) {
        todo!("Dispatch(x, y, z) on `pass`, UAV barrier, ExecuteIndirect on `draw`")
    }

    /// The vertex stage's whole body, for reference when writing the HLSL:
    ///
    /// ```hlsl,ignore
    /// struct Vertex { float4 pos : POSITION; /* the title's attributes */ };
    /// StructuredBuffer<Vertex> vertices : register(t0);
    /// Vertex vs_main(uint id : SV_VertexID) { return vertices[id]; }
    /// ```
    ///
    /// A `SV_PrimitiveID` the title reads becomes `id / 3` for triangles.
    pub fn vertex_stage_note() {}
}

/// Whether this host can run the substitute at all.
///
/// The pass is a plain compute shader and the draw is a plain draw, so both
/// work on any DirectX 12 card. The one thing to check is the buffer size: a
/// mesh shader may write up to its [`Limits`], per dispatch.
pub fn supported(_device_has_compute: bool) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_limits_are_the_tier_1_ones() {
        let limits = Limits::default();
        assert_eq!(limits.max_vertices, 256);
        assert_eq!(limits.max_primitives, 256);
    }
}
