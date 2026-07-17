# The CPU (MIPS R3000A) — `src/cpu.js`, `src/cop0.js`

The loop is the one you already know: fetch a 32-bit word, decode it, execute it.
MIPS makes decoding *easier* than the Game Boy (fixed 32-bit instructions, regular
bit-fields) but adds three wrinkles.

## New idea 1: delay slots

Real MIPS is pipelined, and the PS1 exposes that to software:

- **Branch-delay slot.** The instruction *after* a branch or jump always executes
  before the branch takes effect.

  ```asm
  beq  r1, r2, target   ; if r1==r2, branch...
  addiu r3, r3, 1        ; ...but THIS runs first, always
  ```

- **Load-delay slot.** The instruction right after a load still sees the *old*
  value of the loaded register.

  ```asm
  lw   r5, 0(r4)        ; r5 <- memory
  addu r6, r5, r0       ; r6 gets the OLD r5, not what we just loaded
  ```

We model both with a two-register-file trick borrowed from the simias/Rustation
guide: reads come from `regs`, writes go to `outRegs`, and we copy
`outRegs → regs` at the very end of each instruction (`commit()`). A load doesn't
write its register directly — it schedules a *pending* load (`delayedLoad`) that
lands at the top of the next instruction. Because reads see `regs` (not yet
updated) while the pending value sits in `outRegs`, the "next instruction sees the
old value" behaviour falls out for free. Branches just set `nextPc`; keeping both
`pc` and `nextPc` makes the branch-delay slot automatic.

See the unit tests in `test/cpu.test.js` — there's one named test for each of
these behaviours.

## New idea 2: flags live in a coprocessor (COP0)

The Game Boy jumped to a fixed address on an interrupt. MIPS routes every
exception — interrupts, `SYSCALL`, arithmetic overflow, bad addresses — through
**COP0** (`src/cop0.js`):

- `SR` (status) holds the master interrupt-enable and a small stack of
  (enable, mode) pairs that gets pushed on an exception and popped by `RFE`.
- `CAUSE` records *why* the exception happened.
- `EPC` is the return address.

`enterException()` does the push + records the cause + returns the vector to jump
to; `returnFromException()` pops. An external interrupt only fires if the device
line (from `src/interrupts.js`) is set, its mask bit is set, *and* `SR` says
interrupts are on — three gates, versus the Game Boy's two.

## New idea 3: trapping vs non-trapping math, and unaligned loads

- `ADD/ADDI/SUB` trap on signed overflow (raise an exception); `ADDU/ADDIU/SUBU`
  silently wrap. Mixing these up is a classic bug.
- `LWL/LWR/SWL/SWR` load/store *unaligned* words by merging two aligned accesses.
  `LWL/LWR` even read the in-flight (pending-load) register value so a matching
  pair assembles one word across a boundary.

## The HLE-BIOS hook (so we can run things without a BIOS)

On real hardware, `printf` ends up calling a BIOS routine reached by jumping to
address `0xA0`, `0xB0` or `0xC0` with a function number in `$t1`. Since we don't
ship a BIOS, `step()` intercepts execution reaching those addresses and emulates
the console-output functions directly (`src/bios.js`). That's what lets the test
ROMs print their pass/fail text. (Load a real BIOS and this shim turns off.)

## Verified by

`test/cpu.test.js` + `test/cop0.test.js` (hand-written MIPS), and the real
`cpu/cop` test ROM which exercises COP0 enable/disable and passes.
