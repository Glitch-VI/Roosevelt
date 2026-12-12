# The `compat` module, explained simply

**Last update: 12/12/2026.**

## The short story

A console game speaks a language that only new graphics cards understand.
This module is a **translator**: when the game says something your card cannot
understand, we say it in a way the card does understand.

Think of two people. One speaks only German (the game). The other speaks only
Italian (your old graphics card). Today nobody translates, so they cannot talk.
This module is the person in the middle.

## What the game asks for, and what your card has

| The game says | Your old card says | What we do instead |
|---|---|---|
| "Wait for the GPU here" (new style) | "I only know the old style" | We write the same wait in the old style |
| "Draw this shape with a mesh shader" | "I have no mesh shaders" | We build the shape with a normal computation, then draw it |
| "Give me the position inside the triangle" | "I have no barycentrics" | We pass the same information as a normal vertex value |
| "Trace a light ray" | "I have no ray tracing" | We trace it with a normal computation (slow, and less pretty) |

The first line is pure translation: the card does the same work, we only change
the words. The other three are real work: we build in software what the card
does not have. That work costs time, so it makes the game slower, not faster.

## Why we use the PC's RAM

A translation needs space: extra buffers for the shapes, extra copies of the
compiled programs, a tree of boxes for the light rays.

Your graphics card has 8 GB. Your PC has 32 GB. We put in system RAM everything
that is used **once** (compiled programs, distant textures, the tree of boxes).
We keep in card memory everything used **every frame** (the geometry on screen).

Why this split? Speed of reading. The card reads its own memory at about
224 GB/s. It reads system memory at about 12 GB/s. So system memory is a big
warehouse, but a slow one. Good for storage, bad for the current picture.

**One thing RAM cannot do:** it cannot make the card faster. It gives space, not
speed. No amount of RAM adds mesh shaders or ray tracing.

## What this is not

- It is not a new emulator. Larp is already that. This module goes inside Larp.
- It is not a hack that "unlocks" your card. The card really does not have these
  parts. We replace them with software.
- It is not free. The mesh replacement costs one extra pass per draw, the ray
  tracing costs a lot more.

## The files

| File | What it does |
|---|---|
| `mod.rs` | The list of what the card is missing, and the plan to fix it |
| `barriers.rs` | Remembers where each texture is, and writes the old-style waits |
| `mesh.rs` | Turns a mesh shader into a computation plus a draw |
| `bary.rs` | Adds the triangle weights as a vertex value |
| `rt.rs` | Builds and walks the box tree for light rays |
| `ram.rs` | Decides what lives in card memory and what lives in PC memory |
| `cache.rs` | Keeps the compiled programs in PC memory and on disk |

## The barycentrics case, in detail (12/12/2026)

This is the first substitute we can try, because it is the cheapest one: no
extra pass, no extra buffer, 12 bytes more for each vertex.

### What the game asks for

A pixel shader may ask the card: *"how far is this pixel from each of the three
corners of its triangle?"* The answer is three numbers that add up to one. The
card gives them for free.

Example: a pixel at the first corner has (1, 0, 0). A pixel halfway between the
first and second corner has (0.5, 0.5, 0). A pixel in the middle has
(0.33, 0.33, 0.33).

### What we do instead

We do not ask the card. We write the answer next to every vertex before the
draw:

| Vertex | Position | Weight we write |
|---|---|---|
| 1 | left | (1, 0, 0) |
| 2 | right | (0, 1, 0) |
| 3 | top | (0, 0, 1) |

The card already knows how to mix a value between vertices: it does it for
colour. So we pass the weight as if it were a colour, and the card mixes it for
us. The pixel shader reads the mixed value and it is the same answer the card
would have given.

One detail: a weight belongs to a **triangle**, not to a vertex. In a triangle
strip one vertex can be in two triangles, so it cannot carry two different
weights. Solution: before the draw, we turn the strip (or fan) into a plain
list of triangles (`expand_strip`, `expand_fan` in `bary.rs`). Costs one buffer,
built once.

### The coloured triangle test

`tools/compat-probe/src/bin/bary_triangle.rs` draws one triangle where the
colour **is** the weight: red at the first corner, green at the second, blue at
the third. Then it reads the picture back to the CPU and saves `bary_triangle.ppm`.

Why this test is a real test:

- if the weights are wrong, the colours are in the wrong corners;
- if the list expansion is wrong, the triangle has the wrong shape;
- if the interpolation is wrong, you see hard bands instead of a smooth mix.

**Status of the test, 12/12/2026: it works.** The demo runs on the RX 580 and
writes `bary_triangle.ppm` (256x256). The picture has two shapes:

- **top**: one triangle from a plain list. The first corner is red, the second
green, the third blue, and the colours blend smoothly between them. That blend
is the interpolated weight, so the substitute gives the same numbers the card
would have given.
- **bottom**: a 4-vertex strip turned into a list by `bary::expand`
(`[0,1,2,2,1,3]`), drawn as the 6 entries of that list. The two triangles have
their own weights, so you see a seam where they meet. That seam is the proof
that the expansion and the winding flip did their job.

The one thing that was wrong at first was not a pipeline field but a **string
without its zero byte**: the input layout named the attribute `POSITION` with a
pointer into a Rust string, and the API needs a name that ends with `\0`.
`CreateGraphicsPipelineState` answered `0x80070057` and the debug layer was not
installed, so the message was not visible. Now the names are `b"POSITION\0"`
and `b"BARY\0"`.

What it does **not** test: shadows. Shadows come from ray tracing, which is a
different substitute (`rt.rs`). Barycentrics say *where inside a triangle* a
pixel is; they say nothing about light.

## Step A, done on 12/12/2026: the device exists

Before today the run stopped at the device: `host::enhanced_barriers` asked the
card for enhanced barriers, the RX 580 said no, and the layer skipped the card.
There was no device, so nothing else could happen.

What changed, in the real code (not in this folder):

| File | Change |
|---|---|
| `crates/larp-gpu/src/host.rs` | `enhanced_barriers` is now `host_barriers`: it **reads** the capability and keeps the device. It also says in the log which style of barriers the run will use. |
| `crates/larp-gpu/src/barriers.rs` | New `record_legacy`: every texture barrier becomes a legacy transition (`ResourceBarrier`) between the two states its two layouts stand for; every global barrier becomes the UAV barrier it can be. `record` picks the path from one flag. |
| `crates/larp-gpu/src/host.rs` (copy queue) | The copy queue's enhanced barrier is recorded only where the card has enhanced barriers. |

### What the card says, measured on the RX 580 2048SP (driver 31.0.12027.9001)

`tools/compat-probe/src/bin/caps_probe.rs`, run beside `D3D12\D3D12Core.dll`:

| Question | Answer |
|---|---|
| enhanced barriers (`D3D12_OPTIONS12`) | **no** |
| `ID3D12Device10` | yes |
| `ID3D12Device11` | yes |
| `CreateCommittedResource3` with a layout | **yes** (the texture is made) |
| `ID3D12GraphicsCommandList7` | yes |
| `Barrier()` on the list | called, but `Close()` then fails with `0x80070057` and the device is removed (`0x887A0001`) |

So the runtime takes the new interface, and the **driver refuses the barrier
itself**. That is why the layer must write legacy barriers: there is no switch
to flip.

### The proof that the substitute works

`tools/compat-probe/src/bin/legacy_probe.rs` does on the real card what the
layer now does: it makes a 4x4 texture **in the render target layout**, takes it
to a copy source with a legacy transition, clears it red, copies it out and
reads the pixel back. Result:

```
fence at 1
device removed reason: Ok(())
pixel read back: [ff, 00, 00, ff]
legacy barriers: the device works, and the pixels are right
```

That is step A: a device that runs the translated work.

## Step B, half done on 12/12/2026: the pixel shader no longer asks the card

The first half of B is in the real translator (`crates/larp-shader`):

| Change | Where |
|---|---|
| `larp_shader::set_host_barycentrics(has)` and `host_barycentrics()`: one flag, set at startup | `crates/larp-shader/src/lib.rs` |
| A pixel shader reads its weights from an ordinary interpolated attribute (`BARY`, two floats, same interpolation mode) instead of `SV_Barycentrics` | `emit/lower.rs`, `barycentric_attribute` |
| Three unit tests: the element is no system value, every mode survives, the flag picks the path | `emit/lower.rs` |

Why an ordinary attribute gives the same numbers: the weights are a straight-line
function of the pixel's place on the screen. The rasterizer already interpolates
any value that way, and with the same perspective correction. So (0, 1) at the
first corner, (0, 0) at the second and (0, 0) at the third, interpolated, **is**
i and j. No extra buffer, no extra pass.

### What is still missing (the second half of B)

Somebody must **write** `BARY` at every corner. That is the vertex shader, and
here the trouble starts:

- In a vertex shader you know the vertex's id (`SV_VertexID`), but not *which
  corner of the triangle* it is. For a list without indices, `id % 3` gives it.
- With an index buffer, `SV_VertexID` is the **index value**, not the position in
  the list. `index % 3` is a different number, so the weights land on the wrong
  corners.

The title uses index buffers everywhere, so the vertex shader alone is not
enough. Two ways out, both real work:

1. **A passthrough geometry shader**: it knows the three vertices of each
   triangle in order, so it writes (1,0), (0,1), (0,0) itself. The card has
   geometry shaders (SM 5.0). The layer must build this shader and pass every
   vertex output through it.
2. **Expand the draw**: turn the indexed draw into a plain list with the vertex
   data copied three times, so `id % 3` becomes true. Costs memory and a CPU
   copy for each draw.

The flag is therefore **off** (`host_barycentrics()` stays true) until one of the
two is in: with the flag on and no writer, the pipeline would be refused (the
pixel input has no matching vertex output), not just wrong.

## Status

`bary.rs`, the barrier translation and the pixel side of the barycentrics are
real and tested. The other files of this folder are still a skeleton
(`todo!()`), and nothing in the layer calls them yet.

The next wall after step A is the shader gate (`host::require_shader_caps`): the
run stops there because the card has no mesh shaders and no `SV_Barycentrics`.
Step B removes the second reason; step C (mesh shaders) removes the first.

## Try the idea today

`tools/compat-probe` is a small program that runs on your PC and shows:

1. what your graphics card says it can do;
2. what this module would answer instead;
3. a real command stream that uses **old-style** waits, executed on the card to
   prove the old language is accepted.

```bash
cargo run --release --manifest-path tools/compat-probe/Cargo.toml
```
