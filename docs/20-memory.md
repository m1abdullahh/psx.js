# Memory (the MMU) — `src/mmu.js`

Same job as the Game Boy MMU: every CPU read/write comes here and gets routed to
the right place — RAM, the scratchpad, the BIOS ROM, or a hardware register. The
only new idea is **segments**.

## The one new idea: mirrored segments

A PS1 program issues 32-bit *virtual* addresses, but the top 3 bits just pick a
"view" of the same low physical memory:

```
KUSEG  0x00000000..0x7FFFFFFF   cached      physical = addr
KSEG0  0x80000000..0x9FFFFFFF   cached      physical = addr & 0x1FFFFFFF
KSEG1  0xA0000000..0xBFFFFFFF   uncached    physical = addr & 0x1FFFFFFF
KSEG2  0xC0000000..0xFFFFFFFF   (cache control register only)
```

So `0x00000000`, `0x80000000` and `0xA0000000` are the same first byte of RAM.
We collapse that with a per-region AND mask (`REGION_MASK[addr >>> 29]`) and then
dispatch on the physical address. Cached vs uncached doesn't matter for us — we
don't emulate the cache — but games flip between KSEG0 and KSEG1 constantly, so
the masking has to be right. (`test/mmu.test.js` checks all three views alias.)

## The physical map

```
0x00000000  2 MB   RAM        (mirrored up through 0x007FFFFF)
0x1F800000  1 KB   scratchpad (the D-cache used as fast RAM)
0x1F801000  4 KB   I/O ports  (hardware registers)
0x1FC00000  512 KB BIOS ROM   (read-only; reset vector at 0xBFC00000)
```

## I/O is a dispatch table

`0x1F801000..0x1F801FFF` is the register window. `loadIO`/`storeIO` route each
sub-range to the owning device (interrupts, DMA, timers, GPU, SPU, CD-ROM, SIO).
Two things worth knowing:

- Devices are wired in by `psx.js` and are *null-safe*: an unwired register reads
  0 and swallows writes, so the CPU keeps running while a subsystem is a stub.
  This is how the machine booted before the GPU existed.
- Accesses are width-sensitive (8/16/32-bit). Most registers want 32-bit, but the
  CPU can poke individual bytes, and a few tests check that specifically.

## Instruction fetch is stricter than data

You can *read data* from the scratchpad or an I/O port, but you can't *execute*
from them — the instruction cache can't be filled from those regions, so a fetch
there is a bus error. `CPU.canExecute()` enforces that (only RAM and BIOS are
executable), which is exactly what the `cpu/code-in-io` test checks.
