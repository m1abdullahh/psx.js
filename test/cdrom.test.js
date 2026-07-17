import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Interrupts, IRQ } from '../src/interrupts.js';
import { CDROM } from '../src/cdrom.js';
import { Disc } from '../src/disc.js';

const S = { INDEX: 0x1f801800, CMD: 0x1f801801, PARAM: 0x1f801802, REQ: 0x1f801803 };

function setIndex(cd, i) { cd.store(S.INDEX, 8, i); }
function enableIrq(cd) { setIndex(cd, 1); cd.store(S.PARAM, 8, 0x1f); }   // IE = all
function send(cd, cmd, params = []) { setIndex(cd, 0); for (const p of params) cd.store(S.PARAM, 8, p); cd.store(S.CMD, 8, cmd); }

// step until an interrupt is pending, then drain + acknowledge it
function pump(cd) {
  for (let i = 0; i < 500000 && cd.iflag === 0; i++) cd.step(1000);
  setIndex(cd, 1);
  const type = cd.load(S.REQ) & 7;
  const resp = [];
  while (cd.load(S.INDEX) & 0x20) resp.push(cd.load(S.CMD));
  cd.store(S.REQ, 8, 0x07); // ack INT1-3
  return { type, resp };
}

// a fake 4-sector disc where user data byte 0 encodes the LBA
function fakeDisc() {
  const bytes = new Uint8Array(2352 * 4);
  for (let lba = 0; lba < 4; lba++) bytes[lba * 2352 + 24] = 0xa0 + lba;
  return Disc.fromBytes(bytes);
}

test('MSF converts to LBA with the 2-second lead-in', () => {
  assert.equal(Disc.msfToLba(0, 2, 0), 0);
  assert.equal(Disc.msfToLba(0, 2, 16), 16);
});

test('GetStat returns the drive status via INT3', () => {
  const cd = new CDROM(new Interrupts());
  cd.setDisc(fakeDisc());
  enableIrq(cd);
  send(cd, 0x01);
  const { type, resp } = pump(cd);
  assert.equal(type, 3);
  assert.equal(resp[0] & 0x02, 0x02, 'motor on');
});

test('GetID reports a licensed disc (INT3 then INT2 with region)', () => {
  const intc = new Interrupts();
  const cd = new CDROM(intc);
  cd.setDisc(fakeDisc());
  enableIrq(cd);
  send(cd, 0x1a);
  const first = pump(cd);
  assert.equal(first.type, 3);
  const second = pump(cd);
  assert.equal(second.type, 2, 'second response is INT2');
  assert.equal((intc.stat >> IRQ.CDROM) & 1, 1, 'CD-ROM interrupt raised');
  const region = String.fromCharCode(...second.resp.slice(4, 8));
  assert.equal(region, 'SCEA');
});

test('Setloc + ReadN streams sector data out through the DMA read', () => {
  const cd = new CDROM(new Interrupts());
  cd.setDisc(fakeDisc());
  enableIrq(cd);
  send(cd, 0x02, [0x00, 0x02, 0x00]); // Setloc 00:02:00 -> LBA 0
  pump(cd);
  send(cd, 0x06);                      // ReadN
  pump(cd);                            // INT3 ack
  const first = pump(cd);              // INT1: a sector is ready
  assert.equal(first.type, 1);
  setIndex(cd, 0);
  cd.store(S.REQ, 8, 0x80);            // request the data into the FIFO
  const word = cd.dmaRead();
  assert.equal(word & 0xff, 0xa0, 'first user-data byte of sector 0');
});
