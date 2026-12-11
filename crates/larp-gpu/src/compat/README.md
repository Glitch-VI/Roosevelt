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

## Status

This is a skeleton. The types and the order of the calls are written; the calls
themselves are `todo!()`. Nothing calls this module yet. `bary.rs` is the most
advanced of the files: its weight and expansion code is real and tested.

To start it, add one line to `crates/larp-gpu/src/lib.rs`:

```rust
pub mod compat;
```

The first place that will use it is `host::enhanced_barriers` in
`crates/larp-gpu/src/host.rs`: today it stops the run, and it becomes a question
to `compat::Caps` followed by `compat::plan`.

## Try the idea today

`tools/compat-probe` is a small program that runs on your PC and shows:

1. what your graphics card says it can do;
2. what this module would answer instead;
3. a real command stream that uses **old-style** waits, executed on the card to
   prove the old language is accepted.

```bash
cargo run --release --manifest-path tools/compat-probe/Cargo.toml
```
