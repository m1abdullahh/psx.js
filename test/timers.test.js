import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Interrupts, IRQ } from '../src/interrupts.js';
import { Timers } from '../src/timers.js';

const T0 = 0x1f801100; // timer 0 registers

test('a timer counts up with the system clock', () => {
  const t = new Timers(new Interrupts());
  t.step(100);
  assert.equal(t.load(T0 + 0), 100);
});

test('reading the mode register clears the reached-* flags', () => {
  const t = new Timers(new Interrupts());
  t.store(T0 + 8, 0, 10);   // target = 10
  t.store(T0 + 4, 0, 0x08); // reset-on-target
  t.step(15);               // crosses the target
  const mode = t.load(T0 + 4);
  assert.equal((mode >> 11) & 1, 1, 'reached-target flag set on read');
  assert.equal((t.load(T0 + 4) >> 11) & 1, 0, 'flag cleared by the read');
});

test('reset-on-target wraps the counter at the target', () => {
  const t = new Timers(new Interrupts());
  t.store(T0 + 8, 0, 10);   // target
  t.store(T0 + 4, 0, 0x08); // reset when value == target
  t.step(13);
  assert.equal(t.load(T0 + 0), 3, 'counter wrapped: 13 - 10');
});

test('IRQ-on-target raises the timer interrupt', () => {
  const intc = new Interrupts();
  const t = new Timers(intc);
  t.store(T0 + 8, 0, 50);   // target
  t.store(T0 + 4, 0, 0x10); // IRQ when value == target
  t.step(60);
  assert.equal((intc.stat >> IRQ.TIMER0) & 1, 1);
});

test('timer 2 with the /8 clock source counts eight times slower', () => {
  const t = new Timers(new Interrupts());
  const T2 = 0x1f801120;
  t.store(T2 + 4, 0, 0x200); // clock source = 2 -> sysclock/8
  t.step(80);
  assert.equal(t.load(T2 + 0), 10);
});
