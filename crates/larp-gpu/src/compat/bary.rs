//! `SV_Barycentrics`, supplied as a vertex attribute.
//!
//! Version 2, 12/12/2026: what v1 left open (strips and fans) is closed by
//! expanding them into a list, and the weights are now a plain function with a
//! test for every line of it.
//!
//! A pixel shader that reads `SV_Barycentrics` asks the card for the three
//! weights of the pixel inside its triangle: (1,0,0) at the first vertex,
//! (0,1,0) at the second, (0,0,1) at the third, and a mix in between. Old cards
//! cannot give them, but the weights are geometry, not magic: they can be
//! written once per vertex and carried to the pixel shader as an ordinary
//! interpolated value. The rasteriser does the interpolation, as it always did.
//!
//! This is the cheapest substitute in the module: no extra pass, no extra
//! buffer, one more attribute per vertex (`float3`, 12 bytes).
//!
//! # Why a list, and not a strip
//!
//! A weight belongs to a **triangle**, but a vertex belongs to one or two
//! triangles in a strip or a fan. One value per vertex cannot serve both, so
//! the layer expands strips and fans into a list first ([`expand`]). That is
//! what the title's own draw path already does when it has no index buffer, and
//! it costs one buffer, built once, not per frame.

/// The weight of each vertex of one triangle, in the order the list draws them.
///
/// `w[0]` is the first vertex, `w[1]` the second, `w[2]` the third. They always
/// add up to one, which is what the rasteriser needs to interpolate a value
/// that is inside the triangle.
pub const CORNERS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// How the title's vertices form triangles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    /// Every three vertices are one triangle (`D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST`).
    List,
    /// Vertex `k+2` closes a triangle with `k` and `k+1`; the winding flips at
    /// every step (`TRIANGLESTRIP`).
    Strip,
    /// Vertex `k+2` closes a triangle with the first vertex and `k+1` (`TRIFAN`).
    Fan,
}

impl Primitive {
    /// Whether the draw has to be expanded into a list before the attribute can
    /// carry the weights.
    pub fn needs_expansion(self) -> bool {
        self != Primitive::List
    }

    /// How many triangles `vertices` vertices make.
    pub fn triangle_count(self, vertices: u32) -> u32 {
        match self {
            Primitive::List => vertices / 3,
            Primitive::Strip | Primitive::Fan => vertices.saturating_sub(2),
        }
    }
}

/// What one vertex of a list carries: its corner of the triangle it is in.
///
/// For a list, that is `SV_VertexID % 3` and nothing else. For a strip or a fan
/// the vertex id says nothing about the corner (the same vertex is a different
/// corner in each triangle it closes), which is why [`weights`] takes the
/// position inside the *list* the layer built, not the title's vertex id.
pub fn weights(position_in_list: u32) -> [f32; 3] {
    CORNERS[(position_in_list % 3) as usize]
}

/// The list of vertex ids a strip stands for: `(n-2)` triangles, winding
/// flipped on every odd triangle so the front face stays the same.
pub fn expand_strip(vertices: &[u32]) -> Vec<u32> {
    let mut list = Vec::with_capacity(vertices.len().saturating_sub(2) * 3);
    for k in 0..vertices.len().saturating_sub(2) {
        let (a, b, c) = (vertices[k], vertices[k + 1], vertices[k + 2]);
        if k % 2 == 0 {
            list.extend_from_slice(&[a, b, c]);
        } else {
            list.extend_from_slice(&[b, a, c]);
        }
    }
    list
}

/// The list of vertex ids a fan stands for: every triangle shares the first
/// vertex.
pub fn expand_fan(vertices: &[u32]) -> Vec<u32> {
    let mut list = Vec::with_capacity(vertices.len().saturating_sub(2) * 3);
    for k in 0..vertices.len().saturating_sub(2) {
        list.extend_from_slice(&[vertices[0], vertices[k + 1], vertices[k + 2]]);
    }
    list
}

/// Expands a draw, or gives the ids back unchanged when it is already a list.
pub fn expand(primitive: Primitive, indices: &[u32], vertices: u32) -> Vec<u32> {
    // A draw without an index buffer reads its vertices in order.
    let ids: Vec<u32> = if indices.is_empty() {
        (0..vertices).collect()
    } else {
        indices.to_vec()
    };
    match primitive {
        Primitive::List => ids,
        Primitive::Strip => expand_strip(&ids),
        Primitive::Fan => expand_fan(&ids),
    }
}

/// What the layer adds to the pipeline when it supplies the weights itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// Where the attribute goes in the input layout. The title's own attributes
    /// keep their places, so this is appended after them.
    pub slot: u32,
    /// The element as the input layout declares it: three floats.
    pub elements: u32,
    /// The semantic name, which the shader must use on its input struct.
    pub semantic: &'static str,
    /// The field the vertex shader passes to the pixel shader.
    pub hlsl: &'static str,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            slot: u32::MAX,
            elements: 3,
            semantic: "BARY",
            hlsl: "float3",
        }
    }
}

/// The addition to the pipeline, or nothing when the card has the real thing.
pub fn plan(host_has_barycentrics: bool, first_free_slot: u32) -> Option<Plan> {
    (!host_has_barycentrics).then_some(Plan {
        slot: first_free_slot,
        ..Plan::default()
    })
}

/// The two lines a translated vertex shader gains, for reference when reading
/// `larp-shader`'s emit step.
///
/// ```hlsl,ignore
/// struct VsIn  { float3 pos : POSITION; /* ... */ float3 bary : BARY; };
/// struct VsOut { float4 pos : SV_Position; float3 bary : BARY; };
/// VsOut vs_main(VsIn i) { VsOut o; o.pos = float4(i.pos, 1); o.bary = i.bary; return o; }
///
/// // in the pixel shader, in place of the hardware value:
/// float3 bary = i.bary;
/// ```
pub fn hlsl_note() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_with_barycentrics_needs_nothing() {
        assert_eq!(plan(true, 4), None);
        let plan = plan(false, 4).unwrap();
        assert_eq!(plan.slot, 4);
        assert_eq!(plan.elements, 3);
    }

    #[test]
    fn the_three_corners_add_up_to_one() {
        for position in 0..9 {
            let w = weights(position);
            assert_eq!(w[0] + w[1] + w[2], 1.0);
        }
    }

    #[test]
    fn every_third_vertex_starts_a_new_triangle() {
        assert_eq!(weights(0), [1.0, 0.0, 0.0]);
        assert_eq!(weights(1), [0.0, 1.0, 0.0]);
        assert_eq!(weights(2), [0.0, 0.0, 1.0]);
        assert_eq!(weights(3), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_strip_of_five_vertices_is_three_triangles() {
        let list = expand_strip(&[0, 1, 2, 3, 4]);
        assert_eq!(list.len(), 9);
        // The winding flips on every odd triangle: (0,1,2), (2,1,3), (2,3,4).
        assert_eq!(list, vec![0, 1, 2, 2, 1, 3, 2, 3, 4]);
        assert_eq!(Primitive::Strip.triangle_count(5), 3);
    }

    #[test]
    fn a_fan_shares_its_first_vertex() {
        assert_eq!(expand_fan(&[0, 1, 2, 3]), vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(Primitive::Fan.triangle_count(4), 2);
    }

    #[test]
    fn a_list_is_left_alone() {
        assert_eq!(expand(Primitive::List, &[7, 8, 9], 3), vec![7, 8, 9]);
        assert!(!Primitive::List.needs_expansion());
        assert!(Primitive::Strip.needs_expansion());
    }

    #[test]
    fn a_draw_without_indices_is_expanded_from_its_vertices() {
        assert_eq!(expand(Primitive::Strip, &[], 4), vec![0, 1, 2, 2, 1, 3]);
    }
}
