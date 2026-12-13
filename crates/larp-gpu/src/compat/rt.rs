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
//!
//! # What is written, and what is not
//!
//! The tree and its traversal are here, and they are what the shader's walk
//! (`larp-shader`'s `RayMode::Software`) is a copy of: same node layout, same
//! leaf size, same triangle test. `build` and `trace` are plain Rust, so the
//! test below compares the tree against a walk of every triangle.
//!
//! Two things are still to do before the layer runs it on the card:
//!
//! 1. `larp-gpu`'s `rt` has to bind [`gpu_nodes`] and [`gpu_triangles`] at the
//!    structure slots instead of an acceleration structure, and it has to
//!    build them from the triangles `bvh` already reads.
//! 2. The translated walk in `larp-shader` has to be the one that reads them.
//!    Until then the programs answer their queries as misses
//!    (`larp_shader::emit::RayMode::Miss`).

/// One node of a binary volume hierarchy, as the compute shader reads it.
///
/// The layout is what the shader indexes, so it is fixed: six floats of boxes,
/// then two words. [`LEAF`] in the first word marks a leaf; the rest of that
/// word and the second hold the first triangle of the leaf and how many.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BvhNode {
    /// Lower corner, then upper corner, of the box: six floats.
    pub bounds: [f32; 6],
    /// For an inner node: the index of the first child (the second follows).
    /// For a leaf: the first triangle (with [`LEAF`] set) and how many.
    pub children_or_range: [u32; 2],
}

/// The top bit of [`BvhNode::children_or_range`]`[0]`: a leaf, not a child.
pub const LEAF: u32 = 0x8000_0000;

/// Size of one node in bytes, as the shader buffer declares it.
pub const NODE_BYTES: u32 = 32;

/// Triangles a leaf may hold. Four keeps the box test's win over the triangle
/// tests: fewer leaves means more boxes walked, more triangles means longer
/// leaves.
pub const LEAF_TRIANGLES: usize = 4;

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

/// Size of one triangle in bytes, as the shader buffer declares it.
pub const TRIANGLE_BYTES: u32 = 44;

impl BvhNode {
    /// Whether this node holds triangles, not children.
    pub fn leaf(&self) -> bool {
        self.children_or_range[0] & LEAF != 0
    }

    /// The first child of an inner node.
    pub fn first_child(&self) -> u32 {
        self.children_or_range[0]
    }

    /// The first triangle of a leaf and how many.
    pub fn triangles(&self) -> (u32, u32) {
        (self.children_or_range[0] & !LEAF, self.children_or_range[1])
    }
}

impl Triangle {
    /// Its centre, the point the build splits on.
    fn centre(&self) -> [f32; 3] {
        let mut c = [0.0f32; 3];
        for axis in 0..3 {
            c[axis] = (self.v0[axis] + self.v1[axis] + self.v2[axis]) / 3.0;
        }
        c
    }

    /// The Möller-Trumbore test: the distance along `direction` of a hit, if any.
    ///
    /// Both faces count, as DXR's default does: the console's own walk culls
    /// with the ray flags, which a hit reports as a front face instead.
    fn hit(&self, origin: [f32; 3], direction: [f32; 3]) -> Option<f32> {
        let edge1 = sub(self.v1, self.v0);
        let edge2 = sub(self.v2, self.v0);
        let pvec = cross(direction, edge2);
        let det = dot(edge1, pvec);
        // Parallel (or degenerate): no hit either way.
        if det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let tvec = sub(origin, self.v0);
        let u = dot(tvec, pvec) * inv;
        if !(0.0..=1.0).contains(&u) {
            return None;
        }
        let qvec = cross(tvec, edge1);
        let v = dot(direction, qvec) * inv;
        if v < 0.0 || u + v > 1.0 {
            return None;
        }
        let t = dot(edge2, qvec) * inv;
        (t > 0.0).then_some(t)
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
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
        self.nodes.clear();
        self.triangles.clear();
        if triangles.is_empty() {
            return;
        }
        let mut order: Vec<u32> = (0..triangles.len() as u32).collect();
        self.nodes.push(BvhNode::default());
        self.place(0, &mut order, 0, triangles);
        // The order the build left is a permutation of the input: the leaves'
        // ranges name places in it.
        self.triangles = order.iter().map(|&i| triangles[i as usize]).collect();
    }

    /// Builds the subtree at `place`, which already has its slot.
    fn place(&mut self, place: u32, order: &mut [u32], base: usize, triangles: &[Triangle]) {
        let box_of = bounds(order, triangles);
        // Grow the vector so `place` can be written, then write in place.
        if self.nodes.len() <= place as usize {
            self.nodes.resize(place as usize + 1, BvhNode::default());
        }
        self.nodes[place as usize].bounds = box_of;
        if order.len() <= LEAF_TRIANGLES {
            self.nodes[place as usize].children_or_range = [LEAF | base as u32, order.len() as u32];
            return;
        }
        let axis = longest_axis(box_of);
        order.sort_by(|&a, &b| {
            let (x, y) = (triangles[a as usize].centre()[axis], triangles[b as usize].centre()[axis]);
            x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
        });
        let mid = order.len() / 2;
        let first = self.nodes.len() as u32;
        self.nodes.resize(self.nodes.len() + 2, BvhNode::default());
        self.nodes[place as usize].children_or_range = [first, first + 1];
        let (left, right) = order.split_at_mut(mid);
        self.place(first, left, base, triangles);
        self.place(first + 1, right, base + mid, triangles);
    }

    /// The traversal, as the compute shader does it.
    ///
    /// A hit is `(distance, triangle index)`, `None` for a miss. An any-hit
    /// shadow ray stops at the first hit instead of the nearest.
    pub fn trace(&self, origin: [f32; 3], direction: [f32; 3], any_hit: bool) -> Option<(f32, u32)> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut best = f32::INFINITY;
        let mut found = None;
        let mut stack = [0u32; STACK_DEPTH];
        let mut depth = 0usize;
        stack[depth] = 0;
        depth += 1;
        while depth > 0 {
            depth -= 1;
            let node = &self.nodes[stack[depth] as usize];
            if !box_hit(node.bounds, origin, direction, best) {
                continue;
            }
            if node.leaf() {
                let (first, count) = node.triangles();
                for k in first..first.saturating_add(count) {
                    let Some(triangle) = self.triangles.get(k as usize) else { continue };
                    if let Some(t) = triangle.hit(origin, direction)
                        && t < best
                    {
                        best = t;
                        found = Some((t, k));
                        if any_hit {
                            return found;
                        }
                    }
                }
            } else if depth + 2 <= STACK_DEPTH {
                stack[depth] = node.first_child();
                stack[depth + 1] = node.first_child() + 1;
                depth += 2;
            }
        }
        found
    }

    /// The whole structure the shader reads: four header dwords (the node count, the
    /// triangle count, the root, a zero), then the nodes, then the triangles.
    ///
    /// This is the contract between this file and `larp-shader`'s `RayMode::Software`: the
    /// shader's walk and [`trace_bytes`] read exactly these bytes, at these offsets.
    pub fn structure_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.nodes.len() * NODE_BYTES as usize + self.triangles.len() * TRIANGLE_BYTES as usize);
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.triangles.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&self.gpu_nodes());
        out.extend_from_slice(&self.gpu_triangles());
        out
    }

    /// The nodes as the shader buffer holds them.
    pub fn gpu_nodes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.nodes.len() * NODE_BYTES as usize);
        for node in &self.nodes {
            for f in node.bounds {
                out.extend_from_slice(&f.to_le_bytes());
            }
            for w in node.children_or_range {
                out.extend_from_slice(&w.to_le_bytes());
            }
        }
        out
    }

    /// The triangles as the shader buffer holds them.
    pub fn gpu_triangles(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.triangles.len() * TRIANGLE_BYTES as usize);
        for triangle in &self.triangles {
            for v in [triangle.v0, triangle.v1, triangle.v2] {
                for f in v {
                    out.extend_from_slice(&f.to_le_bytes());
                }
            }
            for w in triangle.ids {
                out.extend_from_slice(&w.to_le_bytes());
            }
        }
        out
    }
}

/// Reads a structure the way the shader's walk does (`RayMode::Software` in `larp-shader`):
/// the root box's slabs, then every triangle of the buffer, keeping the nearest hit.
///
/// Its answer must be the one [`SoftBvh::trace`] gives for the same tree: the two are checked
/// against each other in the test below, and against a walk of every triangle.
pub fn trace_bytes(bytes: &[u8], origin: [f32; 3], direction: [f32; 3], any_hit: bool) -> Option<(f32, u32)> {
    let dword = |at: usize| -> u32 {
        bytes
            .get(at..at + 4)
            .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let word = |at: usize| -> f32 { f32::from_bits(dword(at)) };
    let nodes = dword(0) as usize;
    let triangles = dword(4) as usize;
    let base = 16 + nodes * NODE_BYTES as usize;
    if nodes == 0 {
        return None;
    }
    let mut bounds = [0f32; 6];
    for (k, b) in bounds.iter_mut().enumerate() {
        *b = word(16 + 4 * k);
    }
    if !box_hit(bounds, origin, direction, f32::INFINITY) {
        return None;
    }
    let mut best = f32::INFINITY;
    let mut found = None;
    for k in 0..triangles {
        let at = base + k * TRIANGLE_BYTES as usize;
        let triangle = Triangle {
            v0: [word(at), word(at + 4), word(at + 8)],
            v1: [word(at + 12), word(at + 16), word(at + 20)],
            v2: [word(at + 24), word(at + 28), word(at + 32)],
            ids: [dword(at + 36), dword(at + 40)],
        };
        if let Some(t) = triangle.hit(origin, direction)
            && t < best
        {
            best = t;
            found = Some((t, k as u32));
            if any_hit {
                return found;
            }
        }
    }
    found
}

/// The box of these triangles: lower corner, then upper corner.
fn bounds(order: &[u32], triangles: &[Triangle]) -> [f32; 6] {
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    for &i in order {
        let triangle = &triangles[i as usize];
        for v in [triangle.v0, triangle.v1, triangle.v2] {
            for axis in 0..3 {
                low[axis] = low[axis].min(v[axis]);
                high[axis] = high[axis].max(v[axis]);
            }
        }
    }
    [low[0], low[1], low[2], high[0], high[1], high[2]]
}

/// The axis of the box's longest side: a median split across it is the one that
/// makes the two halves smallest.
fn longest_axis(bounds: [f32; 6]) -> usize {
    let sides = [bounds[3] - bounds[0], bounds[4] - bounds[1], bounds[5] - bounds[2]];
    let mut axis = 0;
    for k in 1..3 {
        if sides[k] > sides[axis] {
            axis = k;
        }
    }
    axis
}

/// The slab test: whether the box is within `limit` of the ray, and in front.
fn box_hit(bounds: [f32; 6], origin: [f32; 3], direction: [f32; 3], limit: f32) -> bool {
    let mut near = f32::NEG_INFINITY;
    let mut far = limit;
    for axis in 0..3 {
        let (low, high) = (bounds[axis], bounds[axis + 3]);
        let d = direction[axis];
        if d.abs() < 1e-20 {
            if origin[axis] < low || origin[axis] > high {
                return false;
            }
            continue;
        }
        let inv = 1.0 / d;
        let mut t0 = (low - origin[axis]) * inv;
        let mut t1 = (high - origin[axis]) * inv;
        if t0 > t1 {
            std::mem::swap(&mut t0, &mut t1);
        }
        near = near.max(t0);
        far = far.min(t1);
        if near > far {
            return false;
        }
    }
    far >= 0.0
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

    fn triangle(v0: [f32; 3], v1: [f32; 3], v2: [f32; 3], id: u32) -> Triangle {
        Triangle { v0, v1, v2, ids: [id, 0] }
    }

    fn walk_all(triangles: &[Triangle], origin: [f32; 3], direction: [f32; 3]) -> Option<f32> {
        triangles
            .iter()
            .filter_map(|t| t.hit(origin, direction))
            .fold(None, |best: Option<f32>, t| Some(best.map_or(t, |b| b.min(t))))
    }

    #[test]
    fn a_node_is_the_size_the_shader_expects() {
        assert_eq!(std::mem::size_of::<BvhNode>() as u32, NODE_BYTES);
        assert_eq!(std::mem::size_of::<Triangle>() as u32, TRIANGLE_BYTES);
    }

    #[test]
    fn the_ray_count_scales_with_the_buffer() {
        assert_eq!(rays_per_frame(1920, 1080), 240 * 135);
    }

    #[test]
    fn the_nearest_triangle_wins() {
        let near = triangle([-1.0, -1.0, 2.0], [1.0, -1.0, 2.0], [0.0, 1.0, 2.0], 1);
        let far = triangle([-1.0, -1.0, 5.0], [1.0, -1.0, 5.0], [0.0, 1.0, 5.0], 2);
        let mut bvh = SoftBvh::default();
        bvh.build(&[far, near]);
        let (t, index) = bvh.trace([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], false).expect("a hit");
        assert!((t - 2.0).abs() < 1e-4, "the nearer triangle's distance: {t}");
        assert_eq!(bvh.triangles[index as usize].ids[0], 1);
    }

    #[test]
    fn an_any_hit_ray_stops_at_the_first_triangle() {
        let a = triangle([-1.0, -1.0, 2.0], [1.0, -1.0, 2.0], [0.0, 1.0, 2.0], 1);
        let b = triangle([-1.0, -1.0, 5.0], [1.0, -1.0, 5.0], [0.0, 1.0, 5.0], 2);
        let mut bvh = SoftBvh::default();
        bvh.build(&[a, b]);
        assert!(bvh.trace([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], true).is_some());
    }

    #[test]
    fn a_ray_that_misses_every_box_finds_nothing() {
        let a = triangle([-1.0, -1.0, 2.0], [1.0, -1.0, 2.0], [0.0, 1.0, 2.0], 1);
        let mut bvh = SoftBvh::default();
        bvh.build(&[a]);
        assert_eq!(bvh.trace([10.0, 10.0, 0.0], [0.0, 0.0, 1.0], false), None);
        assert_eq!(bvh.trace([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], false), None);
        assert_eq!(SoftBvh::default().trace([0.0; 3], [0.0, 0.0, 1.0], false), None);
    }

    #[test]
    fn the_tree_finds_what_a_walk_of_every_triangle_finds() {
        // A grid of 6x6 triangles over planes at different depths and heights.
        let mut triangles = Vec::new();
        let mut id = 0;
        for row in 0..6 {
            for column in 0..6 {
                let x = column as f32 - 3.0;
                let y = row as f32 - 3.0;
                let z = 1.0 + ((row * 7 + column * 3) % 5) as f32;
                triangles.push(triangle([x, y, z], [x + 0.9, y, z], [x, y + 0.9, z], id));
                id += 1;
            }
        }
        let mut bvh = SoftBvh::default();
        bvh.build(&triangles);
        assert_eq!(bvh.triangles.len(), triangles.len());
        let mut hits = 0;
        for &(cx, cy) in &[(0.0f32, 0.0f32), (1.4, -2.2), (-2.7, 1.1), (2.4, 2.6), (-0.5, 0.4)] {
            let origin = [cx, cy, 0.0];
            let direction = [0.01, 0.02, 1.0];
            let expected = walk_all(&triangles, origin, direction);
            let got = bvh.trace(origin, direction, false).map(|(t, _)| t);
            match (expected, got) {
                (None, None) => {}
                (Some(a), Some(b)) => {
                    assert!((a - b).abs() < 1e-4, "at ({cx}, {cy}): {a} != {b}");
                    hits += 1;
                }
                other => panic!("at ({cx}, {cy}): {other:?}"),
            }
        }
        assert!(hits > 0, "the rays must hit something, or the test says nothing");
    }

    #[test]
    fn the_bytes_the_shader_reads_give_the_walk_the_tree_gives() {
        let mut triangles = Vec::new();
        let mut id = 0;
        for row in 0..6 {
            for column in 0..6 {
                let x = column as f32 - 3.0;
                let y = row as f32 - 3.0;
                let z = 1.0 + ((row * 7 + column * 3) % 5) as f32;
                triangles.push(triangle([x, y, z], [x + 0.9, y, z], [x, y + 0.9, z], id));
                id += 1;
            }
        }
        let mut bvh = SoftBvh::default();
        bvh.build(&triangles);
        let bytes = bvh.structure_bytes();
        for &(cx, cy) in &[(0.0f32, 0.0f32), (1.4, -2.2), (-2.7, 1.1), (2.4, 2.6), (-0.5, 0.4)] {
            let origin = [cx, cy, 0.0];
            let direction = [0.01, 0.02, 1.0];
            let expected = walk_all(&triangles, origin, direction);
            let tree = bvh.trace(origin, direction, false);
            let read = trace_bytes(&bytes, origin, direction, false);
            match (expected, tree, read) {
                (None, None, None) => {}
                (Some(want), Some((t, _)), Some((read, _))) => {
                    assert!((want - t).abs() < 1e-4, "at ({cx}, {cy}): tree {t} != walk {want}");
                    assert!((want - read).abs() < 1e-4, "at ({cx}, {cy}): bytes {read} != walk {want}");
                }
                other => panic!("at ({cx}, {cy}): {other:?}"),
            }
        }
        // A structure with no triangles, as a program with nothing built gets: a miss.
        assert_eq!(trace_bytes(&SoftBvh::default().structure_bytes(), [0.0; 3], [0.0, 0.0, 1.0], false), None);
    }

    #[test]
    fn the_buffers_hold_what_the_shader_indexes() {
        assert_eq!(Triangle::default().hit([0.0; 3], [0.0, 0.0, 1.0]), None);
        let a = triangle([0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0], 7);
        let mut bvh = SoftBvh::default();
        bvh.build(&[a]);
        assert_eq!(bvh.gpu_nodes().len(), bvh.nodes.len() * NODE_BYTES as usize);
        assert_eq!(bvh.gpu_triangles().len(), TRIANGLE_BYTES as usize);
        assert!(bvh.nodes[0].leaf());
    }
}
