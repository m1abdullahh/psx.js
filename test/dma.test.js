import { test } from 'node:test';
import assert from 'node:assert/strict';
import { PSX } from '../src/psx.js';

// DMA channel register base for channel N
const CH = (n) => 0x1f801080 + n * 0x10;

test('OTC (channel 6) writes a backwards-linked empty ordering table', () => {
  const psx = new PSX();
  psx.dma.dpcr |= 1 << 27;                     // enable channel 6
  psx.mmu.store32(CH(6) + 0x0, 0x1000);       // MADR = 0x1000
  psx.mmu.store32(CH(6) + 0x4, 4);            // 4 entries
  psx.mmu.store32(CH(6) + 0x8, 0x11000002);  // start + trigger, step -4

  assert.equal(psx.mmu.load32(0x1000) >>> 0, 0x0ffc);
  assert.equal(psx.mmu.load32(0x0ffc) >>> 0, 0x0ff8);
  assert.equal(psx.mmu.load32(0x0ff8) >>> 0, 0x0ff4);
  assert.equal(psx.mmu.load32(0x0ff4) >>> 0, 0xffffff, 'last node terminates the list');
});

test('GPU linked-list DMA walks packets and feeds GP0', () => {
  const psx = new PSX();
  const words = [];
  psx.dma.gpu = { writeGP0: (w) => words.push(w >>> 0) };
  psx.dma.dpcr |= 1 << 11; // enable channel 2 (GPU)

  // node0 @ 0x2000: 2 data words, then link to 0x2010
  psx.mmu.store32(0x2000, (2 << 24) | 0x2010);
  psx.mmu.store32(0x2004, 0xaaaa0001);
  psx.mmu.store32(0x2008, 0xaaaa0002);
  // node1 @ 0x2010: 1 data word, then end marker
  psx.mmu.store32(0x2010, (1 << 24) | 0xffffff);
  psx.mmu.store32(0x2014, 0xbbbb0003);

  psx.mmu.store32(CH(2) + 0x0, 0x2000);       // MADR
  psx.mmu.store32(CH(2) + 0x8, 0x01000401);   // start + linked-list + RAM->device

  assert.equal((psx.mmu.load32(CH(2) + 0x8) >>> 24) & 1, 1, 'busy during the grace window');
  psx.dma.step(60000);                         // past the deferral: walk happens atomically
  assert.deepEqual(words, [0xaaaa0001, 0xaaaa0002, 0xbbbb0003]);
  assert.equal((psx.mmu.load32(CH(2) + 0x8) >>> 24) & 1, 0, 'busy clears at completion');
});

test('a completed DMA raises the DMA interrupt when enabled in DICR', () => {
  const psx = new PSX();
  psx.dma.dpcr |= 1 << 27; // enable channel 6
  // enable channel-6 IRQ + master enable in DICR
  psx.mmu.store32(0x1f8010f4, (1 << 23) | (1 << (16 + 6)));
  psx.mmu.store32(CH(6) + 0x0, 0x1000);
  psx.mmu.store32(CH(6) + 0x4, 2);
  psx.mmu.store32(CH(6) + 0x8, 0x11000002);
  assert.equal((psx.intc.stat >> 3) & 1, 1, 'IRQ.DMA (bit 3) raised');
  assert.equal((psx.mmu.load32(0x1f8010f4) >>> 31) & 1, 1, 'DICR master flag set');
});
