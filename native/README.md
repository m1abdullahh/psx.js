# psx-native

A native (Rust) PlayStation emulator — a faithful port of the JavaScript
reference core in `../src/*.js`, with a native window (wgpu → Metal/D3D12) and a
hardware-renderer backend.

The module layout mirrors the JS files one-to-one (`cpu.rs` ↔ `cpu.js`, etc.),
and every subsystem is validated **byte-for-byte** against the JS reference (the
oracle). See `../src/*.js` for the annotated originals.

## Build

```
cd native
cargo build --release
```

The core (`src/*.rs` except `shell.rs`/`hw_renderer.rs`/`main.rs`) has **zero
external dependencies**, so it compiles fast and is fully testable headlessly.
The `psx` binary additionally uses `winit` + `pixels` (window/present) and wgpu
(hardware renderer).

## App (macOS)

```
cd native
./make-app.sh          # builds target/PSX.app
open target/PSX.app     # or double-click it
```

Launches an in-app menu: **Load BIOS ROM**, **Load Game** (optional), **Start**.
In-game: `F1` software / `F2` hardware / `F3` pure-GPU renderer, number keys
`1`–`5` set the internal-resolution scale, `Esc` returns to the menu. Controls:
arrows = D-pad, `X`/`Z`/`S`/`A` = ✕/▢/◯/△, `Enter` = Start.

## Run (CLI)

```
# Native window (software rasterizer, presented via wgpu):
cargo run --release -- --cube            # rotating-cube demo
cargo run --release -- path/to/game.exe  # sideload a PS-EXE

# Boot a real BIOS (supply your own dump), optionally with a disc — live window:
cargo run --release -- --boot SCPH1001.BIN            # BIOS boot -> logo
cargo run --release -- --boot SCPH1001.BIN game.bin   # boot a disc

# Headless (no window):
cargo run --release -- --tty test.exe                # stream BIOS-TTY output
cargo run --release -- --png out.png cube            # software screenshot
cargo run --release -- --hw-png out.png              # hardware-rendered cube
cargo run --release -- --hw-compare out.png          # software | hardware
cargo run --release -- --boot-png SCPH1001.BIN - 60000000 out.png  # boot screenshot
```

Window controls: arrows = D-pad, `X`/`Z`/`S`/`A` = ✕/▢/◯/△, `Enter` = Start,
`RShift` = Select, `Q`/`W` = L1/R1, `Esc` = quit.

## Test

```
cargo test                        # ported CPU unit tests
cargo run --example cube -- out.bin      # full GTE→GPU pipeline, dump VRAM
cargo run --example gpu_replay -- gp0.txt out.bin   # replay a GP0 stream
```

## Validation status

| Subsystem | How it's validated | Result |
|---|---|---|
| CPU (R3000A) | 18 unit tests + `cpu/*` test ROMs vs JS | byte-identical |
| GTE (COP2) | `gte-fuzz` ROM vs JS (6511 result lines) | byte-identical |
| GPU rasterizer | cube GP0 replay + full pipeline VRAM vs JS | byte-identical |
| Whole machine | 60M-step BIOS boot VRAM vs JS | byte-identical |
| HW renderer | GPU-rasterized cube vs software oracle | matches (visual) |

## Architecture notes

- Ownership: `Psx { cpu, bus }`. CPU execution is implemented as `impl Psx` so
  both halves are reachable without threading `&mut Bus` everywhere. Peripherals
  own their state and take cross-device collaborators (`&mut Interrupts`, RAM,
  target device) as explicit arguments — disjoint fields of `Bus`.
- The software rasterizer stays as the **correctness oracle** the hardware
  renderer is diffed against.
- The hardware renderer (`hw_renderer.rs`) currently rasterizes untextured
  flat/gouraud triangles + fills. Textures/CLUT, the PSX blend modes, native-res
  VRAM coherency, and upscaling are the next layers.
