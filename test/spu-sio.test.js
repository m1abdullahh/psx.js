import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SPU } from '../src/spu.js';
import { SIO, PAD } from '../src/sio.js';
import { Interrupts, IRQ } from '../src/interrupts.js';

test('SPUSTAT mirrors the SPUCNT mode bits (so init loops finish)', () => {
  const spu = new SPU();
  spu.store(0x1f801daa, 16, 0x8025); // SPUCNT: enable + some mode bits
  assert.equal(spu.load(0x1f801dae, 16) & 0x3f, 0x25, 'SPUSTAT low bits echo SPUCNT');
});

test('SPU sound-RAM transfer stores and advances the address', () => {
  const spu = new SPU();
  spu.store(0x1f801da6, 16, 0x0100);   // transfer address (in 8-byte units) -> 0x800
  spu.store(0x1f801da8, 16, 0xbeef);   // FIFO write
  assert.equal(spu.ram[0x800], 0xef);
  assert.equal(spu.ram[0x801], 0xbe);
});

// Upload a tiny looping ADPCM sample (constant amplitude), key a voice on, and
// pull mixed audio - the whole synthesis path in one test.
function primeVoice(spu) {
  // transfer a 16-byte block to sound RAM @ 0x1000: shift=2 filter=0,
  // flags = end+repeat (single-block loop), nibbles all 1 -> samples ~1024
  spu.store(0x1f801da6, 16, 0x1000 >> 3);
  spu.store(0x1f801da8, 16, 0x0302);              // hdr (shift=2) | flags (0x03) << 8
  for (let i = 0; i < 7; i++) spu.store(0x1f801da8, 16, 0x1111);
  // voice 0: start @ 0x1000, pitch = 1:1, full volume, instant attack
  spu.store(0x1f801c06, 16, 0x1000 >> 3);
  spu.store(0x1f801c04, 16, 0x1000);
  spu.store(0x1f801c00, 16, 0x3fff);
  spu.store(0x1f801c02, 16, 0x3fff);
  spu.store(0x1f801c08, 16, 0x000f);              // ADSR1: fast attack, sustain level max
  spu.store(0x1f801c0a, 16, 0x0000);
  spu.store(0x1f801daa, 16, 0xc000);              // SPUCNT: enable + unmute
  spu.store(0x1f801d88, 16, 0x0001);              // KON voice 0
}

test('a keyed voice decodes ADPCM and produces audio', () => {
  const spu = new SPU();
  primeVoice(spu);
  const L = new Float32Array(256), R = new Float32Array(256);
  spu.mix(L, R);
  assert.equal(spu.activeVoices(), 1);
  const peak = Math.max(...L.map(Math.abs));
  assert.ok(peak > 0.01, `audible output, peak=${peak.toFixed(4)}`);
  assert.equal(spu.load(0x1f801d9c, 16) & 1, 1, 'ENDX set after the loop point');
});

test('key-off releases the voice to silence', () => {
  const spu = new SPU();
  primeVoice(spu);
  const L = new Float32Array(256), R = new Float32Array(256);
  spu.mix(L, R);
  spu.store(0x1f801d8c, 16, 0x0001);              // KOFF voice 0
  for (let i = 0; i < 40; i++) spu.mix(L, R);     // let the release run out
  assert.equal(spu.activeVoices(), 0);
  assert.equal(Math.max(...L.map(Math.abs)), 0);
});

test('32-bit register writes split into two halfwords (KON via store32)', () => {
  const spu = new SPU();
  primeVoice(spu);
  spu.store(0x1f801c06 + 0x10, 16, 0x1000 >> 3);  // voice 1 start
  spu.store(0x1f801c04 + 0x10, 16, 0x1000);
  spu.store(0x1f801d88, 32, 0x00000002);          // 32-bit KON write keys voice 1
  assert.equal(spu.voices[1].phase, 'attack');
});

test('a digital pad answers the read handshake', () => {
  const intc = new Interrupts();
  const sio = new SIO(intc);
  const D = 0x1f801040;
  const xchg = (tx) => { sio.store(D, 8, tx); return sio.load(D, 8); };
  assert.equal(xchg(0x01), 0xff);   // address controller
  assert.equal(xchg(0x42), 0x41);   // read cmd -> digital pad id
  assert.equal(xchg(0x00), 0x5a);   // id tail
  assert.equal(xchg(0x00), 0xff);   // buttons lo (all released = 0xff)
  assert.equal(xchg(0x00), 0xff);   // buttons hi
  sio.step(400);                    // /ACK is delayed like real hardware (~300 cycles)
  assert.equal((intc.stat >> IRQ.CONTROLLER) & 1, 1, 'controller ACK raised the interrupt');
});

test('a pressed button reads as a 0 bit', () => {
  const sio = new SIO(new Interrupts());
  const D = 0x1f801040;
  sio.setButton(PAD.cross, true); // cross = bit 14 -> in the high byte
  const xchg = (tx) => { sio.store(D, 8, tx); return sio.load(D, 8); };
  xchg(0x01); xchg(0x42); xchg(0x00);
  const lo = xchg(0x00), hi = xchg(0x00);
  assert.equal(lo, 0xff, 'no low-byte buttons pressed');
  assert.equal(hi & (1 << 6), 0, 'cross (high-byte bit 6) reads as 0 = pressed');
});

test('no memory card present (address 0x81 gets no device response)', () => {
  const sio = new SIO(new Interrupts());
  const D = 0x1f801040;
  sio.store(D, 8, 0x81);
  assert.equal(sio.device, 0, 'memory card absent');
});
