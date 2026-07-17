# The PlayStation, at a glance

You've now built two emulators: CHIP-8 (one file) and a Game Boy (one module per
chip). The PS1 is the same idea a third time, just bigger. Nothing here is
conceptually new *except the GTE* — everything else is a scaled-up version of a
part you've already written.

## The one-paragraph mental model

A program (the BIOS, then a game) runs on a 32-bit MIPS CPU. The CPU reads and
writes a big address space; most addresses are RAM, but some are "magic"
addresses that are really hardware registers. To draw, the CPU builds a list of
triangles in RAM and points the **DMA** engine at it; the DMA streams that list
into the **GPU**, which rasterizes the triangles into **VRAM**; a rectangle of
VRAM is scanned out to the TV. To do 3D, the CPU first hands its vertices to the
**GTE**, a math coprocessor that rotates and perspective-projects them into the
2D screen coordinates the GPU wants. Timers and interrupts keep everything paced.

## CHIP-8 → Game Boy → PlayStation

| Idea | CHIP-8 | Game Boy | PlayStation |
|------|--------|----------|-------------|
| CPU | 35 opcodes, no flags | SM83, 512 opcodes, Z/N/H/C | **MIPS R3000A**, 32-bit, **delay slots** |
| Fetch/decode/execute | ✅ same loop | ✅ same loop | ✅ same loop (`src/cpu.js`) |
| Registers vs memory | V0–VF + I | A,B,C,…,SP,PC | 32 GPRs + HI/LO + COP0/COP2 |
| Memory map | flat 4 KB | ROM/VRAM/WRAM/IO regions | regions **+ mirrored segments** (`src/mmu.js`) |
| Interrupts | none | IF/IE + fixed vectors | I_STAT/I_MASK + COP0 (`src/interrupts.js`, `src/cop0.js`) |
| Timers | 60 Hz delay/sound | DIV/TIMA | 3 root counters (`src/timers.js`) |
| Bulk copy | — | OAM DMA (one job) | 7-channel DMA + linked lists (`src/dma.js`) |
| Drawing | XOR sprites | scanline tile PPU | **triangle rasterizer** → VRAM (`src/gpu.js`) |
| 3D math | — | — | **the GTE — genuinely new** (`src/gte.js`) |
| Present | display→canvas | 160×144→canvas | VRAM window→canvas (`index.html`) |

## Three things that are actually new versus the Game Boy

1. **Delay slots.** The instruction right after a branch always runs, and a
   load's result isn't visible until one instruction later. See `docs/10-cpu.md`.
2. **A rasterizer instead of a tile engine.** The GPU draws arbitrary triangles
   with gouraud shading and textures, into a 1 MB VRAM you can read back. See
   `docs/50-gpu.md`.
3. **The GTE.** A fixed-point vector unit for 3D. There is no Game Boy analogue,
   so `docs/60-gte.md` builds it up from scratch.

## Where time comes from

There's one place time advances: `PSX.step()` in `src/psx.js`. It runs one CPU
instruction, ticks the timers, and once per "frame" raises the VBLANK interrupt.
Everything else hangs off that — exactly like the Game Boy's `stepInstruction`.

## Reading order

`10-cpu` → `20-memory` → `30-interrupts-timers` → `40-dma` → `50-gpu` → `60-gte`,
then `90-verify` for how each part was checked against real test ROMs.
