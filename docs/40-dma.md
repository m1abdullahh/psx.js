# DMA — `src/dma.js`

DMA is a copy engine: it moves blocks of memory between RAM and a device without
the CPU copying word by word. The Game Boy had exactly one, hard-wired to copy
sprite data (OAM DMA). The PS1 has **seven general channels**:

```
0 MDECin   1 MDECout   2 GPU   3 CD-ROM   4 SPU   5 PIO   6 OTC
```

Each channel has three registers: `MADR` (the RAM address), `BCR` (how much), and
`CHCR` (control — direction, address step, sync mode, and the start bit). Writing
`CHCR` with the start bit set kicks the transfer, which we run to completion
immediately (the CPU is stalled during a real DMA anyway).

## Three sync modes cover every use

- **Burst (mode 0):** move `BCR` words in one shot. Used by CD-ROM, SPU, and OTC.
- **Block (mode 1):** move (block size × block count) words. Used for VRAM image
  uploads and MDEC.
- **Linked-list (mode 2):** the important one. Walk a chain of GPU command packets
  in RAM. Each node's top byte is a word count and its low 24 bits point at the
  next node; `0xFFFFFF` ends the chain. This is how a game hands the GPU a whole
  frame's worth of drawing in one go.

## The OTC channel is special

Channel 6, "ordering table clear", doesn't touch a device. It writes an *empty*
linked list backwards through RAM (`runOTC`): each entry points at the previous
address, and the last one is the `0xFFFFFF` terminator. Games then fill this
skeleton with draw commands, sorted back-to-front — the PS1's substitute for a
depth buffer (it has none; see `docs/50-gpu.md`).

## Gotchas that bit us

- **DPCR enables channels.** A channel won't run unless its enable bit is set in
  `DPCR` (0x1F8010F0). The power-on default only enables *some* channels — a game
  (and our unit test) must enable channel 2 before the GPU DMA works.
- **DICR is the interrupt register.** Per-channel flags plus a master enable; the
  master flag (bit 31) is *computed*, and writing a 1 to a flag bit clears it.

## Verified by

`test/dma.test.js` (OTC table building, linked-list walking, the DICR interrupt)
and the real `dma/otc-test` (11/15 subtests; the misses are OTC-channel register
bit-hardwiring quirks, not the transfer logic).
