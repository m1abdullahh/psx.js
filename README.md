# psx.js

A readable, learning-focused PS1 emulator in JavaScript — the third step after the
CHIP-8 (`../chip-8/chip8.html`) and Game Boy (`../gameboy/`) emulators, and the same
"read it next to the docs" spirit: one module per chip, comments that explain the
*why*, and every subsystem checked against real test ROMs.

Start with **[`docs/00-overview.md`](docs/00-overview.md)** — it maps every part
back to the CHIP-8 / Game Boy equivalent you already understand, and points out the
three things that are genuinely new (delay slots, a triangle rasterizer, and the
GTE).

## What works

The whole 3D core, verified against real hardware test ROMs:

- **CPU** — MIPS R3000A: all MIPS-I instructions, branch/load **delay slots**,
  trapping arithmetic, unaligned loads, `MULT/DIV`, and **COP0** exceptions +
  interrupts. (`src/cpu.js`, `src/cop0.js`)
- **Memory** — full map with KUSEG/KSEG0/KSEG1 mirroring, scratchpad, BIOS,
  width-sensitive I/O dispatch. (`src/mmu.js`)
- **Interrupts + timers** — I_STAT/I_MASK → COP0, three root counters.
  (`src/interrupts.js`, `src/timers.js`)
- **DMA** — 7 channels: burst, block, and GPU **linked-list**; the OTC channel.
  (`src/dma.js`)
- **GPU** — a software rasterizer into 1024×512 VRAM: flat/Gouraud/textured
  triangles & quads, sprites, lines, CLUT textures, semi-transparency, dithering,
  the mask bit, and VRAM transfers. (`src/gpu.js`)
- **GTE** — the fixed-point 3D coprocessor: RTPS/RTPT projection, MVMVA, NCLIP,
  AVSZ, lighting, with the Newton-Raphson perspective divide. (`src/gte.js`)
- **CD-ROM + disc images** — the INT1–INT5 command/response state machine and
  sector streaming over DMA; boots the real BIOS + a disc, loads the game
  executable, and **jumps into the game**. (`src/cdrom.js`, `src/disc.js`)
- **SPU + controllers (register-level)** — SPU init/transfer (no audio yet) and a
  digital-pad handshake, so a game's SPU/pad setup completes. (`src/spu.js`, `src/sio.js`)
- **PS-EXE loader + HLE-TTY** — sideload homebrew and test programs with no BIOS.
  (`src/exe.js`, `src/bios.js`)

### Validation at a glance

- **56** headless unit tests (`node --test`), all passing.
- **Plays an interactive homebrew end-to-end:** a hand-written MIPS program
  (`tools/make-demo.js`) whose square you move with the D-pad — CPU + controller +
  GPU + VSync, driven by real input. `node tools/make-demo.js` then load
  `roms/paddemo.exe`.
- `gte/test-all`: **50/50 register tests**, opcode arithmetic matches hardware.
- `gpu/*`: quad **99.7%**, clut-cache **99.8%**, lines **99.7%**, triangle **94.8%**
  vs the reference images.
- `cpu/cop` passes; `dma/otc-test` 11/15; timers read back consistently.
- **Real BIOS + disc:** boots the retail BIOS to its logo and loads Tekken 3 into
  a running game (see "Real BIOS boot" below for how far).

Full detail and how to reproduce every check: **[`docs/90-verify.md`](docs/90-verify.md)**.

## What's not here (yet)

The **peripherals are the best-effort Tier-B layer** and are stubs/partial: CD-ROM,
SPU audio, MDEC video, controllers/memory cards. Timing is instruction-level, not
cycle-exact. See `docs/90-verify.md` for the honest list. No BIOS or commercial game
is included (copyrighted) — drop your own `bios.bin` in `roms/bios/`; it's `.gitignore`d.

### 🎮 Play it in the browser

```
python3 -m http.server        # in this folder
# open http://localhost:8000 → load BIOS → load disc → POWER ON
```

The shell boots your BIOS + disc with **live canvas video, real SPU audio, and
keyboard controls** (arrows = D-pad, Z=✕ X=◯ A=□ S=△, Q/W=L1/R1, Enter=Start,
Right-Shift=Select). A HUD shows emulation speed; a turbo toggle fast-forwards
boot. After the perf pass the core runs at **~130% of real-time in boot and ~91%
in heavy 3D gameplay** (measured headless; the 22× speedup came from removing the
per-instruction register-file copy, chunked peripheral stepping, and an
incremental-edge rasterizer — behavior verified unchanged against the test suite
and the GPU reference images).

**Audio is real synthesis:** the SPU implements 24-voice ADPCM decode, pitch
stepping with interpolation, and ADSR envelopes (`src/spu.js`). Tekken 3 keys
~44 voices during its attract and produces audible SFX (measured peak 0.86).
No reverb/XA streaming yet.

### 🥊 It runs Tekken 3

With a real BIOS + disc image dropped in, the emulator **boots Tekken 3 into its
attract sequence**: the CPU-vs-CPU demo fight (EDDY vs LEI — health bars, round
timer, a full 3D stage), the CHARACTER TIME RECORD rankings (portraits render
pixel-perfect), and 3D character showcases. Proof in `docs/tekken3-attract.png`,
`docs/tekken3-rankings.png`, `docs/tekken3-fighter.png`.

```
node tools/boot-cd.js roms/bios/SCPH1001.BIN roms/Tekken3.bin 1200000000
```

The fix that unlocked it (after the whole boot chain below) was a one-line CD-ROM
FIFO semantic — the "want data" bit latches a sector only on its 0→1 transition —
found by tracing every CD/DMA register access with the game PC that made it. The
full detective story is in `docs/90-verify.md`. Holding **Start** exits the attract
into the intro sequence ("NAMCO PRESENTS." → real-time character showcases), so
menu navigation works with the keyboard in the browser shell. Honest gaps: the FMV
intro is skipped (no MDEC), no reverb/XA audio streaming, occasional 3D geometry
glitches (GTE long tail), and ~91% speed during the heaviest 3D scenes.

### Real BIOS boot + disc loading (the chain that got there)

With a real BIOS dropped in, the emulator boots the **actual PlayStation kernel all
the way to its boot logo** — the "Sony Computer Entertainment" screen with the PS
diamond, rendered by the real BIOS through our CPU/GPU/DMA/GTE:

```
node tools/boot-bios.js roms/bios/SCPH1001.BIN     # boots to the PS logo
node tools/boot-cd.js roms/bios/SCPH1001.BIN roms/YOURGAME.bin   # boot with a disc
```

With a disc inserted, the CD-ROM controller (`src/cdrom.js` + `src/disc.js`) carries
the BIOS through disc identification (GetID → licensed), reading the ISO9660
filesystem, and **streaming the game executable into RAM via DMA** — it reaches a
game's license/boot screen.

Getting here took three real fixes worth calling out (see `docs/90-verify.md`):
1. **CPU cache isolation** (`SR` bit 16) — the BIOS scrubs its I-cache by writing to
   low addresses; those writes must be absorbed, not hit RAM. This one bug blocked
   the entire boot.
2. **CD-ROM controller** — the INT1–INT5 command/response state machine + sector
   streaming.
3. **Timer 1 h-blank clock** — the BIOS times the boot with a scanline-rate counter;
   clocking it correctly is what lets its wait loops terminate.

**Fully booting a commercial game (e.g. Tekken 3) is still ahead**: it needs finer
CD-ROM/interrupt timing, the SPU and controllers (games check for them), MDEC for
FMV, and GTE/timing hardening for the game engine. Each is the next link in the
chain. No BIOS or game is included — bring your own dumps.

## Running

```
node --test                                              # unit tests
node tools/make-demo.js                                  # build the playable homebrew -> roms/paddemo.exe
node tools/demo3d.js cube.png                            # rotating cube via GTE + GPU
node tools/screenshot.js roms/ps1-tests/gpu/quad/quad.exe  # render a test ROM
node tools/run-exe.js roms/ps1-tests/cpu/cop/cop.exe       # run + capture TTY
node tools/gate.js gpu                                   # score a whole category
node tools/boot-bios.js roms/bios/SCPH1001.BIN           # boot a real BIOS (your dump)
```

Browser: serve the folder (`python3 -m http.server`) and open it — a built-in
**spinning cube** (real GTE + GPU), and a drag-and-drop loader for a PS-EXE
(e.g. `roms/paddemo.exe` — play it with the **arrow keys**) or a 512 KB BIOS. ES
modules don't load over `file://`, hence the server.

## Test ROMs

Fetched, not committed (see `.gitignore`):

- JaCzekanski **ps1-tests** — <https://github.com/JaCzekanski/ps1-tests> (releases
  ship prebuilt PS-EXE + reference `vram.png` images).
- PSn00bSDK examples — <https://github.com/Lameguy64/PSn00bSDK> (source; needs a
  Linux MIPS toolchain to build).

## Layout

```
src/    cpu cop0 gte mmu dma gpu timers interrupts cdrom disc spu sio bios exe psx
test/   *.test.js  (node --test)
tools/  run-exe · screenshot · gate · demo3d · make-demo · png · boot-bios · boot-cd · trace-bios
docs/   00-overview → 10-cpu → 20-memory → 30-interrupts-timers → 40-dma → 50-gpu → 60-gte → 90-verify
index.html   browser shell
```

The reference throughout is **psx-spx** (<https://psx-spx.consoledev.net/>) and the
simias PlayStation-emulator guide.
