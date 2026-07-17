// bios.js — two jobs.
//
//  1. Optionally hold a real BIOS ROM image (you drop your own dump in; none is
//     shipped, it's copyrighted). psx.js copies it into MMU BIOS space.
//
//  2. High-level-emulate the BIOS console output calls so test programs and
//     homebrew can print text WITHOUT a real BIOS. On hardware, code prints a
//     character by loading the function number into $t1 (r9) and jumping to a
//     fixed address — 0xA0, 0xB0 or 0xC0 — where the BIOS has installed a jump
//     table. We intercept execution reaching those addresses (see cpu.step) and
//     emulate the handful of functions that produce TTY output. Everything else
//     is a no-op return.
//
// Captured text is appended to `this.tty`; the harness reads it to judge pass/fail.

// $a0..$a3 are r4..r7
const A0 = 4, A1 = 5, A2 = 6, A3 = 7;

export class BIOS {
  constructor() {
    this.rom = null;        // Uint8Array(512K) or null
    this.hleEnabled = true; // intercept the TTY calls
    this.tty = '';
    this.onChar = null;     // optional live callback(ch)
  }

  loadRom(bytes) { this.rom = bytes; }

  putChar(code) {
    const ch = String.fromCharCode(code & 0xff);
    this.tty += ch;
    if (this.onChar) this.onChar(ch);
  }

  // Called by the CPU when execution reaches 0xA0 / 0xB0 / 0xC0.
  hleCall(cpu, base) {
    const fn = cpu.reg(9) & 0xff; // $t1
    if (base === 0xa0) {
      switch (fn) {
        case 0x3c: this.putChar(cpu.reg(A0)); break;           // std_out_putchar
        case 0x3e: this.puts(cpu, cpu.reg(A0)); break;         // std_out_puts
        case 0x3f: this.printf(cpu); break;                    // printf
        default: break;
      }
    } else if (base === 0xb0) {
      switch (fn) {
        case 0x3d: this.putChar(cpu.reg(A0)); break;           // std_out_putchar
        case 0x3f: this.puts(cpu, cpu.reg(A0)); break;         // std_out_puts
        default: break;
      }
    }
    // return to caller: jr $ra
    const ra = cpu.reg(31) >>> 0;
    cpu.pc = ra;
    cpu.nextPc = (ra + 4) >>> 0;
  }

  puts(cpu, ptr) {
    ptr >>>= 0;
    for (let i = 0; i < 0x10000; i++) {
      const c = cpu.bus.load8(ptr + i);
      if (c === 0) break;
      this.putChar(c);
    }
  }

  // A pragmatic printf: enough format specifiers for test-ROM output. Integer
  // args come from $a1.. then the stack; we don't emulate floats.
  printf(cpu) {
    let fmtPtr = cpu.reg(A0) >>> 0;
    const args = [cpu.reg(A1), cpu.reg(A2), cpu.reg(A3)];
    let stackOff = 16; // 4th+ args spill to the stack after the register slots
    let argi = 0;
    const nextArg = () => {
      if (argi < 3) return args[argi++] >>> 0;
      const v = cpu.bus.load32((cpu.reg(29) + stackOff) >>> 0); stackOff += 4; argi++; return v >>> 0;
    };

    const readStr = () => { let s = ''; while (true) { const c = cpu.bus.load8(fmtPtr++); if (!c) break; s += String.fromCharCode(c); } return s; };
    const fmt = readStr();

    for (let i = 0; i < fmt.length; i++) {
      const c = fmt[i];
      if (c !== '%') { this.putChar(c.charCodeAt(0)); continue; }
      // parse a (very small) format spec: flags/width then a conversion
      let spec = '';
      i++;
      while (i < fmt.length && '-+ 0#'.includes(fmt[i])) { spec += fmt[i++]; }
      let width = '';
      while (i < fmt.length && fmt[i] >= '0' && fmt[i] <= '9') { width += fmt[i++]; }
      const conv = fmt[i];
      let out = '';
      switch (conv) {
        case 'd': case 'i': out = String(nextArg() | 0); break;
        case 'u': out = String(nextArg() >>> 0); break;
        case 'x': out = (nextArg() >>> 0).toString(16); break;
        case 'X': out = (nextArg() >>> 0).toString(16).toUpperCase(); break;
        case 'c': out = String.fromCharCode(nextArg() & 0xff); break;
        case 's': { let p = nextArg(); while (true) { const ch = cpu.bus.load8(p++); if (!ch) break; out += String.fromCharCode(ch); } break; }
        case '%': out = '%'; break;
        default: out = '%' + spec + width + (conv ?? ''); break;
      }
      if (width) {
        const w = parseInt(width, 10);
        const pad = spec.includes('0') && !spec.includes('-') ? '0' : ' ';
        while (out.length < w) out = spec.includes('-') ? out + ' ' : pad + out;
      }
      for (const ch of out) this.putChar(ch.charCodeAt(0));
    }
  }
}
