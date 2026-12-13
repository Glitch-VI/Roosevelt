//! The synthetic instructions of [`super::super::sites`](crate::emit::sites) as inline DXIL ray queries
//! (`AllocateRayQuery`, `TraceRayInline`, `Proceed`, `CommittedStatus`), and the counting
//! of the sites with a candidate body (diagnostics builds).
//!
//! The query of a site without a candidate body, under the instruction's lane guard:
//!
//! ```text
//! ray valid (no NaN among t min, t max, origin, direction; max(t min, 0) <= t max):
//!     q = AllocateRayQuery(flags); TraceRayInline(q, structure, flags, mask, ray)
//!     while Proceed(q) {}      (triangles only, all opaque: no candidate to look at)
//!     hit = CommittedStatus(q) == triangle
//!     t = CommittedRayT(q)    (when an output gives it)
//! else: a miss
//! ```
//!
//! A site with a candidate body is a loop the program's own control flow makes
//! ([`sites`]' substitution); each synthetic instruction of it does one step, under its
//! lane guard:
//!
//! ```text
//! E (Trace):          q = AllocateRayQuery(flags); traced = guard and ray valid;
//!                     where traced: TraceRayInline(q, ...)
//! P (Proceed):        flag = traced and Proceed(q)        (in every lane)
//! P' (Candidate):     candidate registers and fields from q's candidate getters -> C
//! J (Commit):         where the decision register holds a commit value:
//!                     CommitNonOpaqueTriangleHit(q)        -> P
//! X' (Committed):     outputs and committed fields from q's committed getters, the
//!                     outputs' values at E where it missed -> X
//! ```

use super::super::sites::{self, Kind, Meaning, RTAS_VIEWS, SLOT_RT_COUNTS, SLOT_RTAS, SAMPLE_DWORDS, SAMPLE_SITES, SAMPLES_AT, SAMPLES_KEPT, SITE_SAMPLES, SPARES, Synthetic, Tmin, USER_RTAS};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use super::{Attr, Bin, Cast, Inst, Lower, Reg, Term, V, Why, pred};
use crate::native::RootType;

/// How a program's inline ray queries are answered.
///
/// The translator knows, when it runs, what the host device can do
/// (`larp-gpu` sets this once, from the device's ray-tracing tier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RayMode {
    /// The host's own ray query (`dx.op.rayQuery_*`): a device with DXR 1.1.
    Hardware,
    /// Every query misses: no structure is walked, no `dx.op.rayQuery_*` is
    /// emitted, and no structure is bound. This is the "empty ray" substitute
    /// of a card without ray tracing (`larp-gpu`'s `compat::rt`): shadows are
    /// absent and reflections show the sky, but the programs build and run.
    ///
    /// A site with a candidate body keeps its loop: `Proceed` says "no
    /// candidate", so the body never runs and the loop leaves at once.
    Miss,
    /// The program walks a structure of our own, in plain shader code
    /// ([`Lower::soft_trace`]): the buffer `larp-gpu`'s `rt` binds at the
    /// structure slot holds a header, our nodes and our triangles
    /// (`compat::rt`). A ray tests the root box and then every triangle,
    /// keeping the nearest hit; an any-hit ray stops at the first. No
    /// `dx.op.rayQuery_*` and no structure view is used.
    ///
    /// A site with a candidate body is answered as a miss: the body's loop
    /// needs a query that survives across blocks, which this mode does not
    /// have yet.
    Software,
}

static RAY_MODE: AtomicU8 = AtomicU8::new(0);

/// The header of the structure buffer the shader reads: this many dwords, then the nodes.
pub const SOFT_HEADER_DWORDS: u32 = 4;
/// Dwords of one node in the structure buffer: six floats of box, two words.
pub const SOFT_NODE_DWORDS: u32 = 8;
/// Dwords of one triangle in the structure buffer: nine floats, two ids.
pub const SOFT_TRIANGLE_DWORDS: u32 = 11;
/// The most triangles the shader walks for one ray. A structure over it is answered as a
/// miss: the walk is linear, so the limit is the point where a frame still ends.
pub const SOFT_MAX_TRIANGLES: u32 = 1024;

/// Says how the host answers the title's ray queries ([`RayMode`]).
///
/// Set once at startup by `larp-gpu`, before any program is translated: the
/// mode changes the emitted program, so it belongs to what a kept translation
/// was made with.
pub fn set_host_ray_mode(mode: RayMode) {
            let code = match mode {
            RayMode::Hardware => 0,
            RayMode::Miss => 1,
            RayMode::Software => 2,
        };
    RAY_MODE.store(code, Ordering::Relaxed);
}

/// Whether the layer has a structure of ours to walk ([`set_soft_structures`]).
static SOFT_STRUCTURES: AtomicBool = AtomicBool::new(false);

/// Tells the translator whether `larp-gpu`'s `rt` has built a structure of ours: until it
/// has, a software query has nothing to walk and answers as a miss ([`RayMode::Miss`]),
/// instead of reading a buffer that holds no triangle.
pub fn set_soft_structures(built: bool) {
    SOFT_STRUCTURES.store(built, Ordering::Relaxed);
}

/// Whether a structure of ours was built ([`set_soft_structures`]).
pub fn soft_structures() -> bool {
    SOFT_STRUCTURES.load(Ordering::Relaxed)
}

/// How the host answers the title's ray queries ([`set_host_ray_mode`]).
pub fn host_ray_mode() -> RayMode {
    match RAY_MODE.load(Ordering::Relaxed) {
        1 => RayMode::Miss,
        2 => RayMode::Software,
        _ => RayMode::Hardware,
    }
}

/// `RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` (`0x200`): all BLASes built by
/// `larp-gpu::rt` contain triangle geometry only (no procedural AABBs), so
/// setting this static flag lets the GPU driver/RT cores take the hardware
/// triangle-only traversal fast path.
const RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES: u32 = 0x200;

/// What [`Lower::ray_query`] gives.
struct Traced {
    /// Whether it hit (false in lanes it does not run).
    hit: V,
    /// The committed t (0 where it did not hit), when the site gives it.
    t: Option<V>,
}

/// A site's structure and ray ([`Lower::site_ray`]).
struct Ray {
    handle: V,
    tmax: V,
    origin: [V; 3],
    direction: [V; 3],
    tmin: V,
    clamp_tmin: bool,
    /// As dwords: origin, direction, t min, t max.
    ray: [V; 8],
}

/// What the software walk kept: the nearest triangle, and where the ray met it.
#[derive(Debug, Clone, Copy)]
struct SoftHit {
    hit: V,
    t: V,
    /// The barycentrics the console's walk calls I and J.
    u: V,
    v: V,
    /// 0xFE for the triangle's front face, 0xFF for its back ([`Lower::hit_kind`]).
    front: V,
    instance_id: V,
    instance_index: V,
    geometry: V,
    primitive: V,
}

fn sub3(m: &mut crate::emit::bitcode::Module, b: usize, a: [V; 3], c: [V; 3]) -> [V; 3] {
    [m.bin(b, Bin::Sub, a[0], c[0]), m.bin(b, Bin::Sub, a[1], c[1]), m.bin(b, Bin::Sub, a[2], c[2])]
}

fn cross3(m: &mut crate::emit::bitcode::Module, b: usize, a: [V; 3], c: [V; 3]) -> [V; 3] {
    let pairs = [(1usize, 2usize), (2, 0), (0, 1)];
    let mut out = [a[0]; 3];
    for (k, (i, j)) in pairs.iter().enumerate() {
        let p = m.bin(b, Bin::Mul, a[*i], c[*j]);
        let q = m.bin(b, Bin::Mul, a[*j], c[*i]);
        out[k] = m.bin(b, Bin::Sub, p, q);
    }
    out
}

fn dot3(m: &mut crate::emit::bitcode::Module, b: usize, a: [V; 3], c: [V; 3]) -> V {
    let x = m.bin(b, Bin::Mul, a[0], c[0]);
    let y = m.bin(b, Bin::Mul, a[1], c[1]);
    let z = m.bin(b, Bin::Mul, a[2], c[2]);
    let sum = m.bin(b, Bin::Add, x, y);
    m.bin(b, Bin::Add, sum, z)
}

/// The query of a site with a candidate body, from its trace at E to its committed hit at
/// X' ([`Kind::Trace`]).
pub(super) struct OpenQuery {
    rq: V,
    /// Whether the lane traced (in E's guard, with a valid ray).
    traced: V,
    /// The ray as traced, as dwords: origin, direction, t min, t max.
    ray: [V; 8],
}

thread_local! {
    #[cfg(test)]
    pub(in crate::emit) static SYNTHETIC_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'a> Lower<'a> {
    /// A synthetic instruction of [`sites`].
    pub(super) fn synthetic(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic) -> Result<(), Why> {
        #[cfg(test)]
        SYNTHETIC_HITS.set(SYNTHETIC_HITS.get() + 1);
        let site = sites::site(s.site).ok_or("a ray-query site not in the table")?;
        match host_ray_mode() {
            RayMode::Hardware => {}
            RayMode::Miss => return self.ray_miss(inst, b, i, s, site),
            // (with no structure built there is nothing to walk: the query answers as a miss)
            RayMode::Software if s.kind == Kind::Query && soft_structures() => {
                return self.query_software(inst, b, i, s, site)
            }
            // (a candidate body's loop is not walked in software mode: it is a miss)
            RayMode::Software => return self.ray_miss(inst, b, i, s, site),
        }
        match s.kind {
            Kind::Init => {
                let zero = self.s.m.i32(0);
                for k in 0..SPARES {
                    self.write_placed(inst, Reg::V(s.spare + k), zero, None);
                }
                Ok(())
            }
            Kind::Query => {
                let guard = self.guard(b, i)?;
                let q = self.ray_query(inst, s, site, guard)?;
                for &(reg, meaning) in site.outputs {
                    let v = self.output(inst, reg, meaning, q.hit, q.t)?;
                    self.write_placed(inst, Reg::V(reg), v, guard);
                }
                Ok(())
            }
            Kind::Trace => self.ray_trace(inst, b, i, s, site),
            Kind::Proceed => self.ray_proceed(inst, s),
            Kind::Candidate => self.ray_candidate(inst, b, i, s, site),
            Kind::Commit => self.ray_commit(inst, b, i, s, site),
            Kind::Committed => self.ray_committed(inst, b, i, s, site),
        }
    }

    /// The query of site `s` answered without a walk ([`RayMode::Miss`]): the outputs keep
    /// the value they had at E and say "miss", and a site with a candidate body has no
    /// candidate.
    fn ray_miss(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic, site: &sites::Site) -> Result<(), Why> {
        match s.kind {
            Kind::Init => {
                let zero = self.s.m.i32(0);
                for k in 0..SPARES {
                    self.write_placed(inst, Reg::V(s.spare + k), zero, None);
                }
                Ok(())
            }
            Kind::Query | Kind::Committed => {
                let guard = self.guard(b, i)?;
                let zero = self.s.m.i32(0);
                for &(reg, meaning) in site.outputs {
                    let v = match meaning {
                        // The value the register held at E, as a query that missed gives it.
                        Meaning::CommittedTOrEntry | Meaning::HitKind | Meaning::BaryI | Meaning::BaryJ => {
                            let entry = inst.read(Reg::V(reg)).ok_or("an unread output register")?;
                            self.i32_of(entry)?
                        }
                        Meaning::Hit | Meaning::Instance | Meaning::Zero | Meaning::T => zero,
                    };
                    self.write_placed(inst, Reg::V(reg), v, guard);
                }
                Ok(())
            }
            Kind::Proceed => {
                let zero = self.s.m.i32(0);
                self.write_placed(inst, s.proceed(), zero, None);
                Ok(())
            }
            // Nothing traced: there is no candidate to commit, and the ray's registers are
            // the ones E had.
            Kind::Trace | Kind::Candidate | Kind::Commit => Ok(()),
        }
    }

    /// The query of site `s` walked in our own code ([`RayMode::Software`]): the guard's
    /// lanes read the structure buffer the layer binds and keep the nearest triangle.
    fn query_software(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic, site: &sites::Site) -> Result<(), Why> {
        let guard = self.guard(b, i)?;
        let Ray { handle, tmax, origin, direction, tmin, clamp_tmin, .. } = self.site_ray(inst, s, site, false)?;
        let gate = self.begin_guarded(guard);
        let c = self.cur;
        let (valid, tmin) = self.ray_valid(tmin, clamp_tmin, tmax, origin, direction);
        let any_hit = site.flags & sites::ACCEPT_FIRST_HIT_AND_END_SEARCH != 0;
        let (trace, join) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(valid, trace, join));
        self.cur = trace;
        let hit = self.soft_trace(handle, origin, direction, tmin, tmax, any_hit);
        let walked = self.cur;
        self.s.m.terminate(walked, Term::Br(join));
        // (a lane that did not run, or whose ray was not valid, keeps what a miss gives)
        let (f32t, i32t, i1) = (self.s.t.f32, self.s.t.i32, self.s.t.i1);
        let (fls, zero, no_t) = (self.s.m.bool(false), self.s.m.i32(0), self.s.m.f32(0));
        let mut merged: Vec<V> = Vec::with_capacity(9);
        let mut into_join = |m: &mut crate::emit::bitcode::Module, ty, inside, outside| {
            let phi = m.phi(join, ty);
            m.set_phi(phi, vec![(inside, walked), (outside, c)]);
            merged.push(phi);
        };
        into_join(&mut self.s.m, i1, hit.hit, fls);
        into_join(&mut self.s.m, f32t, hit.t, no_t);
        into_join(&mut self.s.m, f32t, hit.u, no_t);
        into_join(&mut self.s.m, f32t, hit.v, no_t);
        into_join(&mut self.s.m, i32t, hit.front, zero);
        into_join(&mut self.s.m, i32t, hit.instance_id, zero);
        into_join(&mut self.s.m, i32t, hit.instance_index, zero);
        into_join(&mut self.s.m, i32t, hit.geometry, zero);
        into_join(&mut self.s.m, i32t, hit.primitive, zero);
        self.cur = join;
        // (the guard's lanes only: the others keep the register they had)
        let pairs: Vec<(V, V)> = merged
            .iter()
            .map(|&value| {
                let outside = if self.s.m.type_of(value) == f32t { no_t } else { zero };
                (value, outside)
            })
            .collect();
        let out = self.end_guarded(gate, &pairs);
        let [h, t, u, v, front] = [out[0], out[1], out[2], out[3], out[4]];
        let one = self.s.m.i32(1);
        let front_bit = self.s.m.cmp(self.cur, pred::NE, front, zero);
        let kind = self.hit_kind(self.cur, front_bit);
        for &(reg, meaning) in site.outputs {
            let value = match meaning {
                Meaning::Hit | Meaning::Instance => self.s.m.select(self.cur, h, one, zero),
                Meaning::Zero => zero,
                Meaning::T => self.as_int(t),
                Meaning::HitKind => {
                    let entry = inst.read(Reg::V(reg)).ok_or("an unread output register")?;
                    let entry = self.i32_of(entry)?;
                    self.s.m.select(self.cur, h, kind, entry)
                }
                Meaning::CommittedTOrEntry => {
                    let entry = inst.read(Reg::V(reg)).ok_or("an unread output register")?;
                    let entry = self.i32_of(entry)?;
                    let got = self.as_int(t);
                    self.s.m.select(self.cur, h, got, entry)
                }
                Meaning::BaryI | Meaning::BaryJ => {
                    let entry = inst.read(Reg::V(reg)).ok_or("an unread output register")?;
                    let entry = self.i32_of(entry)?;
                    let got = self.as_int(if meaning == Meaning::BaryI { u } else { v });
                    self.s.m.select(self.cur, h, got, entry)
                }
            };
            self.write_placed(inst, Reg::V(reg), value, guard);
        }
        Ok(())
    }

    /// One dword of the structure buffer at `byte`, as the shader reads it.
    fn soft_dword(&mut self, block: usize, h: V, byte: V) -> V {
        let i32t = self.s.t.i32;
        let undef = self.s.m.undef(i32t);
        let (mask, align) = (self.s.m.i8(0x1), self.s.m.i32(4));
        let loaded = self.s.op(block, "rawBufferLoad.i32", Attr::ReadOnly, self.s.t.res_ret, 139, &[h, byte, undef, mask, align]);
        self.s.m.extract(block, loaded, 0)
    }

    /// The float at `byte` of the structure buffer.
    fn soft_float(&mut self, block: usize, h: V, byte: V) -> V {
        let d = self.soft_dword(block, h, byte);
        self.as_float(d)
    }

    /// The walk of our structure ([`RayMode::Software`]), in `self.cur`.
    ///
    /// The buffer: four header dwords (node count, triangle count, root, 0), then eight dwords
    /// a node, then eleven a triangle ([`SOFT_HEADER_DWORDS`], `compat::rt`'s layout). The ray
    /// tests the root box with the slabs, then walks every triangle, keeping the nearest hit;
    /// an any-hit ray stops at the first. That is the answer the CPU's `SoftBvh::trace` gives.
    fn soft_trace(&mut self, h: V, origin: [V; 3], direction: [V; 3], tmin: V, tmax: V, any_hit: bool) -> SoftHit {
        let (i32t, f32t) = (self.s.t.i32, self.s.t.f32);
        let c = self.cur;
        let (zero, one) = (self.s.m.i32(0), self.s.m.i32(1));
        let (no_t, zero_f, one_f) = (self.s.m.f32(0), self.s.m.f32(0), self.s.m.f32(1.0f32.to_bits()));
        // Where the triangles start: the header, then eight dwords a node.
        let (four, eight_n, header_bytes) = (
            self.s.m.i32(4),
            self.s.m.i32(SOFT_NODE_DWORDS),
            self.s.m.i32(SOFT_HEADER_DWORDS * 4),
        );
        let nodes = self.soft_dword(c, h, zero);
        let triangles = self.soft_dword(c, h, four);
        let node_dwords = self.s.m.bin(c, Bin::Mul, nodes, eight_n);
        let node_bytes = self.s.m.bin(c, Bin::Mul, node_dwords, four);
        let base = self.s.m.bin(c, Bin::Add, node_bytes, header_bytes);
        // The root box: six floats right after the header.
        let mut corners = [zero_f; 6];
        for (k, b) in corners.iter_mut().enumerate() {
            let byte = self.s.m.i32(SOFT_HEADER_DWORDS * 4 + 4 * k as u32);
            *b = self.soft_float(c, h, byte);
        }
        // The slabs: near and far along the ray, and the axes it runs parallel to (which
        // constrain nothing when the origin is inside them).
        let mut near = self.s.m.f32(f32::NEG_INFINITY.to_bits());
        let mut far = self.s.m.f32(f32::INFINITY.to_bits());
        let mut lost = zero;
        for axis in 0..3 {
            let (low, high) = (corners[axis], corners[axis + 3]);
            let (o, d) = (origin[axis], direction[axis]);
            let par = self.s.m.cmp(c, pred::OEQ, d, zero_f);
            let below = self.s.m.cmp(c, pred::OLT, o, low);
            let above = self.s.m.cmp(c, pred::OGT, o, high);
            let outside = self.s.m.bin(c, Bin::Or, below, above);
            let bad = self.s.m.bin(c, Bin::And, par, outside);
            lost = self.s.m.select(c, bad, one, lost);
            // (a float division: `binary.f32` carries the shared Div code)
            let inv = self.s.op(c, "binary.f32", Attr::ReadNone, f32t, 3, &[one_f, d]);
            let out_low = self.s.m.bin(c, Bin::Sub, low, o);
            let out_high = self.s.m.bin(c, Bin::Sub, high, o);
            let t0 = self.s.m.bin(c, Bin::Mul, out_low, inv);
            let t1 = self.s.m.bin(c, Bin::Mul, out_high, inv);
            let swap = self.s.m.cmp(c, pred::OLT, t0, t1);
            let (lo_t, hi_t) = (self.s.m.select(c, swap, t0, t1), self.s.m.select(c, swap, t1, t0));
            let nearer = self.s.m.cmp(c, pred::OLT, near, lo_t);
            near = self.s.m.select(c, nearer, lo_t, near);
            let farther = self.s.m.cmp(c, pred::OLT, hi_t, far);
            far = self.s.m.select(c, farther, hi_t, far);
        }
        let behind = self.s.m.cmp(c, pred::OLT, far, zero_f);
        let empty = self.s.m.cmp(c, pred::OLT, far, near);
        let beyond = self.s.m.cmp(c, pred::OLT, tmax, near);
        let before = self.s.m.cmp(c, pred::OLT, far, tmin);
        let mut miss = self.s.m.bin(c, Bin::Or, behind, empty);
        miss = self.s.m.bin(c, Bin::Or, miss, beyond);
        miss = self.s.m.bin(c, Bin::Or, miss, before);
        let miss = self.s.m.cmp(c, pred::NE, miss, zero);
        // The triangle walk: `i` runs over the count, `best` keeps the nearest hit.
        let (header, body, done) = (self.s.m.new_block(), self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(miss, done, header));
        self.cur = header;
        let i = self.s.m.phi(header, i32t);
        let best = self.s.m.phi(header, f32t);
        let best_i = self.s.m.phi(header, i32t);
        let found = self.s.m.phi(header, i32t);
        let best_u = self.s.m.phi(header, f32t);
        let best_v = self.s.m.phi(header, f32t);
        let front = self.s.m.phi(header, i32t);
        let any = self.s.m.i32(u32::from(any_hit));
        let in_range = self.s.m.cmp(header, pred::IULT, i, triangles);
        let stall = self.s.m.bin(header, Bin::Mul, found, any);
        let stalled = self.s.m.cmp(header, pred::NE, stall, zero);
        let no = self.s.m.bool(false);
        let ok = self.s.m.select(header, stalled, no, in_range);
        self.s.m.terminate(header, Term::CondBr(ok, body, done));
        self.cur = body;
        // The triangle: nine floats, then two ids.
        let stride = self.s.m.i32(SOFT_TRIANGLE_DWORDS * 4);
        let ahead = self.s.m.bin(body, Bin::Mul, i, stride);
        let at = self.s.m.bin(body, Bin::Add, base, ahead);
        let mut f = [zero_f; 9];
        for (k, v) in f.iter_mut().enumerate() {
            let step = self.s.m.i32(4 * k as u32);
            let byte = self.s.m.bin(body, Bin::Add, at, step);
            *v = self.soft_float(body, h, byte);
        }
        let (p0, p1, p2) = ([f[0], f[1], f[2]], [f[3], f[4], f[5]], [f[6], f[7], f[8]]);
        let e1 = sub3(&mut self.s.m, body, p1, p0);
        let e2 = sub3(&mut self.s.m, body, p2, p0);
        let pvec = cross3(&mut self.s.m, body, direction, e2);
        let det = dot3(&mut self.s.m, body, e1, pvec);
        let inv = self.s.op(body, "binary.f32", Attr::ReadNone, f32t, 3, &[one_f, det]);
        let tvec = sub3(&mut self.s.m, body, origin, p0);
        let dp = dot3(&mut self.s.m, body, tvec, pvec);
        let u = self.s.m.bin(body, Bin::Mul, dp, inv);
        let qvec = cross3(&mut self.s.m, body, tvec, e1);
        let vp = dot3(&mut self.s.m, body, direction, qvec);
        let v = self.s.m.bin(body, Bin::Mul, vp, inv);
        let tp = dot3(&mut self.s.m, body, e2, qvec);
        let t = self.s.m.bin(body, Bin::Mul, tp, inv);
        // (both faces count, as DXR's default does: a hit reports its face instead)
        let uv = self.s.m.bin(body, Bin::Add, u, v);
        let checks = [
            self.s.m.cmp(body, pred::UGE, u, zero_f),
            self.s.m.cmp(body, pred::OLE, u, one_f),
            self.s.m.cmp(body, pred::UGE, v, zero_f),
            self.s.m.cmp(body, pred::OLE, uv, one_f),
            self.s.m.cmp(body, pred::OGT, t, zero_f),
            self.s.m.cmp(body, pred::OGE, t, tmin),
            self.s.m.cmp(body, pred::OLE, t, tmax),
            self.s.m.cmp(body, pred::OLT, t, best),
            self.s.m.cmp(body, pred::OLT, t, far),
        ];
        let mut hit = checks[0];
        for check in &checks[1..] {
            hit = self.s.m.bin(body, Bin::And, hit, *check);
        }
        // (a NaN in any of those comparisons is false: a ray that touches nothing takes nothing)
        let next_i = self.s.m.bin(body, Bin::Add, i, one);
        let next_best = self.s.m.select(body, hit, t, best);
        let next_at = self.s.m.select(body, hit, i, best_i);
        let next_found = self.s.m.select(body, hit, one, found);
        let next_u = self.s.m.select(body, hit, u, best_u);
        let next_v = self.s.m.select(body, hit, v, best_v);
        let forward = self.s.m.cmp(body, pred::OGT, det, zero_f);
        let back = self.s.m.i32(0xFF);
        let faces_forward = self.s.m.select(body, forward, one, back);
        let next_front = self.s.m.select(body, hit, faces_forward, front);
        self.s.m.terminate(body, Term::Br(header));
        self.s.m.set_phi(i, vec![(zero, c), (next_i, body)]);
        let inf = self.s.m.f32(f32::INFINITY.to_bits());
        self.s.m.set_phi(best, vec![(inf, c), (next_best, body)]);
        self.s.m.set_phi(best_i, vec![(zero, c), (next_at, body)]);
        self.s.m.set_phi(found, vec![(zero, c), (next_found, body)]);
        self.s.m.set_phi(best_u, vec![(zero_f, c), (next_u, body)]);
        self.s.m.set_phi(best_v, vec![(zero_f, c), (next_v, body)]);
        self.s.m.set_phi(front, vec![(zero, c), (next_front, body)]);
        // What the walk kept, at the exit: the header does not dominate it, so each value
        // comes through a phi of its own.
        self.cur = done;
        let at_done = |m: &mut crate::emit::bitcode::Module, ty, inside, outside| {
            let phi = m.phi(done, ty);
            m.set_phi(phi, vec![(inside, header), (outside, c)]);
            phi
        };
        let found_out = at_done(&mut self.s.m, i32t, found, zero);
        let best_out = at_done(&mut self.s.m, f32t, best, no_t);
        let at_out = at_done(&mut self.s.m, i32t, best_i, zero);
        let u_out = at_done(&mut self.s.m, f32t, best_u, zero_f);
        let v_out = at_done(&mut self.s.m, f32t, best_v, zero_f);
        let front_out = at_done(&mut self.s.m, i32t, front, zero);
        let stride_now = self.s.m.i32(SOFT_TRIANGLE_DWORDS * 4);
        let ahead = self.s.m.bin(done, Bin::Mul, at_out, stride_now);
        let tri_at = self.s.m.bin(done, Bin::Add, base, ahead);
        let ids_at = self.s.m.i32(4 * 9);
        let id_byte = self.s.m.bin(done, Bin::Add, tri_at, ids_at);
        let id_high_byte = self.s.m.bin(done, Bin::Add, id_byte, four);
        let instance_id = self.soft_dword(done, h, id_byte);
        let instance_geometry = self.soft_dword(done, h, id_high_byte);
        // (the header's phis are the body's back edge's values, which are still in scope)
        let _ = (i, next_i);
        SoftHit {
            hit: self.s.m.cmp(done, pred::NE, found_out, zero),
            t: best_out,
            u: u_out,
            v: v_out,
            front: front_out,
            instance_id,
            instance_index: instance_id,
            geometry: instance_geometry,
            primitive: at_out,
        }
    }

    /// The value of output `reg` with this meaning after the query: `hit` and the committed
    /// The value of output `reg` with this meaning after the query: `hit` and the committed
    /// t (when the site gives it), the register's value at E read from `inst`.
    fn output(&mut self, inst: &Inst, reg: u8, meaning: Meaning, hit: V, t: Option<V>) -> Result<V, Why> {
        let (one, zero) = (self.s.m.i32(1), self.s.m.i32(0));
        Ok(match meaning {
            Meaning::Hit => self.s.m.select(self.cur, hit, one, zero),
            Meaning::Zero => zero,
            Meaning::CommittedTOrEntry => {
                let entry = inst.read(Reg::V(reg)).ok_or("an unread committed-t output")?;
                let entry = self.i32_of(entry)?;
                let t = t.ok_or("a committed-t output without the query's t")?;
                let t = self.as_int(t);
                self.s.m.select(self.cur, hit, t, entry)
            }
            _ => return Err("an output a query without a candidate body cannot give"),
        })
    }

    /// The query of site `s` in the lanes `guard` lets through ([`Traced`]). Ends in a block
    /// of its own (`self.cur`).
    fn ray_query(&mut self, inst: &Inst, s: Synthetic, site: &sites::Site, guard: Option<V>) -> Result<Traced, Why> {
        let Ray { handle, tmax, origin, direction, tmin, clamp_tmin, ray: _ } = self.site_ray(inst, s, site, true)?;
        let (i1, i32t, f32t) = (self.s.t.i1, self.s.t.i32, self.s.t.f32);
        let fls = self.s.m.bool(false);
        let no_t = self.s.m.f32(0);
        let gate = self.begin_guarded(guard);
        let c = self.cur;
        let (valid, tmin) = self.ray_valid(tmin, clamp_tmin, tmax, origin, direction);
        let (trace, walk, done, join) =
            (self.s.m.new_block(), self.s.m.new_block(), self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(valid, trace, join));
        let flags = self.s.m.i32(site.flags | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES);
        let rq = self.s.op(trace, "allocateRayQuery", Attr::NoUnwind, i32t, 178, &[flags]);
        let mask = self.s.m.i32(site.mask);
        emit_trace_ray_inline(&mut self.s, trace, rq, handle, flags, mask, origin, tmin, direction, tmax);
        self.s.m.terminate(trace, Term::Br(walk));
        // Every candidate is an opaque triangle: nothing to decide between the steps.
        let more = self.s.op(walk, "rayQuery_Proceed.i1", Attr::NoUnwind, i1, 180, &[rq]);
        self.s.m.terminate(walk, Term::CondBr(more, walk, done));
        let status = self.s.op(done, "rayQuery_StateScalar.i32", Attr::ReadOnly, i32t, 184, &[rq]);
        // (COMMITTED_TRIANGLE_HIT)
        let one = self.s.m.i32(1);
        let hit = self.s.m.cmp(done, pred::EQ, status, one);
        // (CommittedRayT)
        let t = site.needs_t().then(|| self.s.op(done, "rayQuery_StateScalar.f32", Attr::ReadOnly, f32t, 200, &[rq]));
        self.s.m.terminate(done, Term::Br(join));
        self.cur = join;
        let phi = self.s.m.phi(join, i1);
        self.s.m.set_phi(phi, vec![(hit, done), (fls, c)]);
        let mut values = vec![(phi, fls)];
        if let Some(t) = t {
            let phi_t = self.s.m.phi(join, f32t);
            self.s.m.set_phi(phi_t, vec![(t, done), (no_t, c)]);
            values.push((phi_t, no_t));
        }
        let out = self.end_guarded(gate, &values);
        Ok(Traced { hit: out[0], t: t.map(|_| out[1]) })
    }

    /// The structure site `s` traces against and its ray, as `inst` (at E) reads them.
    ///
    /// `hardware`: the handle is a structure view. Otherwise it is a plain buffer (our own
    /// structure, [`RayMode::Software`]).
    fn site_ray(&mut self, inst: &Inst, s: Synthetic, site: &sites::Site, hardware: bool) -> Result<Ray, Why> {
        let k = sites::view_slot(s.site).ok_or("a ray-query site not in the table")?;
        if k >= u32::from(RTAS_VIEWS) {
            return Err("more structure views in a program than structure slots");
        }
        // The structure the site's view names: the host's, bound at `t<SLOT_RTAS + k>`; the
        // user-data dword tells the host which view that is.
        let (slot, dword) = self.rtas_view(site.view)?;
        self.host_word(RootType::Other(USER_RTAS + k), slot, dword);
        let handle = if hardware {
            self.s.rtas_handle(SLOT_RTAS + k as u8)
        } else {
            self.s.root_srv_handle(SLOT_RTAS + k as u8)
        };
        let mut bits = Vec::with_capacity(8);
        for &r in &site.ray {
            let v = inst.read(Reg::V(r)).ok_or("an unread ray register")?;
            bits.push(self.i32_of(v)?);
        }
        let tmin_bits = match site.tmin {
            Tmin::Const(f) => self.s.m.i32(f.to_bits()),
            Tmin::Reg { reg, .. } => {
                let v = inst.read(Reg::V(reg)).ok_or("an unread t min register")?;
                self.i32_of(v)?
            }
        };
        let clamp_tmin = !matches!(site.tmin, Tmin::Const(f) if !f.is_nan() && f >= 0.0 && !f.is_sign_negative());
        bits.push(tmin_bits);
        let x: Vec<V> = bits.iter().map(|&b| self.as_float(b)).collect();
        Ok(Ray {
            handle,
            tmax: x[0],
            origin: [x[1], x[2], x[3]],
            direction: [x[4], x[5], x[6]],
            tmin: x[7],
            clamp_tmin,
            // (as samples keep it: origin, direction, t min, t max)
            ray: [bits[1], bits[2], bits[3], bits[4], bits[5], bits[6], bits[7], bits[0]],
        })
    }

    /// Whether the ray is valid (every input ordered, `max(tmin, 0.0) <= tmax`), along with
    /// non-negative `tmin` so `0.0 <= TMin <= TMax` holds unconditionally (in `self.cur`).
    fn ray_valid(&mut self, tmin: V, clamp_tmin: bool, tmax: V, origin: [V; 3], direction: [V; 3]) -> (V, V) {
        emit_ray_valid(&mut self.s, self.cur, tmin, clamp_tmin, tmax, origin, direction)
    }

    /// The root parameter slot and table dword of the structure view the scalar load at
    /// `offset` reads (as `Self::view_address` takes it).
    fn rtas_view(&mut self, offset: usize) -> Result<(u8, u32), Why> {
        let at = self
            .x
            .p
            .blocks
            .iter()
            .enumerate()
            .find_map(|(b, block)| block.insts.iter().position(|i| i.machine.offset == offset).map(|i| (b, i)))
            .ok_or("a ray-query site's structure view load is gone")?;
        let a = self.scalar.get(&at).copied().ok_or("an untracked structure view load")?;
        let rp = *self.x.native.layout.get(a.param).ok_or("a structure view not in a table")?;
        if rp.root != RootType::Table || a.dynamic.is_some() || a.offset % 32 != 0 {
            return Err("a structure view not at a fixed place of a table");
        }
        Ok((rp.slot, a.offset / 4))
    }

    /// A site with a candidate body, at E: allocates its query and traces the ray in the
    /// lanes of the guard whose ray is valid; diagnostics builds count them.
    fn ray_trace(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic, site: &sites::Site) -> Result<(), Why> {
        let guard = self.guard(b, i)?;
        let Ray { handle, tmax, origin, direction, tmin, clamp_tmin, mut ray } = self.site_ray(inst, s, site, true)?;
        let i32t = self.s.t.i32;
        let c = self.cur;
        let flags = self.s.m.i32(site.flags | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES);
        let rq = self.s.op(c, "allocateRayQuery", Attr::NoUnwind, i32t, 178, &[flags]);
        let (valid, tmin) = self.ray_valid(tmin, clamp_tmin, tmax, origin, direction);
        ray[6] = self.as_int(tmin);
        let traced = match guard {
            Some(g) => self.s.m.bin(c, Bin::And, g, valid),
            None => valid,
        };
        let (trace, join) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(traced, trace, join));
        let mask = self.s.m.i32(site.mask);
        emit_trace_ray_inline(&mut self.s, trace, rq, handle, flags, mask, origin, tmin, direction, tmax);
        if sites::counted() {
            self.body_count(trace, s, 0);
        }
        self.s.m.terminate(trace, Term::Br(join));
        self.cur = join;
        self.ray_queries.insert(s.site, OpenQuery { rq, traced, ray });
        Ok(())
    }

    /// The query of a site with a candidate body (its [`Kind::Trace`] came first: E
    /// dominates the loop).
    fn open_query(&self, s: Synthetic) -> Result<(V, V, [V; 8]), Why> {
        let q = self.ray_queries.get(&s.site).ok_or("a ray query used before its trace")?;
        Ok((q.rq, q.traced, q.ray))
    }

    /// At the loop head: the proceed flag, 1 where the query has a candidate (in the lanes
    /// that traced), else 0, in every lane; diagnostics builds count the candidates.
    fn ray_proceed(&mut self, inst: &Inst, s: Synthetic) -> Result<(), Why> {
        let (rq, traced, _) = self.open_query(s)?;
        let (i1, i32t) = (self.s.t.i1, self.s.t.i32);
        let c = self.cur;
        let (step, join) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(traced, step, join));
        let more = self.s.op(step, "rayQuery_Proceed.i1", Attr::NoUnwind, i1, 180, &[rq]);
        let fls = self.s.m.bool(false);
        let mut into = vec![(fls, c), (more, step)];
        if sites::counted() {
            let count = self.s.m.new_block();
            self.s.m.terminate(step, Term::CondBr(more, count, join));
            self.body_count(count, s, 1);
            self.s.m.terminate(count, Term::Br(join));
            into.push((more, count));
        } else {
            self.s.m.terminate(step, Term::Br(join));
        }
        self.cur = join;
        let phi = self.s.m.phi(join, i1);
        self.s.m.set_phi(phi, into);
        let flag = self.s.m.cast(join, Cast::ZExt, phi, i32t);
        self.write_placed(inst, s.proceed(), flag, None);
        Ok(())
    }

    /// The field registers' values from the query's getters (`committed`: the committed
    /// hit's, else the candidate's), in [`sites::Field::slot`] order, in block `c`.
    fn query_fields(&mut self, c: usize, rq: V, committed: bool) -> Vec<V> {
        let i32t = self.s.t.i32;
        // (Candidate / Committed InstanceID, InstanceContributionToHitGroupIndex,
        // InstanceIndex, GeometryIndex, PrimitiveIndex)
        let ops: [(u32, u32); 5] = [(202, 208), (214, 215), (201, 207), (203, 209), (204, 210)];
        let mut out = Vec::with_capacity(ops.len());
        for (slot, &(candidate, commit)) in ops.iter().enumerate() {
            let op = if committed { commit } else { candidate };
            let mut v = self.s.op(c, "rayQuery_StateScalar.i32", Attr::ReadOnly, i32t, op, &[rq]);
            if slot == 3 {
                // (the geometry's word holds its index from bit 8)
                let eight = self.s.m.i32(8);
                v = self.s.m.bin(c, Bin::Shl, v, eight);
            }
            out.push(v);
        }
        out
    }

    /// The triangle's barycentrics (`committed`: the committed hit's), in block `c`.
    fn query_barycentrics(&mut self, c: usize, rq: V, committed: bool) -> [V; 2] {
        let f32t = self.s.t.f32;
        let op = if committed { 194 } else { 193 };
        let (i, j) = (self.s.m.i8(0), self.s.m.i8(1));
        let bi = self.s.op(c, "rayQuery_StateVector.f32", Attr::ReadOnly, f32t, op, &[rq, i]);
        let bj = self.s.op(c, "rayQuery_StateVector.f32", Attr::ReadOnly, f32t, op, &[rq, j]);
        [bi, bj]
    }

    /// The hit kind of a triangle hit: 0xFE front face, 0xFF back face.
    fn hit_kind(&mut self, c: usize, front: V) -> V {
        let (f, k) = (self.s.m.i32(0xFE), self.s.m.i32(0xFF));
        self.s.m.select(c, front, f, k)
    }

    /// At P', under the guard: the candidate registers and the candidate's field registers.
    fn ray_candidate(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic, site: &sites::Site) -> Result<(), Why> {
        let body = site.body.as_ref().ok_or("a candidate at a site without a body")?;
        let (rq, _, _) = self.open_query(s)?;
        let (i1, f32t) = (self.s.t.i1, self.s.t.f32);
        let guard = self.guard(b, i)?;
        let gate = self.begin_guarded(guard);
        let c = self.cur;
        let zero = self.s.m.i32(0);
        let t = self.s.op(c, "rayQuery_StateScalar.f32", Attr::ReadOnly, f32t, 199, &[rq]);
        let front = self.s.op(c, "rayQuery_StateScalar.i1", Attr::ReadOnly, i1, 191, &[rq]);
        let bary = body
            .candidates
            .iter()
            .any(|o| matches!(o.1, Meaning::BaryI | Meaning::BaryJ))
            .then(|| self.query_barycentrics(c, rq, false));
        let mut regs = Vec::new();
        let mut values = Vec::new();
        for &(reg, meaning) in body.candidates {
            let v = match meaning {
                Meaning::T => self.as_int(t),
                Meaning::HitKind => self.hit_kind(c, front),
                Meaning::Hit | Meaning::Instance => self.s.m.i32(1),
                Meaning::BaryI | Meaning::BaryJ => {
                    let [bi, bj] = bary.ok_or("barycentrics not read")?;
                    self.as_int(if meaning == Meaning::BaryI { bi } else { bj })
                }
                Meaning::Zero => zero,
                Meaning::CommittedTOrEntry => return Err("a candidate register the query cannot give"),
            };
            regs.push(Reg::V(reg));
            values.push((v, zero));
        }
        for (reg, v) in s.candidate_fields().into_iter().zip(self.query_fields(c, rq, false)) {
            regs.push(reg);
            values.push((v, zero));
        }
        let out = self.end_guarded(gate, &values);
        for (reg, v) in regs.into_iter().zip(out) {
            self.write_placed(inst, reg, v, guard);
        }
        Ok(())
    }

    /// At J: `CommitNonOpaqueTriangleHit` where the decision register holds the commit
    /// value, under J's guard; diagnostics builds count the commits.
    fn ray_commit(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic, site: &sites::Site) -> Result<(), Why> {
        let body = site.body.as_ref().ok_or("a commit at a site without a body")?;
        let (rq, _, _) = self.open_query(s)?;
        let void = self.s.t.void;
        let guard = self.guard(b, i)?;
        let d = inst.read(Reg::V(body.decision)).ok_or("an unread decision register")?;
        let d = self.i32_of(d)?;
        let c = self.cur;
        let (p, value) = match body.commit {
            sites::Commit::Eq(k) => (pred::EQ, k),
            sites::Commit::Ne(k) => (pred::NE, k),
        };
        let want = self.s.m.i32(value);
        let yes = self.s.m.cmp(c, p, d, want);
        let yes = match guard {
            Some(g) => self.s.m.bin(c, Bin::And, g, yes),
            None => yes,
        };
        let (commit, join) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(yes, commit, join));
        self.s.op(commit, "rayQuery_CommitNonOpaqueTriangleHit", Attr::NoUnwind, void, 182, &[rq]);
        if sites::counted() {
            self.body_count(commit, s, 2);
        }
        self.s.m.terminate(commit, Term::Br(join));
        self.cur = join;
        Ok(())
    }

    /// At X', under the guard: the outputs and the committed field registers from the
    /// committed hit, in lanes that traced; a miss elsewhere. Diagnostics builds count the
    /// hits and keep samples of them.
    fn ray_committed(&mut self, inst: &Inst, b: usize, i: usize, s: Synthetic, site: &sites::Site) -> Result<(), Why> {
        let (rq, traced, ray) = self.open_query(s)?;
        let (i1, i32t, f32t) = (self.s.t.i1, self.s.t.i32, self.s.t.f32);
        let guard = self.guard(b, i)?;
        let c = self.cur;
        let run = match guard {
            Some(g) => self.s.m.bin(c, Bin::And, g, traced),
            None => traced,
        };
        let gate = self.begin_guarded(Some(run));
        let d = self.cur;
        let status = self.s.op(d, "rayQuery_StateScalar.i32", Attr::ReadOnly, i32t, 184, &[rq]);
        // (COMMITTED_TRIANGLE_HIT)
        let one = self.s.m.i32(1);
        let hit = self.s.m.cmp(d, pred::EQ, status, one);
        let t = self.s.op(d, "rayQuery_StateScalar.f32", Attr::ReadOnly, f32t, 200, &[rq]);
        let front = self.s.op(d, "rayQuery_StateScalar.i1", Attr::ReadOnly, i1, 192, &[rq]);
        let needs_bary = site.outputs.iter().any(|o| matches!(o.1, Meaning::BaryI | Meaning::BaryJ));
        let bary = needs_bary.then(|| self.query_barycentrics(d, rq, true));
        let fields = self.query_fields(d, rq, true);
        // (for the samples: the geometry index itself)
        let geometry = self.s.op(d, "rayQuery_StateScalar.i32", Attr::ReadOnly, i32t, 209, &[rq]);
        let (fls, zero, no_t) = (self.s.m.bool(false), self.s.m.i32(0), self.s.m.f32(0));
        let mut values = vec![(hit, fls), (t, no_t), (front, fls), (geometry, zero)];
        values.extend(bary.iter().flatten().map(|&v| (v, no_t)));
        values.extend(fields.iter().map(|&v| (v, zero)));
        let out = self.end_guarded(gate, &values);
        let j = self.cur;
        let (hit, t, front, geometry) = (out[0], self.as_int(out[1]), out[2], out[3]);
        let bary: Vec<V> = out[4..4 + 2 * usize::from(needs_bary)].iter().map(|&v| self.as_int(v)).collect();
        let fields: Vec<V> = out[4 + 2 * usize::from(needs_bary)..].iter().map(|&v| self.s.m.select(j, hit, v, zero)).collect();
        let kind = self.hit_kind(j, front);
        let (mut regs, mut vals) = (Vec::new(), Vec::new());
        for &(reg, meaning) in site.outputs {
            let at_e = |l: &mut Self| -> Result<V, Why> {
                let v = inst.read(Reg::V(reg)).ok_or("an unread output register")?;
                l.i32_of(v)
            };
            let v = match meaning {
                Meaning::Hit | Meaning::Instance => self.s.m.select(j, hit, one, zero),
                Meaning::Zero => zero,
                Meaning::CommittedTOrEntry => {
                    let e = at_e(self)?;
                    self.s.m.select(j, hit, t, e)
                }
                Meaning::HitKind => {
                    let e = at_e(self)?;
                    self.s.m.select(j, hit, kind, e)
                }
                Meaning::BaryI | Meaning::BaryJ => {
                    let e = at_e(self)?;
                    let v = bary[usize::from(meaning == Meaning::BaryJ)];
                    self.s.m.select(j, hit, v, e)
                }
                Meaning::T => return Err("an output the committed hit cannot give"),
            };
            regs.push(Reg::V(reg));
            vals.push(v);
        }
        regs.extend(s.committed_fields());
        vals.extend(fields.iter().copied());
        if sites::counted() {
            let (count, after) = (self.s.m.new_block(), self.s.m.new_block());
            self.s.m.terminate(j, Term::CondBr(hit, count, after));
            self.body_count(count, s, 3);
            self.s.m.terminate(count, Term::Br(after));
            self.cur = after;
            if s.site < SAMPLE_SITES {
                let front = self.s.m.cast(after, Cast::ZExt, front, i32t);
                let [index, id, primitive] = [fields[2], fields[0], fields[4]];
                let geometry = self.s.m.select(after, hit, geometry, zero);
                let none = self.s.m.i32(0);
                let record: Vec<V> =
                    ray.iter().copied().chain([t, index, id, geometry, primitive, front, none, none]).collect();
                self.body_sample(s, hit, &record);
            }
        }
        for (reg, v) in regs.into_iter().zip(vals) {
            self.write_placed(inst, reg, v, guard);
        }
        Ok(())
    }

    /// Adds 1 to cell `cell` of site `s`'s counts, in block `block`.
    fn body_count(&mut self, block: usize, s: Synthetic, cell: u32) {
        let i32t = self.s.t.i32;
        let h = self.s.root_uav_handle(SLOT_RT_COUNTS);
        let (zero, one) = (self.s.m.i32(0), self.s.m.i32(1));
        let byte = self.s.m.i32((s.site * 4 + cell) * 4);
        let iu = self.s.m.undef(i32t);
        self.s.op(block, "atomicBinOp.i32", Attr::NoUnwind, i32t, 78, &[h, zero, byte, iu, iu, one]);
    }

    /// A site with a candidate body, at X': where it hit, the lane's sample ([`SAMPLES_AT`])
    /// if it is among the first: `record` (the ray, the committed hit's t, instance index,
    /// instance ID, geometry, primitive and front face, two dwords 0).
    fn body_sample(&mut self, s: Synthetic, hit: V, record: &[V]) {
        let (i32t, void) = (self.s.t.i32, self.s.t.void);
        let c = self.cur;
        let area = SAMPLES_AT + s.site * SITE_SAMPLES;
        let (take, store, join) = (self.s.m.new_block(), self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(c, Term::CondBr(hit, take, join));
        let h = self.s.root_uav_handle(SLOT_RT_COUNTS);
        let (iu, zero, one, four) = (self.s.m.undef(i32t), self.s.m.i32(0), self.s.m.i32(1), self.s.m.i32(4));
        let counter = self.s.m.i32(area * 4);
        let n = self.s.op(take, "atomicBinOp.i32", Attr::NoUnwind, i32t, 78, &[h, zero, counter, iu, iu, one]);
        let limit = self.s.m.i32(SAMPLES_KEPT);
        let room = self.s.m.cmp(take, pred::IULT, n, limit);
        self.s.m.terminate(take, Term::CondBr(room, store, join));
        let stride = self.s.m.i32(SAMPLE_DWORDS);
        let first = self.s.m.i32(area + 1);
        let at = self.s.m.bin(store, Bin::Mul, n, stride);
        let at = self.s.m.bin(store, Bin::Add, first, at);
        let at = self.s.m.bin(store, Bin::Mul, at, four);
        let (mask, align) = (self.s.m.i8(0xF), self.s.m.i32(4));
        for (q, quad) in record.chunks(4).enumerate() {
            let off = self.s.m.i32(16 * q as u32);
            let byte = self.s.m.bin(store, Bin::Add, at, off);
            let mut args = vec![h, byte, iu];
            args.extend(quad);
            args.extend([mask, align]);
            self.s.op(store, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &args);
        }
        self.s.m.terminate(store, Term::Br(join));
        self.cur = join;
    }
}

#[cfg(test)]
thread_local! {
    static RECORDED_TRACE_TMIN: std::cell::RefCell<Option<(V, V, Vec<V>)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
#[test]
fn the_layer_picks_the_ray_mode() {
    let was = host_ray_mode();
    set_host_ray_mode(RayMode::Miss);
    assert_eq!(host_ray_mode(), RayMode::Miss);
    set_host_ray_mode(RayMode::Hardware);
    assert_eq!(host_ray_mode(), RayMode::Hardware);
    set_host_ray_mode(was);
}

/// Emits `dx.op.rayQuery_TraceRayInline` (op 179) in `block` with `(rq, handle, flags, mask,
/// origin, clamped_tmin, direction, tmax)`.
#[allow(clippy::too_many_arguments)]
fn emit_trace_ray_inline(
    s: &mut crate::emit::shader::Shader,
    block: usize,
    rq: V,
    handle: V,
    flags: V,
    mask: V,
    origin: [V; 3],
    clamped_tmin: V,
    direction: [V; 3],
    tmax: V,
) {
    let mut args = vec![rq, handle, flags, mask];
    args.extend(origin);
    args.push(clamped_tmin);
    args.extend(direction);
    args.push(tmax);
    #[cfg(test)]
    RECORDED_TRACE_TMIN.with(|slot| {
        *slot.borrow_mut() = Some((origin[0], clamped_tmin, args.clone()));
    });
    s.op(block, "rayQuery_TraceRayInline", Attr::NoUnwind, s.t.void, 179, &args);
}

/// Emits DXIL ray-validity checks (`origin`, `direction` ordered, and when `clamp_tmin`
/// is set `tmin` ordered and `select(tmin > 0.0, tmin, 0.0) <= tmax`; otherwise
/// `tmin <= tmax` directly) in block `c`, returning `(valid, non_negative_tmin)`.
fn emit_ray_valid(
    s: &mut crate::emit::shader::Shader,
    c: usize,
    tmin: V,
    clamp_tmin: bool,
    tmax: V,
    origin: [V; 3],
    direction: [V; 3],
) -> (V, V) {
    let (mut valid, clamped_tmin) = if clamp_tmin {
        let tmin_ord = s.m.cmp(c, pred::ORD, tmin, tmin);
        let zero_f = s.m.f32(0);
        // `fcmp ogt(tmin, +0.0)` with `select` guarantees `-0.0`, negative subnormals,
        // and NaN produce canonical `+0.0` (`0x0000_0000`) across all drivers (some
        // drivers implement DXIL `FMax(0.0, -0.0)` using `maxss` and return `-0.0`).
        let tmin_pos = s.m.cmp(c, pred::OGT, tmin, zero_f);
        let clamped_tmin = s.m.select(c, tmin_pos, tmin, zero_f);
        let in_order = s.m.cmp(c, pred::OLE, clamped_tmin, tmax);
        (s.m.bin(c, Bin::And, tmin_ord, in_order), clamped_tmin)
    } else {
        (s.m.cmp(c, pred::OLE, tmin, tmax), tmin)
    };
    for &v in origin.iter().chain(&direction) {
        let ordered = s.m.cmp(c, pred::ORD, v, v);
        valid = s.m.bin(c, Bin::And, valid, ordered);
    }
    (valid, clamped_tmin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::shader::{Shader, recording};
    use crate::emit::{HostShader, UserData, validator};
    use crate::native::HwStage;

    fn build_ray_valid_shader(clamp_tmin: bool) -> (HostShader, Vec<String>) {
        let (dxil, ops) = recording(|| {
            let mut s = Shader::new(false);
            s.threads = Some([1, 1, 1]);
            s.user_data = 8;
            let b = s.entry;
            let (zero, one) = (s.m.i32(0), s.m.i32(1));
            let (i32t, f32t) = (s.t.i32, s.t.f32);
            let h_ud = s.user_data_handle();
            let h_uav = s.root_uav_handle(0);
            let row0 = s.op(
                b,
                "cbufferLoadLegacy.i32",
                Attr::ReadOnly,
                s.t.cbuf_ret,
                59,
                &[h_ud, zero],
            );
            let row1 = s.op(
                b,
                "cbufferLoadLegacy.i32",
                Attr::ReadOnly,
                s.t.cbuf_ret,
                59,
                &[h_ud, one],
            );
            let mut f = Vec::with_capacity(8);
            for c in 0..4 {
                let v = s.m.extract(b, row0, c);
                f.push(s.m.cast(b, Cast::Bitcast, v, f32t));
            }
            for c in 0..4 {
                let v = s.m.extract(b, row1, c);
                f.push(s.m.cast(b, Cast::Bitcast, v, f32t));
            }
            let (valid, clamped_tmin) =
                emit_ray_valid(&mut s, b, f[0], clamp_tmin, f[1], [f[2], f[3], f[4]], [f[5], f[6], f[7]]);
            let valid_i32 = s.m.select(b, valid, one, zero);
            let clamped_i32 = s.m.cast(b, Cast::Bitcast, clamped_tmin, i32t);
            let (undef, four, mask) = (s.m.undef(i32t), s.m.i32(4), s.m.i8(0xF));
            s.op(
                b,
                "rawBufferStore.i32",
                Attr::NoUnwind,
                s.t.void,
                140,
                &[h_uav, zero, undef, valid_i32, clamped_i32, zero, zero, mask, four],
            );
            s.m.terminate(b, Term::Ret);
            s.finish()
        });
        let user_data = (0..8)
            .map(|i| UserData { index: i, slot: 0, root: RootType::Constants, dword: i })
            .collect();
        let host = HostShader {
            stage: HwStage::Cs,
            dxil,
            user_data,
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: vec![0],
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
        };
        (host, ops)
    }

    #[test]
    fn ray_valid_emits_select_clamp_and_validates() {
        let (mut shader, ops) = build_ray_valid_shader(true);
        assert!(!ops.iter().any(|op| op == "binary.f32"), "must use ogt+select instead of FMax");
        #[cfg(windows)]
        {
            let explicit = validator::Validator::default_path();
            if explicit.is_some() || std::env::var_os("LARP_DXIL").is_some() {
                let mut val = validator::Validator::load(explicit.as_deref())
                    .expect("Windows SDK / LARP_DXIL dxil.dll validator should load");
                val.validate(&mut shader.dxil)
                    .expect("dxil.dll should accept ray_valid shader");
            }
        }
        #[cfg(not(windows))]
        if let Ok(mut val) = validator::Validator::load(None) {
            val.validate(&mut shader.dxil)
                .expect("dxil.dll should accept ray_valid shader");
        }
    }

    #[test]
    fn trace_ray_inline_receives_clamped_tmin_only_when_clamped() {
        for clamp_tmin in [true, false] {
            RECORDED_TRACE_TMIN.with(|slot| *slot.borrow_mut() = None);
            let ((tmin, clamped_tmin, mut container), ops) = recording(|| {
                let mut s = Shader::new(false);
                s.threads = Some([1, 1, 1]);
                s.user_data = 8;
                let b = s.entry;
                let f32t = s.t.f32;
                let (i32t, zero, one) = (s.t.i32, s.m.i32(0), s.m.i32(1));
                let h_ud = s.user_data_handle();
                let row0 =
                    s.op(b, "cbufferLoadLegacy.i32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[h_ud, zero]);
                let raw0 = s.m.extract(b, row0, 0);
                let raw1 = s.m.extract(b, row0, 1);
                let tmin_raw = s.m.cast(b, Cast::Bitcast, raw0, f32t);
                let tmin = if clamp_tmin { tmin_raw } else { s.m.f32(0) };
                let tmax = s.m.cast(b, Cast::Bitcast, raw1, f32t);
                let origin = [s.m.f32(0); 3];
                let direction = [s.m.f32(0), s.m.f32(0), s.m.f32(1.0f32.to_bits())];
                let (valid, clamped_tmin) =
                    emit_ray_valid(&mut s, b, tmin, clamp_tmin, tmax, origin, direction);
                let (trace, exit) = (s.m.new_block(), s.m.new_block());
                s.m.terminate(b, Term::CondBr(valid, trace, exit));
                let handle = s.rtas_handle(0);
                let flags = s.m.i32(RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES);
                let rq = s.op(trace, "allocateRayQuery", Attr::NoUnwind, i32t, 178, &[flags]);
                emit_trace_ray_inline(
                    &mut s,
                    trace,
                    rq,
                    handle,
                    flags,
                    one,
                    origin,
                    clamped_tmin,
                    direction,
                    tmax,
                );
                s.m.terminate(trace, Term::Br(exit));
                s.m.terminate(exit, Term::Ret);
                (tmin, clamped_tmin, s.finish())
            });

            let (_, recorded_tmin, trace_args) = RECORDED_TRACE_TMIN
                .with(|slot| slot.borrow_mut().take())
                .expect("TraceRayInline args recorded");
            // Args after opcode: [0]=rq, [1]=handle, [2]=flags, [3]=mask, [4..7]=origin, [7]=TMin, [8..11]=dir, [11]=TMax
            assert_eq!(trace_args.len(), 12);
            assert_eq!(trace_args[7], clamped_tmin, "TraceRayInline TMin arg (index 7) must be clamped_tmin");
            assert_eq!(recorded_tmin, clamped_tmin);
            if clamp_tmin {
                assert_ne!(clamped_tmin, tmin, "clamped tmin must differ from raw register tmin");
            } else {
                assert_eq!(clamped_tmin, tmin, "non-negative constant tmin stays un-clamped");
            }
            assert!(!ops.iter().any(|op| op == "binary.f32"), "must not emit FMax");
            assert!(!container.is_empty());
            #[cfg(windows)]
            {
                let explicit = validator::Validator::default_path();
                if explicit.is_some() || std::env::var_os("LARP_DXIL").is_some() {
                    let mut val = validator::Validator::load(explicit.as_deref())
                        .expect("Windows SDK / LARP_DXIL dxil.dll validator should load");
                    val.validate(&mut container)
                        .expect("dxil.dll should validate TraceRayInline shader");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn ray_valid_clamps_negative_tmin_and_rejects_nan_or_negative_tmax_on_gpu() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows::Win32::Graphics::Dxgi::*;
        use windows::core::Interface;

        use crate::emit::host::{GPU_TEST_LOCK, Host};

        fn open_device(warp: bool) -> Result<Host, String> {
            let err = |e: windows::core::Error| e.message().to_string();
            // SAFETY: standard DXGI/D3D12 device initialization with valid out pointers.
            unsafe {
                let factory: IDXGIFactory4 =
                    CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err)?;
                let mut device: Option<ID3D12Device> = None;
                if warp {
                    let adapter: IDXGIAdapter = factory.EnumWarpAdapter().map_err(err)?;
                    D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(err)?;
                } else {
                    D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(err)?;
                    if let Some(made) = &device
                        && let Ok(adapter) =
                            factory.EnumAdapterByLuid::<IDXGIAdapter1>(made.GetAdapterLuid())
                        && let Ok(desc) = adapter.GetDesc1()
                        && (desc.Flags & 2 != 0
                            || (desc.VendorId == 0x1414 && desc.DeviceId == 0x8c))
                    {
                        return Err("the default device is the software adapter".to_owned());
                    }
                }
                let device = device.ok_or("no device")?;
                let mut sm =
                    D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
                device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_SHADER_MODEL,
                        (&raw mut sm).cast(),
                        size_of_val(&sm) as u32,
                    )
                    .map_err(err)?;
                if sm.HighestShaderModel.0 < D3D_SHADER_MODEL_6_6.0 {
                    return Err(format!("SM {:#x} only", sm.HighestShaderModel.0));
                }
                Ok(Host { device })
            }
        }

        fn make_buffer(
            device: &ID3D12Device,
            bytes: u64,
            heap: D3D12_HEAP_TYPE,
            state: D3D12_RESOURCE_STATES,
        ) -> ID3D12Resource {
            let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: if heap == D3D12_HEAP_TYPE_DEFAULT {
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
                } else {
                    D3D12_RESOURCE_FLAG_NONE
                },
                ..Default::default()
            };
            let mut r: Option<ID3D12Resource> = None;
            // SAFETY: valid D3D12 resource description and output pointer.
            unsafe {
                device.CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    state,
                    None,
                    &mut r,
                )
            }
            .expect("CreateCommittedResource");
            r.expect("buffer")
        }

        fn transition(
            r: &ID3D12Resource,
            from: D3D12_RESOURCE_STATES,
            to: D3D12_RESOURCE_STATES,
        ) -> D3D12_RESOURCE_BARRIER {
            D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        // SAFETY: borrowed pointer outlived by the command list execution.
                        pResource: unsafe { std::mem::transmute_copy(r) },
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: from,
                        StateAfter: to,
                    }),
                },
            }
        }

        let (shader, _) = build_ray_valid_shader(true);
        let ray_case = |tmin: f32, tmax: f32, origin: [f32; 3], dir: [f32; 3]| -> [u32; 8] {
            [
                tmin.to_bits(),
                tmax.to_bits(),
                origin[0].to_bits(),
                origin[1].to_bits(),
                origin[2].to_bits(),
                dir[0].to_bits(),
                dir[1].to_bits(),
                dir[2].to_bits(),
            ]
        };
        #[derive(Clone, Copy)]
        enum ExpectTmin {
            Any,
            Exact(u32),
            IfValidZero { raw_tmax: u32 },
        }
        let cases: &[(&str, [u32; 8], Option<u32>, ExpectTmin)] = &[
            (
                "negative_tmin_valid_clamps_to_zero",
                ray_case(-1.0, 10.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0),
            ),
            (
                "negative_tmin_negative_tmax_invalid",
                ray_case(-1.0, -0.5, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Exact(0),
            ),
            (
                "nan_tmin_rejected_despite_fmax",
                ray_case(f32::NAN, 10.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "negative_nan_tmin_rejected",
                ray_case(f32::from_bits(0xFFC0_0000), 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "snan_tmin_rejected",
                ray_case(f32::from_bits(0x7F80_0001), 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "nan_tmax_rejected",
                ray_case(0.5, f32::NAN, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Exact(0.5f32.to_bits()),
            ),
            (
                "nan_tmax_negative_tmin_rejected",
                ray_case(-1.0, f32::NAN, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Exact(0),
            ),
            (
                "snan_tmax_rejected",
                ray_case(0.5, f32::from_bits(0x7F80_0001), [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "positive_tmin_gt_tmax_rejected",
                ray_case(2.0, 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Exact(2.0f32.to_bits()),
            ),
            (
                "tmin_eq_tmax_valid",
                ray_case(1.0, 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(1.0f32.to_bits()),
            ),
            (
                "negative_tmin_zero_tmax_valid",
                ray_case(-1.0, 0.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0),
            ),
            (
                "negative_tmin_neg_zero_tmax_valid",
                ray_case(-1.0, f32::from_bits(0x8000_0000), [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0),
            ),
            (
                "neg_zero_tmin_clamps_non_negative",
                ray_case(f32::from_bits(0x8000_0000), 0.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0),
            ),
            (
                "negative_denorm_tmin_clamps_non_negative",
                ray_case(f32::from_bits(0x8000_0001), 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0),
            ),
            (
                "positive_denorm_tmin_zero_tmax",
                ray_case(f32::from_bits(0x0000_0001), 0.0, [0.0; 3], [0.0, 0.0, 1.0]),
                None,
                ExpectTmin::IfValidZero { raw_tmax: 0 },
            ),
            (
                "neg_inf_tmin_clamps",
                ray_case(f32::NEG_INFINITY, 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0),
            ),
            (
                // `FMax(0.0, +inf) = +inf` and `ole(+inf, +inf)` is true, so `(+inf, +inf)`
                // stays valid with `TMin = TMax = +inf`.
                "pos_inf_tmin_pos_inf_tmax",
                ray_case(f32::INFINITY, f32::INFINITY, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(f32::INFINITY.to_bits()),
            ),
            (
                "positive_tmin_preserved",
                ray_case(0.5, 1.0, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0.5f32.to_bits()),
            ),
            (
                "positive_inf_tmax_remains_valid",
                ray_case(0.5, f32::INFINITY, [0.0; 3], [0.0, 0.0, 1.0]),
                Some(1),
                ExpectTmin::Exact(0.5f32.to_bits()),
            ),
            (
                "nan_origin_x_rejected",
                ray_case(0.5, 1.0, [f32::NAN, 0.0, 0.0], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "nan_origin_z_rejected",
                ray_case(0.5, 1.0, [0.0, 0.0, f32::NAN], [0.0, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "nan_direction_x_rejected",
                ray_case(0.5, 1.0, [0.0; 3], [f32::NAN, 0.0, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "nan_direction_y_rejected",
                ray_case(0.5, 1.0, [0.0; 3], [0.0, f32::NAN, 1.0]),
                Some(0),
                ExpectTmin::Any,
            ),
            (
                "nan_direction_z_rejected",
                ray_case(0.5, 1.0, [0.0; 3], [0.0, 0.0, f32::NAN]),
                Some(0),
                ExpectTmin::Any,
            ),
        ];

        let _lock = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut ran = 0;
        for (label, warp) in [("hardware", false), ("warp", true)] {
            let host = match open_device(warp) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("no SM 6.6 {label} device ({e}); skipped");
                    continue;
                }
            };
            let (root, pso) = host.compute_pipeline(&shader).expect("compute_pipeline");
            let device = &host.device;
            let got: Vec<[u32; 2]> = unsafe {
                let queue: ID3D12CommandQueue = device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .expect("queue");
                let alloc: ID3D12CommandAllocator = device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                    .expect("alloc");
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                    .expect("list");
                let target = make_buffer(
                    device,
                    64,
                    D3D12_HEAP_TYPE_DEFAULT,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                );
                let back = make_buffer(
                    device,
                    8 * cases.len() as u64,
                    D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                );
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pso);
                list.SetComputeRootUnorderedAccessView(1, target.GetGPUVirtualAddress());
                for (idx, (_, ud, _, _)) in cases.iter().enumerate() {
                    list.SetComputeRoot32BitConstants(0, 8, ud.as_ptr().cast(), 0);
                    list.Dispatch(1, 1, 1);
                    list.ResourceBarrier(&[transition(
                        &target,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    )]);
                    list.CopyBufferRegion(&back, 8 * idx as u64, &target, 0, 8);
                    list.ResourceBarrier(&[transition(
                        &target,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    )]);
                }
                list.Close().expect("close");
                queue.ExecuteCommandLists(&[Some(list.cast().expect("cast"))]);
                let fence: ID3D12Fence =
                    device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
                queue.Signal(&fence, 1).expect("signal");
                let start = std::time::Instant::now();
                while fence.GetCompletedValue() < 1 {
                    if let Err(e) = device.GetDeviceRemovedReason() {
                        panic!("{label}: device removed: {e}");
                    }
                    assert!(start.elapsed().as_secs() <= 30, "{label}: timeout");
                    std::thread::yield_now();
                }
                let mut p = std::ptr::null_mut();
                back.Map(0, None, Some(&mut p)).expect("map");
                let slice = std::slice::from_raw_parts(p.cast::<[u32; 2]>(), cases.len()).to_vec();
                back.Unmap(0, None);
                slice
            };
            for ((name, _, want_valid, want_tmin), [got_valid, got_tmin]) in cases.iter().zip(got) {
                if let Some(want_valid) = want_valid {
                    assert_eq!(got_valid, *want_valid, "{label}/{name}: valid mismatch");
                }
                match *want_tmin {
                    ExpectTmin::Any => {}
                    ExpectTmin::Exact(want) => {
                        assert_eq!(got_tmin, want, "{label}/{name}: clamped tmin bits mismatch");
                    }
                    ExpectTmin::IfValidZero { raw_tmax } => {
                        if got_valid != 0 {
                            assert!(
                                f32::from_bits(got_tmin) <= f32::from_bits(raw_tmax)
                                    && (got_tmin & 0x8000_0000) == 0,
                                "{label}/{name}: valid ray got out-of-range clamped tmin {got_tmin:#x}"
                            );
                        }
                    }
                }
            }
            ran += 1;
        }
        assert!(ran > 0, "no SM 6.6 device");
    }
}
