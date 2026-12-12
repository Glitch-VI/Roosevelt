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

### The second half of B, done on 12/12/2026: a geometry shader writes the weights

`larp_shader::emit::bary_gs` builds a small **geometry shader** from the two
already compiled shaders. It reads the vertex shader's outputs, writes them
back unchanged, and adds the two weight channels: (1, 0) at the first corner,
(0, 1) at the second, (0, 0) at the third. The rasterizer interpolates them
with the same perspective correction `SV_Barycentrics` would use.

Why a geometry shader and not the vertex shader: only the geometry stage knows
*which corner* of the triangle a vertex is. With an index buffer,
`SV_VertexID` is the index value, not the place in the list, so `id % 3` names
the wrong corner.

`pipeline/host.rs` makes this stage when the pixel shader's signature names
`BARY` (a card with `SV_Barycentrics` never asks for it), and puts it in the
pipeline between the vertex and pixel stages.

**The proof on the RX 580** (`tools/compat-probe/src/bin/bary_gs_probe.rs`):
the layer's geometry shader, a real D3D12 pipeline (VS + GS + PS), a triangle,
and the pixels read back:

```
pipeline state: creato (VS + GS + PS)
fence 1; device removed: Ok(())
angolo sinistro [237, 9, 9] (rosso), destro [8, 238, 9] (verde), alto [5, 6, 244] (blu), centro [67, 68, 119]
geometry shader: i pesi arrivano interpolati e al posto giusto: SÌ
```

Red at the first corner, green at the second, blue at the third, and a smooth
mix in the middle: those are i and j, computed without `SV_Barycentrics`.
`bary_gs.png` is the picture.

Two things the probe taught (both now in the code):

- the weight row must be the **pixel shader's** register row, not a free one:
  D3D12 links a pixel input to the register the stage before writes;
- an empty stage must be `D3D12_SHADER_BYTECODE::default()`, never a pointer
  with length 0 (it crashed the runtime).

### What the old plan said (kept for the record)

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

## Step C, started on 12/12/2026: the game runs for the first time

The startup gate (`host::require_shader_caps`) no longer stops the run: it
says what is missing and goes on. The run then needs `LARP_ALLOW_NO_RT=1`
(an existing switch) for the missing ray tracing.

What the RX 580 did with `LARP_ALLOW_NO_RT=1`:

```
60.0 fps, 16.7 ms/frame ... 16 draws/frame; dropped per frame: 0 without a
host pipeline (60028 being made)
```

**302 frames at 60 fps.** The first time the title ran at all on this card. The
picture is not the game yet: 412 pipelines were refused with `0x80070057`,
every one of them a **compute** pipeline, and 60028 draws a frame are waiting
for a pipeline.

The compute refusals are the next wall, and they are not about barycentrics:
the layer's root signatures carry
`D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED` and
`..._SAMPLER_HEAP_DIRECTLY_INDEXED` (shader model 6.6, a "resource heap"
bound directly). A driver of 2023 has no such thing, so the pipeline is
refused. Step C therefore starts one level earlier than planned: the resource
heap must be translated to ordinary descriptor tables before the mesh shaders
matter.

## Why the run is still black: the shader model ceiling (12/12/2026)

Measured on the RX 580, driver 31.0.12027.9001:

```
host device: the driver's shader ceiling shader_model=5.1 (raw 0x51)
  heap_indexing=false mesh_shaders=false
```

The driver reports **shader model 5.1**, the last one before DXIL proper. The
translator emits DXIL for shader model 6.6 (the console's programs are
rewritten to it: `dx.shaderModel` 6.6, `crates/larp-shader/src/emit/shader.rs`).
D3D12 refuses a program above the driver's ceiling, so:

| Root signature flags | Pipelines made | Pipelines refused |
|---|---|---|
| heap-directly-indexed on (as the shaders need) | 0 | 412 to 936 per run |
| heap-directly-indexed off | 0 | **3294** (every one) |

Both states were measured. The flags are not the cause: the ceiling is. A
shader model 6.6 program on a 5.1 driver is refused whatever the root
signature says, and taking the flags away only adds a second refusal.

What this means for the plan:

- A (barriers) and B (barycentrics) are done and measured; they are useful on
  any card that has 6.6 but lacks those two pieces.
- C (mesh shaders) and D (ray tracing) assume the rest of the shader model 6.6
  works. On this card it does not, so they cannot be finished here: the wall is
  below them, in the shader model itself.
- The only way past it is a second output back end that writes **DXBC for
  shader model 5.1** instead of DXIL, for every translated program. That is not
  a module: it is a rewrite of the translator's output half.

So GTA VI does not run on this machine tonight, and no switch makes it. The
honest summary: the layer's programs speak a language newer than the driver's
(shader model 6.6 against 5.1). Everything we fixed sits above that wall.

## The root signature must reach every register (12/12/2026)

A second measurement, from `tools/compat-probe/src/bin/compute_probe.rs`, on
all 87 translated compute programs of the game:

| Root signature given to the pipeline | Created |
|---|---|
| no parameters, heap flags on | 0 |
| no parameters, heap flags off | 0 |
| a table that reaches `t`/`u` 0..255 and `b` 0..13 in spaces 0 and 1 | **87** |

So the refusals were not about shader model, heap flags or ray tracing: D3D12
refuses a pipeline whose shader declares a resource that no root parameter
reaches, and the console's root signature never named the registers its
bindless programs use (`t248`, `t252..255`, `u253` in space 1).

`pipeline::host::root_signature` now appends, in compat mode, one table with
every register the layer's own ranges do not already take. Two ranges may not
overlap, and the layer's raw descriptors and root constants occupy registers a
table cannot share, so those kinds are left to them.

With that, no root signature is refused any more (before: every one was). The
run reaches 47.9 fps with 3 draws a frame and no draw dropped for a missing
pipeline, but the picture is still black: 898 pipelines are refused, and the
draws that matter are mesh-shader pipelines, which this card has no tier for.

## Status

| Step | State |
|---|---|
| A, barriers | done: legacy transitions, verified on the card |
| B, barycentrics | done: pixel side + geometry stage, verified on the card |
| C, mesh shaders | started: the gate is open, the run reaches the pipelines |
| D, ray tracing | not started (`LARP_ALLOW_NO_RT=1` for now) |

`bary.rs` and the barrier translation are real and tested. `mesh.rs`, `rt.rs`,
`ram.rs` and `cache.rs` are still skeletons (`todo!()`).

## Try the idea today

`tools/compat-probe` is a small program that runs on your PC and shows:

1. what your graphics card says it can do;
2. what this module would answer instead;
3. a real command stream that uses **old-style** waits, executed on the card to
   prove the old language is accepted.

```bash
cargo run --release --manifest-path tools/compat-probe/Cargo.toml
```
