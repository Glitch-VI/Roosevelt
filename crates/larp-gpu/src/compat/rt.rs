//! Ray tracing, traced on the compute queue.
//!
//! The last substitute, and the one with the highest price. A card without
//! DirectX ray tracing has to build the acceleration structure itself and walk
//! it in a compute shader. Two consequences, both honest:
//!
//! - **Time.** A hardware traversal unit tests many rays at once; a shader
//!   tests them one by one. Expect an order of magnitude fewer rays per second.
//! - **Quality.** Fewer rays means more noise, so a denoiser is part of the
//!   job, not an extra.
//!
//! Ray tracing here is used for shadows, reflections and ambient occlusion. The
//! first two can be approximated with the screen-space versions the title
//! already has, which is why this module is planned last: the game may be
//! playable, if dim, without it.

/// One node of a binary volume hierarchy, as the compute shader reads it.
///
/// The layout is what the shader indexes, so it is fixed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BvhNode {
    /// Lower corner, then upper corner, of the box: six floats.
    pub bounds: [f32; 6],
    /// For an inner node: the index of the first child (the second follows).
    /// For a leaf: the first triangle and how many.
    pub children_or_range: [u32; 2],
}

/// Size of one node in bytes, as the shader buffer declares it.
pub const NODE_BYTES: u32 = 32;

/// A triangle as the traversal tests it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Triangle {
    pub v0: [f32; 3],
    pub v1: [f32; 3],
    pub v2: [f32; 3],
    /// The title's own instance and geometry index, so a hit can be reported
    /// back in the title's terms.
    pub ids: [u32; 2],
}

/// The tree, built on the CPU and read on the GPU.
///
/// Built here, not on the card: the title builds its structures through its own
/// API (`xboxbvhbuilder`), and the layer sees the calls, not the triangles.
/// Reading them back to the CPU once is the price of tracing in software.
#[derive(Debug, Default)]
pub struct SoftBvh {
    pub nodes: Vec<BvhNode>,
    pub triangles: Vec<Triangle>,
}

impl SoftBvh {
    /// Splits until each leaf holds few triangles. The median split keeps the
    /// build linear and the tree shallow enough for a stack of
    /// [`STACK_DEPTH`] entries in the shader.
    pub fn build(&mut self, triangles: &[Triangle]) {
        let _ = triangles;
        todo!("median split on the longest axis, until a leaf holds 4 triangles")
    }

    /// The traversal, as the compute shader does it.
    ///
    /// A hit is `(distance, triangle index)`, `None` for a miss. An any-hit
    /// shadow ray stops at the first hit instead of the nearest.
    pub fn trace(&self, origin: [f32; 3], direction: [f32; 3], any_hit: bool) -> Option<(f32, u32)> {
        let _ = (origin, direction, any_hit);
        todo!("walk the tree with a fixed stack; test triangles with Möller-Trumbore")
    }
}

/// Stack entries the traversal may use. Every extra entry is a register per
/// thread; too few, and a ray misses geometry.
pub const STACK_DEPTH: usize = 32;

/// How many rays a frame can afford, as a starting guess for the quality
/// setting: one ray per pixel of an eighth-resolution buffer, then denoised.
pub fn rays_per_frame(width: u32, height: u32) -> u64 {
    u64::from(width / 8) * u64::from(height / 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_the_size_the_shader_expects() {
        assert_eq!(std::mem::size_of::<BvhNode>() as u32, NODE_BYTES);
    }

    #[test]
    fn the_ray_count_scales_with_the_buffer() {
        assert_eq!(rays_per_frame(1920, 1080), 240 * 135);
    }
}
