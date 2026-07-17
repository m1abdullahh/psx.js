# The GTE (Geometry Transformation Engine) — `src/gte.js`

This is the one part with **no Game Boy analogue**, so we build it from scratch.

## Why it exists

The MIPS CPU has no floating-point unit. But 3D needs lots of multiply-add: rotate
a vertex by a matrix, project it through a perspective divide, light it. Doing
that in software on an integer CPU would be far too slow. So the PS1 bolts on a
**fixed-point vector coprocessor** — coprocessor 2, the GTE. Games load vertices
and matrices into it, fire an operation, and read back screen coordinates and
colours.

## Fixed point in one paragraph

There's no `float`. A value like `1.0` is stored as the integer `4096` (that's
`1 << 12`) — the low 12 bits are the fraction. Multiply two such numbers and you
get a result with 24 fraction bits, so you shift right by 12 to get back to
12-bit fraction. That shift is the `sf` ("shift fraction") flag on most GTE
commands. Matrix entries and coordinates are 16-bit; products accumulate in 44-bit
`MAC` registers; results saturate down into 16-bit `IR` registers. A big **FLAG**
register records every saturation/overflow so software can detect precision loss.

## The registers (the confusing part)

There are 32 *data* registers and 32 *control* registers, and they're irregular:
some are 16-bit and read back sign-extended, some pairs pack two values into one
32-bit word (e.g. a vertex's X and Y), and a few are FIFOs (the screen-XY and
screen-Z registers shift when you write them). The getters near the top of
`gte.js` name every field; the read/write methods handle the sign-extension and
FIFO quirks. Getting these exactly right is what makes the register tests pass.

## The operations

- **RTPS / RTPT** — the headline act: **R**otate, **T**ranslate, **P**erspective
  transform one vertex (RTPS) or three (RTPT). Rotate by the matrix, add the
  translation, divide by Z (the perspective divide, using a Newton-Raphson
  reciprocal and the `UNR` table for exactness), and push the resulting screen
  X/Y and depth into their FIFOs. This is what turns a 3D model into 2D triangles
  the GPU can draw.
- **MVMVA** — general matrix × vector + vector; the flag bits pick which matrix,
  vector and translation to use.
- **NCLIP** — signed area of the screen triangle; its sign tells you the winding,
  i.e. whether a face points toward or away from the camera (back-face culling).
- **AVSZ3 / AVSZ4** — average the vertices' Z into an ordering-table index, so the
  DMA can draw back-to-front.
- **The lighting family** (NCDS/NCDT/NCCS/…) — normal × light matrix, then colour
  matrix, plus background/far colour, modulated by the vertex colour.
- **SQR, OP, GPF, GPL, DPCS, INTPL** — squares, cross products, and colour
  interpolation helpers.

## How to see it work

`tools/demo3d.js` builds a rotation matrix, hands a cube's faces to the GTE
(RTPT), and draws the projected triangles through the GPU:

```
node tools/demo3d.js cube.png 0.6
```

You get a recognizable, perspective-correct cube — proof that the GTE's projection
and the GPU's rasterizer agree.

## Honest accuracy note

The GTE passes **all 50 register tests** in `gte/test-all`, and its arithmetic
matches hardware on the opcode tests — every data register comes out right. Full
bit-exact behaviour on one `RTPS` edge case (`sf=0`) and a few FLAG-bit corners is
still off; that's the notorious GTE long tail, and games don't depend on it for
rendering. The FLAG register semantics (masking, the computed error bit, and the
IR-saturation bit positions) *are* modelled — see `recomputeFlag`.

## Verified by

`test/gte.test.js` (RTPS pass-through, register sign-extension, FLAG masking,
NCLIP, and the cube demo), plus the `gte/test-all` register suite.
