# The compat layer: what it does, and how far it goes

Last update: 13/12/2026.

This file replaces the module's older notes. Those described a plan. This one
says what is built, what was measured on the card, and what is still missing.
Nothing here is a promise: every number below comes from a run.

## What this is

A console title asks its graphics card for features that a card of 2026 has. On
an older card those features are missing. This module gives the title the same
answers in software, or in an older API that the card does understand.

Compat mode is off unless a run turns it on. When it is on, the layer never
tells the title a capability it does not have: the tier reported to the title is
the driver's own, and on this card that is 0.0.

The card used for every measurement below:

| | |
|---|---|
| GPU | Radeon RX 580 2048SP, 8 GB |
| Driver | 31.0.12027.9001 |
| Shader model the driver reports | 5.1 |
| Wave lanes: minimum / maximum | 64 / 64 |
| Ray tracing tier | 0.0 (none) |
| Enhanced barriers | no |
| Mesh shaders | no |

## The four walls

The title needs four things this card has not. They are labelled A to D.

| | What the title asks for | What we do | State |
|---|---|---|---|
| **A** | Enhanced barriers (the 2023 style of "wait for the GPU here") | Write the same waits in the legacy style (`barriers.rs`, `record_legacy`) | **done**, proven on the card: a texture cleared in the new layout and read back byte for byte |
| **B** | Barycentrics (where a pixel is inside its triangle) | Read the weights from an ordinary interpolated attribute; a small geometry shader writes them at the three corners (`emit/bary_gs`) | **done**, proven on the card: red/green/blue at the three corners, smooth mix in the middle |
| **C** | Mesh shaders (the GPU builds its own geometry) | Not built. The contract is written and tested in `compat/mesh.rs` (vertex stage, indirect draw, arguments); the D3D12 half is missing | **not done** |
| **D** | Ray tracing | Build our own triangle tree on the CPU, bind it as a plain buffer, and let the translated shader walk it (`compat/rt.rs`, `emit/rayquery.rs`) | **partly**: the tree and the walk exist and agree in tests; the title's own structures are not built everywhere yet |

A and B are translations: the card does the same work, we only change the words.
C and D are substitutes: we build in software what the card has not, and that
costs time. A substitute never makes the card faster.

## The wall that came after them: waves of 32 lanes

A wall that no plan had: **the width of a wave**.

The console runs programs in waves of 32 lanes. This card has no wave narrower
than 64. The debug layer says it in one line:

```
ID3D12Device::CreateComputeShader: Shader wants wave lane count of 32
but minimum wave lane count for device is 64.
```

Two answers are in the translator:

1. A program that asks for 32 lanes is lowered so that its cross-lane work stays
   inside 32 lanes: the lane index is `lane & 31`, a lane read and a first-lane
   read take their own half, a ballot and any/all cover their own half only.
2. Reductions (`waveActiveOp`, `waveActiveBit`, the 64-bit forms) are **not**
   made half-local. A program that needs one keeps asking for 32 lanes and is
   refused. That is deliberate: a refused program draws nothing, a wrong one
   draws a wrong picture.

Measured, not guessed. Every translation writes its wave size into `PSV0` and
into the entry point's `WaveSize`. A diagnostics build now says one line per
program that still declares 32 (`WAVE <hash>: declares a wave of 32 lanes (…):
<why>`, `note_wave` in `emit/lower.rs`), and `tools/psv-wave.py` reads the same
field out of a cache entry or a dumped DXIL.

What that showed on 13/12/2026, over the 1037 refused programs:

| | Programs whose DXIL declares a wave of 32 |
|---|---|
| before the fix | 917 |
| after the fix | 3 (each one keeps 32 on purpose: a wave prefix this translation does not make half-local) |

The cause was not a form the translator never reaches. The half-wave decision
was taken **after** the shader had written its `PSV0` and its `WaveSize`
metadata (`Lower::run`), so the DXIL kept declaring 32 while the translator
believed it had declared nothing. That is also why the first two changes left
the refusal count and the DXIL bytes where they were: a sample program was
byte-for-byte the same. The size now reaches the shader before `finish()`.

The other half of this wall was ours. 68 of the 84 compiled replacements in
`bin/shader-replace/` are built with `[WaveSize(32)]`. A replacement is now used
only when the host runs a wave size it declares (`shader_replace::wave_refused`,
`PSV0` words 16 and 20): on this card those 68 are refused with one line each and
the translation is used instead, and the 16 files that declare no wave size keep
working.

What each refusal really says is read by a tool, not guessed (next section).

## Why a pipeline is refused: `refusal_scan`

`E_INVALIDARG` alone names nothing. Two ways to learn the cause:

- the D3D12 debug layer (`LARP_D3D12_DEBUG=1`), which slows the whole run to a
  crawl;
- `LARP_DUMP_REFUSED=<folder>` in a `diagnostics` build: every refused pipeline
  leaves its stages' DXIL, its root signature and one line of state in that
  folder.

`tools/compat-probe/src/bin/refusal_scan.rs` then hands those files to a device
of its own, with the layer on, and writes one CSV line per pipeline:

```bash
cargo build --release --manifest-path tools/compat-probe/Cargo.toml --bin refusal_scan
tools/compat-probe/target/release/refusal_scan.exe <folder> <folder>/refused.csv
```

That is how the causes are grouped, and how one rule in `emit/by_hash.rs` can
fix a whole family at once instead of one program at a time.

What it found on 13/12/2026, over 1021 refused programs of one run:

| Programs | The layer's words |
|---|---|
| 868 | `CreateComputeShader: Shader wants wave lane count of 32 but minimum wave lane count for device is 64` |
| 70 | `CreatePixelShader: Shader uses Barycentrics, but the device does not support this` |
| 64 | `CreateComputeShader: Shader uses raytracing tier 1.1 features, but the device does not support this` |
| 11 | created by the probe: refused for state the dump does not carry (blend, input layout) |
| 8 | `CreateGraphicsPipelineState: The Vertex Shader ...` (input and output do not link) |

The first row is the wall. The third is a flag we set and should not: binding
our software tree as a root SRV set the container's ray-tracing feature bit even
when the walk is our own code. The second is the attribute-at-vertex path, which
still emits its op instead of the `BARY` attribute.

## Where the run is today (13/12/2026)

| | |
|---|---|
| Frames | the title starts, presents frames at 40-60 fps |
| Pipelines refused | 1365 (1021 written-out programs: 932 compute, 70 pixel, 23 vertex), measured before the wave fix; the run after it stopped before the queue drained, so this count is not measured again yet |
| Pipelines made | the queue of 60 000 drains to 0 in about 20 minutes |
| The picture | not the game yet |
| GPU hang | intermittent: `0x887A0006` after some minutes, in a chain of six compute programs; one run after the wave fix stopped in the first frames with `0x887A0020` (driver internal error) |

The hang, as far as DRED breadcrumbs go: the card stops inside the frame's list
8 (22 of its 27 commands done). That list is a repeating chain of six compute
programs (`42f717f1b4d18e94`, `fdd56d97a806bcca`, `b83629b90cd2b7bc`, indirect
`4fb416369fc50b6e`, `24317e785c8688e3`, `c1488f485ad606fb`). None of them is
refused, so all six run. Two runs with the loop limit (`LARP_SHADER_LOOP_LIMIT`)
cut no loop and did not hang either, and one run with the plain build did not
hang: the cause is not pinned yet. The switches that will name it are already
in place (`LARP_LOOP_REPORT=1`, `LARP_D3D12_DRED=1`).

## Upscaling: FSR instead of DLSS

This card has no DLSS: no tensor cores, no NVIDIA runtime. The layers that work
are the ones AMD's own upscaler runs on:

| Piece | What it does |
|---|---|
| **AMD FSR 3.1** (`bin/fsr/`) | the upscaler and frame generation this layer already ships |
| **OptiScaler** | makes the title believe an NVIDIA card is present, so its DLSS menu unlocks, then runs FSR 3.1 in DLSS's place |
| **fakenvapi** | the small NVAPI stand-in that makes the DLSS entry appear at all |

So the compat work has a constraint that is not optional: **what we do must
survive those files being swapped in**. In practice:

- never block or rename `nvngx_dlss.dll`, `fakenvapi` or `OptiScaler` files;
- never answer the title's NVAPI calls ourselves, so the stand-in keeps working;
- keep FSR 3.1 as the reference upscaler (`LARP_UPSCALER`, `bin/fsr/`);
- no hardware spoof of our own: a fake adapter breaks the device and the swap.

That path has not been tested on this card yet. When it is, this section says
what happened.

## The files

| File | What it does |
|---|---|
| `mod.rs` | what the card is missing, and the plan that follows from it |
| `barriers.rs` | writes the legacy waits, and remembers each texture's layout |
| `bary.rs` | the weights as an ordinary vertex value; strip and fan expansion |
| `mesh.rs` | the mesh split: the vertex stage, the indirect draw, the arguments |
| `rt.rs` | our own triangle tree, its bytes, and a walk held to the shader's |
| `ram.rs`, `cache.rs` | still skeletons (`todo!()`) |

Probes, one question each, all in `tools/compat-probe/src/bin/`:

| Probe | Question it answers |
|---|---|
| `caps_probe` | what the card says it can do |
| `legacy_probe` | do legacy barriers work, with the right pixels |
| `bary_gs_probe` | do the weights arrive interpolated, at the right corners |
| `compute_probe` | which root signature makes the title's compute programs |
| `refusal_scan` | why each refused pipeline was refused |

## Credits

The layer, its translators and this module are built on other people's work:

- **CNF (`larp` commit `1c2a608`, GPL-3.0-or-later)**, the original base.
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and contributors (GPL-3.0-or-later).
- **[Darner](https://github.com/tyr0nsur/Darner)** and contributors (GPL-3.0-or-later).
- **[XCL](https://github.com/ivall/xcl)** by ivall and contributors (GPL-2.0-only), as a behavioural reference.
- **LarpCity** and the community whose logs, captures and hardware made every measurement above possible: see the repository's `README.md`.

Licensed under **GPL-3.0-or-later**. See `LICENSE`.
