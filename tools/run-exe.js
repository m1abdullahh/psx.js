// run-exe.js — sideload a PS-EXE, run it, print its TTY output.
//
// Usage:  node tools/run-exe.js path/to/test.exe
//
// Also exported as runExe(bytes) for use by tests and tools/gate.js. The run
// stops when the program goes quiet (no new TTY output for a while) — most test
// programs print their result and then spin in an infinite loop.

import { readFileSync } from 'node:fs';
import { PSX } from '../src/psx.js';
import { loadExe } from '../src/exe.js';

export function runExe(bytes, { maxSteps = 60_000_000, idleLimit = 800_000, onChar = null } = {}) {
  const psx = new PSX();

  // Track output lines so we can bail out of a hung program that's just
  // spamming the same line forever (e.g. "VSync: timeout" when a test needs
  // the BIOS event system we don't provide on the HLE path).
  let curLine = '', lastLine = null, repeat = 0, hang = false;
  psx.bios.onChar = (c) => {
    if (onChar) onChar(c);
    if (c === '\n') {
      if (curLine === lastLine) { if (++repeat > 40) hang = true; }
      else { lastLine = curLine; repeat = 0; }
      curLine = '';
    } else if (curLine.length < 256) curLine += c;
  };
  loadExe(psx, bytes);

  let lastLen = 0, idle = 0, steps = 0;
  for (; steps < maxSteps; steps++) {
    psx.step();
    if (hang) break;
    if (psx.bios.tty.length !== lastLen) { lastLen = psx.bios.tty.length; idle = 0; }
    else if (++idle >= idleLimit) break;
  }
  return { psx, tty: psx.bios.tty, steps, hang };
}

// Heuristic pass/fail for the JaCzekanski-style test output.
export function verdict(tty) {
  const t = tty.toLowerCase();
  if (/\bfail(ed|ure)?\b/.test(t) || /not ok/.test(t) || /\berror\b/.test(t)) return 'FAIL';
  if (/\bpass(ed)?\b/.test(t) || /\bok\b/.test(t) || /\bdone\b/.test(t) || /success/.test(t)) return 'OK';
  return '?';
}

// CLI
if (import.meta.url === `file://${process.argv[1]}`) {
  const path = process.argv[2];
  if (!path) { console.error('usage: node tools/run-exe.js <file.exe>'); process.exit(2); }
  const bytes = new Uint8Array(readFileSync(path));
  const { tty, steps } = runExe(bytes, { onChar: (c) => process.stdout.write(c) });
  console.error(`\n--- ${steps} steps, verdict: ${verdict(tty)} ---`);
}
