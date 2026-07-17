# How it's verified

Two kinds of checks, the same pattern we used for the Game Boy: hand-written unit
tests for the fiddly logic, and **real PS1 test ROMs** for the "does it match
hardware" question — all runnable with no copyrighted BIOS or game.

## Unit tests (`node --test`)

45 tests covering the parts where a subtle bug hides:

- `cpu.test.js` / `cop0.test.js` — delay slots (branch and load), overflow traps,
  `LWL/LWR`, signed vs unsigned, mult/div edge cases, exception vectors + `RFE`.
- `mmu.test.js` — the three segment views aliasing the same RAM, little-endian
  access, mirroring, read-only BIOS.
- `timers.test.js` — counting, target reset, IRQ, the /8 clock.
- `dma.test.js` — OTC table building, GPU linked-list walking, the DICR interrupt.
- `gte.test.js` — RTPS pass-through, register sign-extension, FLAG masking, NCLIP,
  and the 3D-cube demo covering real geometry.
- `exe.test.js` — the PS-EXE loader and the HLE-TTY path end to end.

## Real test ROMs (JaCzekanski `ps1-tests`, in `roms/ps1-tests/`)

These are self-checking PS-EXE programs. We sideload them (no BIOS needed) and
either read their TTY verdict or compare the VRAM they render against the
reference image they ship. Tooling: `tools/run-exe.js`, `tools/screenshot.js`,
`tools/gate.js`.

| Area | Result |
|------|--------|
| `cpu/cop` | **pass** (COP0 enable/disable, both subtests) |
| `cpu/code-in-io` | RAM execution pass; scratchpad/IO bus-error implemented |
| `gte/test-all` | **all 50 register tests pass**; opcode arithmetic matches hardware |
| `dma/otc-test` | **11/15** (misses are OTC-channel register-bit quirks) |
| `dma/chain-looping` | linked-list chains finish + raise IRQ correctly |
| `timers` | system-clock counter reads back consistent, deterministic values |
| `gpu/quad` | **99.7%** pixels vs reference |
| `gpu/clut-cache` | **99.8%** (textured + palette) |
| `gpu/lines` | **99.7%** |
| `gpu/triangle` | **94.8%** (Gouraud) |

Reproduce any of them:

```
node --test                                             # unit tests
node tools/run-exe.js roms/ps1-tests/cpu/cop/cop.exe     # a TTY test
node tools/screenshot.js roms/ps1-tests/gpu/quad/quad.exe  # render + ASCII
node tools/gate.js gpu                                   # a whole category
node tools/demo3d.js cube.png                            # GTE + GPU pipeline
```

## Known limitations (deliberate scope)

- **No cycle-exact timing.** One "cycle" per instruction; memory-access timing and
  the GPU dot-clock/h-blank aren't modelled. So the `cpu/access-time`,
  `io-access-bitwidth` and scanline-timed tests — which wait on the BIOS event
  system and exact cycle counts — don't complete on the pure-HLE path.
- **GTE long tail.** Register tests all pass and the math matches, but one `RTPS`
  `sf=0` edge and a few FLAG-bit corners aren't bit-exact. Games don't rely on it.
- **Peripherals** (CD-ROM, SPU audio, MDEC, controllers) are the best-effort
  Tier-B layer; see the README for exactly what's present.

## Real BIOS boot + disc loading (Tier-B, in progress)

Drop a real `bios.bin` in `roms/bios/` and the emulator boots the genuine
PlayStation kernel **to its boot logo**; with a disc, it reads the disc and loads
the game to its license/boot screen. Three fixes got it there — each found by
instrumenting the boot (`tools/trace-bios.js`), not by guessing:

1. **HLE hand-off for the kernel bootstrap.** With no BIOS the A0/B0/C0 vector
   slots stay empty, so the HLE shim always handles those calls (this is what lets
   test ROMs print). With a real BIOS the shim fires *only while the slots are
   still empty* — the cold boot — and steps aside the instant the kernel installs
   its real dispatchers. (`src/cpu.js` step(), `PSX.loadBios`.)
2. **CPU cache isolation** — the real bug behind the early crash. When `SR` bit 16
   (IsC) is set, data stores are absorbed by the cache and must *not* reach RAM.
   The BIOS uses this to scrub its instruction cache by writing to low addresses;
   without it, those writes zeroed the freshly-installed exception vectors and
   kernel dispatchers in RAM, so the next kernel call jumped into wiped memory.
   Gating stores on IsC (`CPU.bWrite*`) fixed the whole boot. This was the classic
   "needs a reference trace" divergence — but it turned out to be a single missing
   feature, caught by auditing the instructions the BIOS leans on.
3. **Timer 1 h-blank clock.** After the logo the BIOS spins until Timer 1 stops
   changing between two reads — which only happens if Timer 1 is clocked at the
   scanline (h-blank) rate, not the system clock. Clocking Timers 0/1 from the
   dot-clock / h-blank approximations (`src/timers.js`) makes that loop terminate.

**Disc path.** `src/cdrom.js` + `src/disc.js` implement the CD-ROM command/response
state machine (INT1–INT5) and sector streaming over DMA channel 3. Booting Tekken 3,
the BIOS runs the real loader sequence — `GetID` (licensed), `Setloc`/`SeekL`/`ReadN`
over the ISO9660 filesystem, streaming the executable into RAM — and reaches the
game's license screen. (`test/cdrom.test.js` covers GetStat/GetID/read.)

**The Tekken 3 CD mystery — solved.** For a while the game booted, ran, and then
re-read the ISO volume descriptor (LBA 16) forever, rejecting data we could prove
was byte-correct. The break came from a **PC-attributed I/O trace** (log every CD
and DMA register access with the game PC that made it, then disassemble those
functions from RAM). The trace showed the game draining one sector with **two
DMAs** — 12 bytes (header + subheader) into one buffer, then the 2048 data bytes
into another — re-asserting the "want data" bit (register 3, bit 7 = BFRD) between
them. Our controller re-latched the FIFO **on every write of that bit**, resetting
the read pointer to 0 — so the second DMA got the sector shifted by −12 bytes, the
game's `CD001` check failed, and it retried forever. On hardware BFRD latches only
on the **0→1 transition**; a redundant set leaves the pointer alone. One line of
semantics (`src/cdrom.js`), found by tracing, not guessing.

Two more protocol fixes landed with it (also from reading the trace + psx-spx):
**hardware-rate sector pacing** (one sector per 451,584 cycles, half that at double
speed — delivering sectors too fast fires "data ready" interrupts in windows that
are impossible on hardware, which CD libraries treat as errors), and the interrupt
**enable register is a bitmask** (bit n−1 enables INTn), plus a live status byte
(read/seek bits reflect the drive state) and correct command-busy semantics.

**Result:** Tekken 3 accepts the filesystem, walks the directory, and **streams its
game assets** — seeks across the whole disc (sectors 33k…266k), loads textures,
fonts, palettes and character sheets into VRAM, and runs its engine continuously.

**Still ahead** to actually *fight*: MDEC for the FMV attract movie, real SPU audio,
GTE/timing hardening for gameplay, and interpreter speed for real-time play.

## b12 — the flickering fighters, or: why the GTE must wrap at 32 bits

Symptom (reported from real play): in practice mode, a character would collapse
into a spiky shard **for a single frame**, at a steady rhythm — and the rhythm
belonged to the character. Nina flickered at 2–3 Hz, King and Paul near 1 Hz,
Jin slowest. Two DMA-timing builds (b10/b11) softened but never cured it.
A frequency tied to *which character is on screen* is not a bus-timing symptom;
it is a *data*-dependent symptom — something in the math goes wrong whenever a
character's animation sweeps through particular values.

The reproduction that cracked it: run the attract-mode demo fight headlessly and
diff **every consecutive frame** (a glitch frame differs sharply from both
neighbors while the neighbors match each other — camera cuts fail that test).
The fight turned out to be corrupt nearly *continuously* — stage and HUD
perfect, fighters shredded — fight animations swing joint values much harder
than idle stances. Better still, the long-ignored last failure in
`gte/test-all` (test 51, RTPS with `sf=0`) had the same signature: IR registers
saturating to the **wrong sign**.

The hardware rule we were missing: the GTE's MAC accumulators are 44-bit
internally, but the MAC *registers* store only the low 32 bits — and **IR
saturation judges the stored 32-bit value, not the true 44-bit one**. A large
positive result whose low 32 bits look negative saturates to −0x8000 where the
true value would give +0x7fff. With `sf=1` the >>12 shift keeps everything
inside 32 bits, so ordinary projection never notices; `sf=0` — exactly what
games use for full-precision skeleton math (Tekken: MVMVA `sf=0`) — crosses the
boundary whenever the animation data gets big enough. Once per animation cycle,
per character. Hence the per-character hertz.

Fixing test 51 un-gated the rest of the suite (it stops at the first failure —
1,099 opcode tests had *never run*), and those flushed out a whole nest:
per-step 44-bit truncation of dot products (each addition wraps, and different
steps can overflow in different directions), screen-Y's missing MAC0 overflow
check, OP and the lighting matrix reading IR values their own earlier rows had
already overwritten (hardware latches the vector up front), the depth-cue
family computed at 1/4096 of hardware scale with a flagless inner clamp, the
MVMVA far-color translation bug, the "garbage matrix" built from the RGBC red
byte — and DCPL/DPCT living on the wrong opcodes entirely (0x29/0x2A).

**Result: `gte/test-all` 1150/1150.** The attract fight now renders clean
frame-by-frame — knockdowns, camera cuts, close-ups — where before the fix the
same run showed fighters as green shards. Found by a frame-differ, convicted by
a test ROM, fixed by an emulator that finally wraps where the silicon wraps.
