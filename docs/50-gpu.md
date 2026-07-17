# The GPU (software rasterizer) — `src/gpu.js`

The Game Boy's PPU walked one scanline at a time and could only place tiles and
sprites on a grid. The PS1 GPU is a general **triangle rasterizer** drawing into a
1024×512 chunk of 16-bit video memory (**VRAM**). We render in software — writing
BGR555 pixels straight into a `Uint16Array` — because that mirrors the hardware
1:1 and keeps everything (dithering, blending, the mask bit, read-back) visible.

## The command stream

Two write ports:

- **GP0** (0x1F801810): drawing commands and pixel data.
- **GP1** (0x1F801814): display control (resolution, scanout position, reset).

GP0 is a *stream*: the top byte of the first word is the command; it tells us how
many parameter words follow; we buffer until we have them all, then draw
(`writeGP0` + `gp0Length`). Commands come either from the CPU storing to GP0 or,
far more often, from the DMA linked-list walker (`docs/40-dma.md`) feeding the
same `writeGP0`.

## What it can draw

- **Polygons** (0x20–0x3F): triangles and quads, flat or **Gouraud** (per-vertex
  colour interpolated), optionally **textured**.
- **Rectangles / sprites** (0x60–0x7F): fast axis-aligned blits, optionally
  textured — the closest thing to a Game Boy sprite.
- **Lines** (0x40–0x5F), including poly-lines.
- **VRAM transfers** (0x80/0xA0/0xC0): copy VRAM↔VRAM, upload CPU→VRAM (this is
  how textures get into VRAM), and read VRAM→CPU.
- **Draw settings** (0xE1–0xE6): texture page, texture window, draw area
  (clipping), draw offset, and the mask bit.

## The rasterizer itself

`fillTriangle` uses the standard edge-function / barycentric approach: compute the
signed area, bounding-box the triangle clipped to the draw area, and for each
pixel test the three edge functions. Inside, it interpolates the vertex colours
(Gouraud) and texture coordinates, samples the texture, optionally dithers and
blends, and writes the pixel.

Three details that matter:

- **No z-buffer.** The PS1 has none — order is everything. Games sort primitives
  back-to-front into an ordering table and the DMA draws them in that order
  (painter's algorithm). That's why OTC exists.
- **Textures + CLUT.** Textures are 4-bit or 8-bit palette indices (looked up in a
  Colour Look-Up Table elsewhere in VRAM) or direct 15-bit colour. Texel colour 0
  is transparent.
- **Semi-transparency, dithering, mask bit.** Four blend modes (`blend`), an
  optional ordered dither before the 5-bit colour truncation, and a per-pixel mask
  bit that can protect pixels from being overwritten.

## Present

`getRGBA()` converts the displayed rectangle of VRAM (position/size set via GP1)
into RGBA for a canvas — the same "framebuffer → canvas" step as the Game Boy,
just reading a window out of a much larger VRAM.

## Verified by

The `gpu/*` test ROMs, compared pixel-for-pixel against the reference `vram.png`
each ships (in 15-bit space). Representative results: **quad 99.7%,
clut-cache 99.8% (textured + palette), lines 99.7%, triangle 94.8%**. The residual
few percent are mostly dither/edge-rule differences. Run one yourself:
`node tools/screenshot.js roms/ps1-tests/gpu/quad/quad.exe`.
