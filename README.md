# psx.js

A readable, learning-focused PS1 emulator in JavaScript: one module per chip,
comments that explain the *why*, and every subsystem checked against real test ROMs.

Start reading at `src/psx.js`, which wires the whole machine together; each chip
then lives in its own module (`src/cpu.js`, `src/gpu.js`, `src/gte.js`, and so on).
The parts with the least in common with an ordinary CPU are the branch and load
**delay slots**, the triangle **rasterizer**, and the **GTE** (the fixed-point 3D
coprocessor).

## What works

The whole 3D core, verified against real hardware test ROMs:

- **CPU** - MIPS R3000A: all MIPS-I instructions, branch/load **delay slots**,
  trapping arithmetic, unaligned loads, `MULT/DIV`, and **COP0** exceptions +
  interrupts. (`src/cpu.js`, `src/cop0.js`)
- **Memory** - full map with KUSEG/KSEG0/KSEG1 mirroring, scratchpad, BIOS,
  width-sensitive I/O dispatch. (`src/mmu.js`)
- **Interrupts + timers** - I_STAT/I_MASK into COP0, three root counters.
  (`src/interrupts.js`, `src/timers.js`)
- **DMA** - 7 channels: burst, block, and GPU **linked-list**; the OTC channel.
  (`src/dma.js`)
- **GPU** - a software rasterizer into 1024x512 VRAM: flat/Gouraud/textured
  triangles and quads, sprites, lines, CLUT textures, semi-transparency, dithering,
  the mask bit, and VRAM transfers. (`src/gpu.js`)
- **GTE** - the fixed-point 3D coprocessor: RTPS/RTPT projection, MVMVA, NCLIP,
  AVSZ, lighting, with the Newton-Raphson perspective divide. (`src/gte.js`)
- **CD-ROM + disc images** - the INT1-INT5 command/response state machine and
  sector streaming over DMA; boots the real BIOS + a disc, loads the game
  executable, and **jumps into the game**. (`src/cdrom.js`, `src/disc.js`)
- **SPU + controllers** - 24-voice ADPCM audio synthesis (pitch interpolation,
  ADSR envelopes) and a digital-pad handshake. (`src/spu.js`, `src/sio.js`)
- **PS-EXE loader + HLE-TTY** - sideload homebrew and test programs with no BIOS.
  (`src/exe.js`, `src/bios.js`)

### Validation

- **59** headless unit tests (`node --test`), all passing.
- `gte/test-all`: **1150/1150**; every GTE opcode and register test matches hardware.
- **Plays an interactive homebrew end-to-end:** a hand-written MIPS program
  (`tools/make-demo.js`) whose square you move with the D-pad, exercising CPU +
  controller + GPU + VSync from real input. Run `node tools/make-demo.js`, then load
  `roms/paddemo.exe`.
- `gpu/*`: quad **99.7%**, clut-cache **99.8%**, lines **99.7%**, triangle **94.8%**
  vs the reference images.
- `cpu/cop` passes; `dma/otc-test` 11/15; timers read back consistently.
- **Real BIOS + disc:** boots the retail BIOS to its logo, loads Tekken 3, and runs
  its attract sequence and live fights.

## What's not here (yet)

MDEC (so FMV movies are skipped), XA and reverb audio streaming (the in-game music
that streams off the disc), and memory cards. Timing is instruction-level, not
cycle-exact. No BIOS or commercial game is included (copyrighted): drop your own
`bios.bin` in `roms/bios/`, which is `.gitignore`d.

### Play it in the browser

Serve the folder over HTTP (ES modules do not load over `file://`), open it, load a
BIOS, load a disc, then POWER ON.

The shell boots your BIOS + disc with **live canvas video, real SPU audio, and
keyboard controls** (arrows = D-pad, Z=✕ X=◯ A=□ S=△, Q/W=L1/R1, Enter=Start,
Right-Shift=Select). A HUD shows emulation speed; a turbo toggle fast-forwards
boot. After the perf pass the core runs at **~130% of real-time in boot and ~91%
in heavy 3D gameplay** (measured headless; the 22x speedup came from removing the
per-instruction register-file copy, chunked peripheral stepping, and an
incremental-edge rasterizer, with behavior verified unchanged against the test
suite and the GPU reference images).

**Audio is real synthesis:** the SPU implements 24-voice ADPCM decode, pitch
stepping with interpolation, and ADSR envelopes (`src/spu.js`). Tekken 3 keys
~44 voices during its attract and produces audible SFX (measured peak 0.86).
No reverb or XA streaming yet.

### It runs Tekken 3

With a real BIOS + disc image dropped in, the emulator **boots Tekken 3 into its
attract sequence and live fights**: the CPU-vs-CPU demo fight (EDDY vs LEI, with
health bars, round timer, and a full 3D stage), the CHARACTER TIME RECORD rankings
(portraits render pixel-perfect), 3D character showcases, and knockdown rounds that
render cleanly frame by frame.

```
node tools/boot-cd.js roms/bios/SCPH1001.BIN roms/Tekken3.bin 1200000000
```

The fix that first unlocked the disc was a one-line CD-ROM FIFO semantic: the
"want data" bit latches a sector only on its 0-to-1 transition, found by tracing
every CD/DMA register access against the game PC that made it. Holding **Start**
exits the attract into the intro sequence, so menu navigation works from the
keyboard in the browser shell. Remaining gaps: the FMV intro is skipped (no MDEC),
no reverb or XA audio streaming, and ~91% speed during the heaviest 3D scenes.

### Real BIOS boot + disc loading

With a real BIOS dropped in, the emulator boots the **actual PlayStation kernel to
its boot logo**: the "Sony Computer Entertainment" screen with the PS diamond,
rendered by the real BIOS through our CPU/GPU/DMA/GTE.

```
node tools/boot-bios.js roms/bios/SCPH1001.BIN                    # boots to the PS logo
node tools/boot-cd.js roms/bios/SCPH1001.BIN roms/YOURGAME.bin    # boot with a disc
```

With a disc inserted, the CD-ROM controller (`src/cdrom.js` + `src/disc.js`) carries
the BIOS through disc identification (GetID reports licensed), reads the ISO9660
filesystem, and **streams the game executable into RAM via DMA**.

Three fixes were load-bearing to get here:
1. **CPU cache isolation** (`SR` bit 16): the BIOS scrubs its I-cache by writing to
   low addresses, and those writes must be absorbed rather than hit RAM. This one
   bug blocked the entire boot.
2. **CD-ROM controller**: the INT1-INT5 command/response state machine plus sector
   streaming.
3. **Timer 1 h-blank clock**: the BIOS times the boot with a scanline-rate counter,
   and clocking it correctly is what lets its wait loops terminate.

No BIOS or game is included; bring your own dumps.

## Running

```
node --test                                                # unit tests
node tools/make-demo.js                                    # build the playable homebrew into roms/paddemo.exe
node tools/demo3d.js cube.png                              # rotating cube via GTE + GPU
node tools/screenshot.js roms/ps1-tests/gpu/quad/quad.exe  # render a test ROM
node tools/run-exe.js roms/ps1-tests/cpu/cop/cop.exe       # run + capture TTY
node tools/gate.js gpu                                     # score a whole category
node tools/boot-bios.js roms/bios/SCPH1001.BIN             # boot a real BIOS (your dump)
```

Browser: serve the folder over HTTP and open it. A built-in **spinning cube** (real
GTE + GPU) runs immediately, and you can drag and drop a PS-EXE (for example
`roms/paddemo.exe`, played with the **arrow keys**) or a 512 KB BIOS.

## Test ROMs

Fetched, not committed (see `.gitignore`):

- JaCzekanski **ps1-tests** - <https://github.com/JaCzekanski/ps1-tests> (releases
  ship prebuilt PS-EXE + reference `vram.png` images).
- PSn00bSDK examples - <https://github.com/Lameguy64/PSn00bSDK> (source; needs a
  Linux MIPS toolchain to build).

## Layout

```
src/    cpu cop0 gte mmu dma gpu timers interrupts cdrom disc spu sio bios exe psx
test/   *.test.js  (node --test)
tools/  run-exe · screenshot · gate · demo3d · make-demo · png · boot-bios · boot-cd · trace-bios
index.html   browser shell
```

The primary reference is **psx-spx** (<https://psx-spx.consoledev.net/>) and the
simias PlayStation-emulator guide.
