# Interrupts & timers — `src/interrupts.js`, `src/timers.js`

## Interrupts: three gates instead of two

The Game Boy had `IF` (requested) and `IE` (enabled). The PS1 adds a third gate:

```
device raises its bit  ->  I_STAT
                           I_STAT & I_MASK  ->  CPU external line (CAUSE bit 10)
                                                COP0 says interrupts on  ->  taken
```

- `I_STAT` (0x1F801070): a device sets its bit when it wants attention.
- `I_MASK` (0x1F801074): a bit lets that interrupt through.
- If any bit is set in *both*, the interrupt controller pulls the CPU's external
  line high. The CPU only acts on it if COP0's `SR` enables interrupts.

The classic gotcha, and it's in the code: writing `I_STAT` can only *clear* bits,
never set them — a written 0 acknowledges (clears) the bit, a written 1 leaves it
alone (`writeStat`). Forget this and you either never acknowledge interrupts (they
re-fire forever) or you accidentally raise ones no device asked for.

The interrupt sources are the `IRQ` enum: VBLANK, GPU, CD-ROM, DMA, the three
timers, controller, SIO, SPU, PIO.

## Timers: three of them, each with a target

The Game Boy had DIV and TIMA. The PS1 has three 16-bit "root counters", each with
a current value, a **target**, and a mode register (`src/timers.js`). A timer can:

- reset to 0 when it reaches the target (mode bit 3), or just wrap at 0xFFFF;
- raise its interrupt on reaching the target (bit 4) or on wrapping (bit 5);
- be clocked by different sources — the system clock, the system clock / 8, or
  the GPU's dot-clock / h-blank.

Reading the mode register clears the "reached target / reached 0xFFFF" flags — a
read has a side effect, which is easy to miss.

## Honest limitation

We drive the timers from the CPU instruction count (one "cycle" per instruction),
and the dot-clock / h-blank sources fall back to the system clock because we don't
model per-pixel GPU timing. That's fine for timekeeping and interrupts — the real
`timers` test reads back consistent, deterministic counts — but it is *not*
cycle-exact, so scanline-timed raster tricks aren't reproduced. That's a
deliberate scope choice (see `docs/90-verify.md`).

## Verified by

`test/timers.test.js` (counting, target reset, IRQ, the /8 clock) and the
`timers` test ROM (system-clock timer read-back).
