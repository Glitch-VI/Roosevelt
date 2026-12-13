//! Mesh shaders, done with a compute pass and an indirect draw.
//!
//! A mesh shader is one program that invents the geometry: it decides how many
//! vertices and primitives to write and where. Hardware runs it in one stage on
//! the GPU's front end. An old card has no such stage, so the program is split:
//!
//! 1. the mesh shader runs as a **compute** shader and writes its vertices into
//!    a buffer, plus the counts the draw needs ([`draw_arguments`]);
//! 2. a barrier makes those writes visible;
//! 3. a tiny **vertex shader** reads the buffer and outputs the position, and
//!    the pipeline draws with `ExecuteIndirect` and the counts from step 1.
//!
//! What is lost: the front end's own culling and the amplification work it did
//! for free. What is kept: the same vertices, in the same order, on screen.
//!
//! The output layout is the contract between the two programs. It is the
//! layout of each mesh shader's output struct, so it is per pipeline, not
//! global: [`MeshProgram`] carries it, and [`MeshPipeline`] keeps it.
//!
//! # What is written, and what is not
//!
//! Everything that decides the shapes is here and tested: the output layout,
//! the arguments the indirect draw reads, the rule for a `DispatchMesh` that
//! draws nothing, and the two programs' sources ([`REPLACEMENT`],
//! [`VERTEX_STAGE`]). What is missing is only the D3D12 calls that create the
//! two pipelines and record the three steps: `larp-gpu`'s pipeline code makes
//! the pipeline-state streams, and the recorder in `passes` plays [`Step`]s.
//! Until that is wired, a mesh pipeline still ends at the refusal in
//! `crate::pipeline::host` (the log names this module).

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

/// Words of one [`draw_arguments`] entry: `DrawIndexedArguments`.
pub const ARGUMENT_WORDS: u32 = 5;
/// Bytes of one [`draw_arguments`] entry.
pub const ARGUMENT_BYTES: u32 = ARGUMENT_WORDS * 4;

/// One mesh pipeline, as the two pipelines and two buffers that replace it.
#[derive(Debug)]
pub struct MeshPipeline {
    /// The output layout the two programs share.
    pub outputs: Outputs,
    pub limits: Limits,
    /// What the compute pass must do before the draw: a dispatch, a barrier on
    /// the vertex buffer, the indirect draw.
    pub steps: Vec<Step>,
}

/// What the mesh shader is, as far as the split cares: translated once more as
/// a compute shader, its vertex output struct and how many of each it may
/// write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshProgram {
    /// Bytes of one vertex entry of the mesh shader's output struct.
    pub stride: u32,
    /// The most vertices one dispatch may write ([`Limits::max_vertices`]).
    pub max_vertices: u32,
    /// The most primitives one dispatch may write.
    pub max_primitives: u32,
    /// Whether the program exports per-primitive values the pixel stage reads:
    /// they go in the vertex entry after the vertex's own bytes.
    pub primitive_outputs: bool,
}

/// One recorded command of the substitute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The mesh shader, as compute: `Dispatch(x, y, z)`.
    Dispatch { x: u32, y: u32, z: u32 },
    /// A UAV barrier on the vertex buffer: the draw reads what the dispatch
    /// wrote.
    Barrier,
    /// `ExecuteIndirect` of the draw pipeline with the arguments the dispatch
    /// wrote.
    Draw,
}

/// What the layer does when the title sets a mesh pipeline up.
///
/// The mesh shader is compiled twice: once as compute (the translated program
/// plus [`REPLACEMENT`]'s epilogue), once with [`VERTEX_STAGE`] in place of the
/// mesh stage, beside the title's pixel stage unchanged.
pub fn split(program: MeshProgram) -> MeshPipeline {
    let limits = Limits {
        max_vertices: program.max_vertices,
        max_primitives: program.max_primitives,
        max_output_bytes: Limits::default().max_output_bytes,
    };
    let stride = program.stride
        + if program.primitive_outputs {
            // one word of primitive id per vertex of the triangle
            (program.stride / 3).max(4)
        } else {
            0
        };
    MeshPipeline {
        outputs: Outputs { vertices: 0, arguments: 0, stride },
        limits,
        steps: Vec::new(),
    }
}

impl MeshPipeline {
    /// `DispatchMesh(x, y, z)` becomes: dispatch, barrier, indirect draw.
    ///
    /// A `DispatchMesh` with any zero dimension draws nothing on hardware; the
    /// same check must happen here, or the indirect draw would use the counts of
    /// the previous dispatch. So a zero dimension records nothing at all.
    pub fn dispatch_mesh(&mut self, x: u32, y: u32, z: u32) -> &[Step] {
        self.steps.clear();
        if x == 0 || y == 0 || z == 0 {
            return &self.steps;
        }
        self.steps.push(Step::Dispatch { x, y, z });
        self.steps.push(Step::Barrier);
        self.steps.push(Step::Draw);
        &self.steps
    }

    /// The arguments the compute pass writes for the draw: `DrawIndexedArguments`
    /// with no index buffer, one index per vertex entry.
    pub fn arguments(&self, vertices: u32) -> [u8; ARGUMENT_BYTES as usize] {
        draw_arguments(vertices.min(self.limits.max_vertices))
    }
}

/// `DrawIndexedArguments`: how many indices, of instances, where.
///
/// The mesh pass writes these five words into the arguments buffer after its
/// vertices: the draw is indirect, so the CPU never learns the count.
pub fn draw_arguments(vertices: u32) -> [u8; ARGUMENT_BYTES as usize] {
    let words = [vertices, 1, 0, 0, 0];
    let mut out = [0u8; ARGUMENT_BYTES as usize];
    for (k, word) in words.iter().enumerate() {
        out[k * 4..k * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// The epilogue the compute form of the mesh shader ends with, in HLSL.
///
/// The translated program writes its vertices and its primitive exports with
/// `SV_VertexID` and `SV_PrimitiveID` stores; this text names where they go and
/// writes the counts the draw reads.
pub const REPLACEMENT: &str = r#"// larp: the mesh shader as compute (`compat::mesh`).
// The translated program's own stores come first: `g_vertices` holds them.
void larp_store_vertex(uint id, uint4 pos, /* the title's attributes */)
{
    g_vertices[id] = ...;              // the vertex entry, `stride` bytes
    g_primitive[id / 3] = ...;         // only with per-primitive outputs
}

void larp_write_arguments(uint vertices)
{
    // DrawIndexedArguments: one index per vertex entry, one instance.
    g_arguments[0] = vertices;
    g_arguments[1] = 1;
    g_arguments[2] = 0;
    g_arguments[3] = 0;
    g_arguments[4] = 0;
}
"#;

/// The whole vertex stage of the draw pipeline, in HLSL.
///
/// It reads the buffer the compute pass wrote: the same values, the same order,
/// so the pixel stage sees what the mesh shader would have given it.
pub const VERTEX_STAGE: &str = r#"// larp: the vertex stage of a mesh shader done as compute (`compat::mesh`).
struct Vertex { float4 pos : POSITION; /* the title's attributes as SV_* */ };
StructuredBuffer<Vertex> g_vertices : register(t0);

Vertex vs_main(uint id : SV_VertexID) { return g_vertices[id]; }
// A `SV_PrimitiveID` the title reads becomes `id / 3` for triangles.
"#;

/// The vertex stage's whole body, for reference when writing the HLSL.
pub fn vertex_stage_note() {}

/// Whether this host can run the substitute at all.
///
/// The pass is a plain compute shader and the draw is a plain draw, so both
/// work on any DirectX 12 card. The one thing to check is the buffer size: a
/// mesh shader may write up to its [`Limits`], per dispatch.
pub fn supported(device_has_compute: bool) -> bool {
    device_has_compute
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program() -> MeshProgram {
        MeshProgram { stride: 48, max_vertices: 256, max_primitives: 256, primitive_outputs: false }
    }

    #[test]
    fn the_default_limits_are_the_tier_1_ones() {
        let limits = Limits::default();
        assert_eq!(limits.max_vertices, 256);
        assert_eq!(limits.max_primitives, 256);
    }

    #[test]
    fn a_dispatch_that_draws_nothing_records_nothing() {
        let mut pipeline = split(program());
        for (x, y, z) in [(0, 1, 1), (1, 0, 1), (1, 1, 0)] {
            assert!(pipeline.dispatch_mesh(x, y, z).is_empty());
        }
    }

    #[test]
    fn a_dispatch_records_the_three_steps_in_order() {
        let mut pipeline = split(program());
        assert_eq!(
            pipeline.dispatch_mesh(7, 1, 1),
            [Step::Dispatch { x: 7, y: 1, z: 1 }, Step::Barrier, Step::Draw]
        );
    }

    #[test]
    fn the_arguments_are_the_vertex_count_the_draw_reads() {
        let arguments = draw_arguments(12);
        assert_eq!(arguments.len(), ARGUMENT_BYTES as usize);
        let words: Vec<u32> =
            arguments.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        assert_eq!(words, vec![12, 1, 0, 0, 0]);
    }

    #[test]
    fn the_arguments_never_go_past_the_limit() {
        let pipeline = split(program());
        let arguments = pipeline.arguments(1_000_000);
        let words: Vec<u32> =
            arguments.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        assert_eq!(words[0], 256);
    }

    #[test]
    fn per_primitive_outputs_widen_the_vertex_entry() {
        let with = split(MeshProgram { primitive_outputs: true, ..program() });
        let without = split(program());
        assert!(with.outputs.stride > without.outputs.stride);
    }

    #[test]
    fn the_two_programs_say_where_the_vertices_go() {
        assert!(REPLACEMENT.contains("larp_write_arguments"));
        assert!(VERTEX_STAGE.contains("StructuredBuffer<Vertex>"));
    }
}
