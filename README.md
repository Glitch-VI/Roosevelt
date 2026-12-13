# Roosevelt

**Running GTA VI on an old AMD Radeon RX 580.**

Roosevelt is a community project. It is a separate fork of [LARP](https://github.com/larpcity/larp),
not a pull request. We change too much of LARP, so the changes stay in this repo.

> This repository contains **no game files, code or assets**. You need your own copy of the game.
> We are not affiliated with, or endorsed by, Rockstar Games or Take-Two Interactive.

---

## Why "Roosevelt"

The RX 580 is a Polaris card from 2017. It is old, it is loud, and it still works.
The project takes its name from a president who is also old and also still works.

Roosevelt targets **one GPU first**: the AMD Radeon RX 580 (8 GB, Polaris 20, GCN 4).
If it runs here, it should run on other Polaris and GCN cards too.

---

## What we base this on

**[LARP](https://github.com/larpcity/larp)** is an open-source compatibility layer based on
[VIctory](https://github.com/Marvisak/VIctory). It runs an Xbox Series title natively on
Windows from files the user supplies. It is written in Rust and D3D12, and it translates
shaders, patches pipelines, and replaces some shaders with its own.

Roosevelt uses LARP as its base and keeps the same layout: `larp.exe`, the `Larp\` folder,
`settings.ini` and the `LARP_*` environment variables keep their names.
When we compile our own build, the window title shows `Roosevelt dev`.

---

## What we added

Everything below is our work on top of LARP. None of it is merged upstream.

- **Polaris 10/20 (RX 580) support path.** LARP targets NVIDIA, RDNA 2+ and Linux/Proton.
  We added a third path for Polaris with its own settings and shader cache key,
  so old AMD cards do not fall back to the NVIDIA or RDNA defaults.
- **Shader replacements for GCN 4.** Some shaders in the title assume features that Polaris
  handles slowly or differently. We replace those shaders with versions tuned for GCN 4,
  under `bin\shader-replace\`.
- **Barycentric interpolation test.** We added a small render test that draws interpolated
  triangles and shows the result as an RGB gradient. It tells us very fast if the shader
  translator and the replacements still produce correct colours on Polaris.
  Results: [`bary_gs.png`](bary_gs.png) and [`bary_triangle.png`](bary_triangle.png).
- **Lower VRAM target.** Polaris has 8 GB, which is tight. We lowered the texture and
  pipeline cache sizes and added a low-VRAM profile.
- **Clearer logs.** Each run writes the card, the driver, the build and the applied
  replacements to `play.log`, so a report from another RX 580 owner is easy to compare.

### Test renders

| File | What it shows |
| --- | --- |
| `bary_gs.png` | Interpolated triangle, RGB gradient, full triangle |
| `bary_triangle.png` | Triangle and quad, one render per corner colour |

Clean gradients mean the translator is correct. Wrong colours, bands or black areas mean
a shader replacement is broken.

---

## Status

**Work in progress.** The game starts and the prologue runs from start to end on the RX 580.
After the prologue the build still fails. We publish progress, not a release.

Check the [Releases](../../releases) page and the commits for the current state.
We do not publish frame rates we did not measure ourselves.

| Area | State |
| --- | --- |
| Launcher starts on RX 580 | Yes |
| Shader translation on Polaris | Yes |
| Menu renders | Yes |
| Prologue | Runs start to end |
| World after the prologue | Not yet |
| Stable frame rate | Not yet |
| Linux / Proton | Not tested |

---

## Requirements

- Windows 10 or 11, 64-bit
- AMD Radeon RX 580, 8 GB (or another Polaris card)
- AMD Adrenalin driver, recent version
- 16 GB of RAM
- Your own copy of the game, and the Xbox Series files it needs
- Visual C++ Redistributable 2015–2022, 64-bit

---

## How to use it

1. Download the repository (Code → Download ZIP).
2. Extract it. Keep the `Larp\` folder on a fast disk.
3. Put the files you supply where LARP asks for them. See the LARP README.
4. Run `configure.cmd` once. Pick the **Polaris / RX 580** profile.
5. Run `series-x.cmd`.
6. Read `play.log`. The first lines show the card, the driver and the applied replacements.

The first start after an update recompiles the shader cache. This can take several minutes.
Later starts are fast again.

---

## Reporting your results

Open an issue with these items:

- Your GPU model and VRAM
- Your driver version
- The build (commit or release) you ran
- `play.log`
- A screenshot of the render or the crash
- What you changed in `settings.ini`

One report per setup. Do not paste game files.

---

## Credits

- [LARP](https://github.com/larpcity/larp) and its contributors — the base of this project
- [VIctory](https://github.com/Marvisak/VIctory) — the layer LARP is built on
- The fork authors who found the AMD fixes we learned from
- Every RX 580 owner who sends a log

---

## License

LARP is licensed under **GPL-3.0-or-later**. Roosevelt keeps the same license.
See `LICENSE`.
