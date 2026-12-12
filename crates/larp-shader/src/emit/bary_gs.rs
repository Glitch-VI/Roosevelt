//! The geometry shader that writes the barycentric weights for a card
//! without `SV_Barycentrics` (AMD Polaris).
//!
//! A pixel shader needs to know *where inside its triangle* a pixel is: three
//! weights that add up to one. The console asks the rasterizer for them
//! (`v_interp_p1`/`v_interp_p2` with the hardware's i and j), and the
//! translator used to pass that on as `SV_Barycentrics`. A card without
//! barycentrics (`D3D12_OPTIONS3.BarycentricsSupported` false) has no such
//! value, so the weights must arrive as an ordinary interpolated attribute
//! ([`Shade`]: `BARY`, two floats).
//!
//! Somebody must put (1, 0), (0, 1), (0, 0) on the triangle's three corners.
//! The vertex shader cannot: with an index buffer `SV_VertexID` is the index
//! value, not the place of the vertex in the list, so `id % 3` names the
//! wrong corner. A geometry shader can: it receives the three vertices of one
//! triangle, in order, and emits them again with the weights written. The
//! rasterizer then interpolates those two channels with the same perspective
//! correction `SV_Barycentrics` would have used, and the pixel shader reads
//! exactly i and j.
//!
//! The shader passes every vertex output through unchanged, register for
//! register, so it links with the translated vertex shader before it and with
//! the pixel shader after it (as the rectangle stage does, [`super::rect`]).
//!
//! shortcut: triangle topologies only. A geometry shader declares one input
//! primitive type, and the layer makes this stage only for pipelines the
//! trade covers: a point or line list keeps its own path (and its shaders do
//! not ask for weights).

use super::bitcode::{Attr, Term, V};
use super::container::SigElement;
use super::shader::{Geometry, Shader};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC};

/// The attribute the weights travel in: two floats, the weights of the
/// triangle's first and second vertex (the third is one minus their sum).
pub(crate) const ATTRIBUTE: &str = "BARY";

/// Vertices a triangle has, and so vertices this stage emits.
const VERTICES: u32 = 3;

/// The scalars a geometry shader may emit per invocation (vertices times
/// output components).
const MAX_SCALARS: u32 = 1024;

/// Whether the pixel shader `ps` (a DXIL container) reads the weights as an
/// attribute, that is whether it was translated for a card without
/// `SV_Barycentrics` (`crate::set_host_barycentrics`).
pub fn needs_weights(ps: &[u8]) -> bool {
    let sig = |fourcc| -> Result<Vec<SigElement>, ShaderError> {
        let c = Container::parse(ps)?;
        match c.part(fourcc) {
            Some(part) => super::signature(part.data),
            None => Ok(Vec::new()),
        }
    };
    sig(FourCC::ISG1)
        .map(|inputs| inputs.iter().any(|e| e.name == ATTRIBUTE && e.kind == 0))
        .unwrap_or(false)
}

/// The geometry shader (a DXIL container) that writes the weights for the
/// translated vertex shader `vs` and pixel shader `ps`: its inputs and
/// outputs are the vertex shader's outputs, register for register, plus the
/// two weight channels.
pub fn bary_gs(vs: &[u8], ps: &[u8]) -> Result<Vec<u8>, ShaderError> {
    let sig = |dxil: &[u8], fourcc| -> Result<Vec<SigElement>, ShaderError> {
        let c = Container::parse(dxil)?;
        match c.part(fourcc) {
            Some(part) => super::signature(part.data),
            None => Ok(Vec::new()),
        }
    };
    let outputs = sig(vs, FourCC::OSG1)?;
    let wanted = sig(ps, FourCC::ISG1)?;
    build(outputs, &wanted)
}

/// [`bary_gs`] from the vertex shader's outputs and the pixel shader's
/// inputs. No stage (`Ok` empty) where the pixel shader reads no weights.
fn build(mut outputs: Vec<SigElement>, ps_inputs: &[SigElement]) -> Result<Vec<u8>, ShaderError> {
    let unsupported = |what| ShaderError::Unsupported { offset: 0, what };
    let Some(wanted) = ps_inputs
        .iter()
        .find(|e| e.name == ATTRIBUTE && e.kind == 0)
    else {
        return Ok(Vec::new());
    };
    if wanted.cols < 2 {
        return Err(unsupported("a barycentric attribute with one channel"));
    }
    if outputs.iter().any(|e| e.row.is_none()) {
        return Err(unsupported("a barycentric geometry input without a register"));
    }
    if !outputs
        .iter()
        .any(|e| e.kind == 3 && e.comp == 9 && e.cols == 4)
    {
        return Err(unsupported(
            "a barycentric geometry stage without a four-component position",
        ));
    }
    for e in &mut outputs {
        // Interpolation as `emit_program` declares a vertex shader's
        // outputs; a geometry shader's inputs carry the same modes.
        e.interp = match (e.kind, e.comp) {
            (3, _) => 4,
            (0 | 6 | 7, 9) => 2,
            (0, _) => 1,
            _ => 0,
        };
        e.usage = (1 << e.cols) - 1;
    }
    let mut s = Shader::new(false);
    s.geometry = Some(Geometry {
        max_vertices: VERTICES,
    });
    s.inputs = outputs.clone();
    // The weights, in the row the pixel shader reads them from: D3D12
    // links a pixel input to the register the stage before writes, so the
    // row is the pixel shader's, not a free one. A vertex output already in
    // that row is moved up (the pixel shader reads no input there: the
    // translator puts the weights after its own rows, so anything at that
    // row is a value the pixel shader ignores).
    let used: Vec<Option<u32>> = outputs.iter().map(|e| e.row).collect();
    let highest = used.iter().flatten().copied().max().unwrap_or(0);
    let row = match wanted.row {
        Some(row) => row,
        None => highest + 1,
    };
    let mut free = highest + 1;
    for e in &mut outputs {
        if e.row == Some(row) {
            e.row = Some(free);
            free += 1;
        }
    }
    outputs.push(SigElement {
        name: ATTRIBUTE.into(),
        index: wanted.index,
        kind: 0,
        comp: 9,
        interp: wanted.interp,
        row: Some(row),
        col: 0,
        cols: 2,
        usage: 0b11,
        half: false,
    });
    let scalars: u32 = outputs.iter().map(|e| u32::from(e.cols)).sum();
    if scalars * VERTICES > MAX_SCALARS {
        return Err(unsupported(
            "a barycentric pipeline with more output components than a geometry shader emits",
        ));
    }
    s.outputs = outputs;
    let bary = s.outputs.len() - 1;
    let b = s.entry;
    let stream = s.m.i8(0);
    for vertex in 0..VERTICES as usize {
        for id in 0..s.inputs.len() {
            let float = s.inputs[id].comp == 9;
            for col in 0..s.inputs[id].cols {
                let value = load(&mut s, id, col, vertex as u32);
                let name = if float {
                    "storeOutput.f32"
                } else {
                    "storeOutput.i32"
                };
                store(&mut s, b, name, id, col, value);
            }
        }
        // (1, 0) at the first vertex, (0, 1) at the second, (0, 0) at the
        // third: the weights of the first and second, which is what the
        // pixel shader reads (the third is one minus their sum).
        let [i, j]: [f32; 2] = match vertex {
            0 => [1.0, 0.0],
            1 => [0.0, 1.0],
            _ => [0.0, 0.0],
        };
        for (col, value) in [(0u8, i), (1u8, j)] {
            let value = s.m.f32(value.to_bits());
            store(&mut s, b, "storeOutput.f32", bary, col, value);
        }
        s.op(b, "emitStream", Attr::NoUnwind, s.t.void, 97, &[stream]);
        if vertex as u32 == VERTICES - 1 {
            s.op(b, "cutStream", Attr::NoUnwind, s.t.void, 98, &[stream]);
        }
    }
    s.m.terminate(b, Term::Ret);
    Ok(s.finish())
}

/// Column `col` of input `id` at vertex `vertex` of the triangle.
fn load(s: &mut Shader, id: usize, col: u8, vertex: u32) -> V {
    let (name, ty) = if s.inputs[id].comp == 9 {
        ("loadInput.f32", s.t.f32)
    } else {
        ("loadInput.i32", s.t.i32)
    };
    let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), s.m.i32(vertex)];
    let entry = s.entry;
    s.op(entry, name, Attr::ReadNone, ty, 4, &args)
}

/// Writes `value` into output `id`, column `col`.
fn store(s: &mut Shader, block: usize, name: &str, id: usize, col: u8, value: V) {
    let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), value];
    s.op(block, name, Attr::NoUnwind, s.t.void, 5, &args);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(name: &str, kind: u8, row: Option<u32>, cols: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index: 0,
            kind,
            comp: 9,
            interp: 0,
            row,
            col: 0,
            cols,
            usage: 0,
            half: false,
        }
    }

    fn vs_outputs() -> Vec<SigElement> {
        vec![element("SV_Position", 3, Some(0), 4), element("", 0, Some(1), 4)]
    }

    /// A pixel shader that reads no weights makes no stage.
    #[test]
    fn a_pixel_shader_without_weights_gets_no_stage() {
        let ps = [element("", 0, Some(0), 4)];
        assert!(build(vs_outputs(), &ps).unwrap().is_empty());
    }

    /// With weights the stage is made, and it is a DXIL container.
    #[test]
    fn a_pixel_shader_with_weights_gets_the_stage() {
        let ps = [element("", 0, Some(0), 4), element(ATTRIBUTE, 0, Some(1), 2)];
        let gs = build(vs_outputs(), &ps).unwrap();
        assert_eq!(&gs[..4], b"DXBC", "a DXIL container, not an empty blob");
        let c = Container::parse(&gs).expect("the container parses");
        assert!(c.part(FourCC::DXIL).is_some(), "with its program");
    }

    /// The weights need two channels and a position to survive them.
    #[test]
    fn impossible_inputs_are_refused() {
        let one = [element(ATTRIBUTE, 0, Some(1), 1)];
        assert!(build(vs_outputs(), &one).is_err());
        let no_position = [element(ATTRIBUTE, 0, Some(1), 2)];
        assert!(build(vec![element("", 0, Some(1), 4)], &no_position).is_err());
    }
}
