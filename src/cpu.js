// cpu.js - the MIPS R3000A processor (the PS1's CPU).
//
// Same shape as the Game Boy's SM83: fetch a word, decode it, execute it,
// repeat. Three things are genuinely new versus the Game Boy:
//
//  1. DELAY SLOTS. On MIPS the instruction *after* a branch or jump always
//     runs before the branch takes effect (the "branch-delay slot"), and the
//     result of a load isn't visible to the *very next* instruction (the
//     "load-delay slot"). Real silicon does this because it's pipelined.
//
//  2. A staged pending load. To model the load-delay we keep ONE register file
//     and a pending (register, value) slot. Each instruction stages the slot
//     left by the previous instruction, executes reading the register file
//     (which does not yet contain the pending value), and only then lands the
//     pending value - unless the instruction wrote that same register, in which
//     case the instruction's write wins. This gives exactly the semantics of
//     the classic two-register-file trick (simias/Rustation) without copying
//     all 32 registers on every instruction - which was the single hottest
//     cost in the whole emulator.
//
//  3. Exceptions live in COP0 (see cop0.js). SYSCALL, overflow, bad addresses
//     and interrupts all funnel through the same enterException() path.
//
// Everything is 32-bit and little-endian. We keep registers in a Uint32Array
// so writes auto-wrap to 32 bits; for signed math we convert with `| 0`.

import { Cop0, EXC } from './cop0.js';

const s16 = (x) => (x << 16) >> 16; // sign-extend a 16-bit immediate

export class CPU {
  constructor(bus) {
    this.bus = bus;
    this.cop0 = new Cop0();
    this.gte = null;   // COP2 - wired in P6
    this.bios = null;  // HLE TTY hooks - wired by psx.js
    this.intc = null;  // interrupt controller, for the external IRQ line

    this.regs = new Uint32Array(32);
    this.hi = 0;
    this.lo = 0;

    // word views straight into RAM/BIOS for fast instruction fetch
    this.ramW = new Uint32Array(bus.ram.buffer);
    this.biosW = new Uint32Array(bus.bios.buffer);

    // pc is the instruction we're about to fetch; nextPc is the one after it.
    // Keeping both is what makes the branch-delay slot automatic.
    this.pc = 0xbfc00000;      // BIOS reset vector
    this.nextPc = 0xbfc00004;
    this.currentPc = 0xbfc00000;

    this.branch = false;    // did *this* instruction take a branch?
    this.delaySlot = false; // is this instruction sitting in a delay slot?

    // pending load-delay slot: (register, value) that lands next instruction
    this.loadReg = 0;
    this.loadVal = 0;
    // the load staged for THIS instruction (what LWL/LWR merge against)
    this.dPendReg = 0;
    this.dPendVal = 0;
    this.lastWrite = 0; // register written by the current instruction

    this.cycles = 0;
  }

  // ---- register helpers --------------------------------------------------
  reg(i) { return this.regs[i]; }
  setReg(i, v) { this.regs[i] = v; this.regs[0] = 0; this.lastWrite = i; }

  // schedule a load to land one instruction from now
  delayedLoad(i, v) { this.loadReg = i; this.loadVal = v >>> 0; }

  // A data store is swallowed by the cache (never reaches RAM) when the cache is
  // "isolated" - SR bit 16 (IsC). The BIOS sets this to scrub the instruction
  // cache by writing to low addresses without disturbing memory; missing it
  // corrupts RAM during boot (the kernel/handlers get zeroed). Reads are left
  // hitting memory, which is enough for the boot cache routines.
  cacheIsolated() { return (this.cop0.sr & 0x10000) !== 0; }
  bWrite8(a, v) { if (!this.cacheIsolated()) this.bus.store8(a, v); }
  bWrite16(a, v) { if (!this.cacheIsolated()) this.bus.store16(a, v); }
  bWrite32(a, v) { if (!this.cacheIsolated()) this.bus.store32(a, v); }

  // ---- exceptions --------------------------------------------------------
  exception(code, badVaddr) {
    if (badVaddr !== undefined) this.cop0.badVaddr = badVaddr >>> 0;
    const handler = this.cop0.enterException(code, this.currentPc, this.delaySlot);
    this.pc = handler >>> 0;
    this.nextPc = (handler + 4) >>> 0;
  }

  // Can instructions be fetched from this physical address? Only cached RAM and
  // the BIOS ROM are executable; fetching from the scratchpad or an I/O port is
  // a bus error on real hardware (the I-cache can't be filled from there).
  static canExecute(phys) {
    return phys < 0x00800000 || (phys >= 0x1fc00000 && phys < 0x1fc80000);
  }

  // ---- the main loop -----------------------------------------------------
  step() {
    const pc = this.pc;
    this.currentPc = pc;

    // Advance PC up front; exceptions record `currentPc` as EPC and override
    // pc/nextPc, so this ordering keeps the delay-slot bookkeeping simple.
    this.delaySlot = this.branch;
    this.branch = false;
    this.pc = this.nextPc;
    this.nextPc = (this.pc + 4) >>> 0;

    // stage the previous instruction's delayed load; it lands after execute
    const dReg = this.loadReg, dVal = this.loadVal;
    this.loadReg = 0;
    this.dPendReg = dReg; this.dPendVal = dVal;
    this.lastWrite = 0;

    // interrupt check, inlined: master enable (SR bit 0), then pending sources
    // (software bits in CAUSE, hardware line from the INTC) against the SR mask
    const sr = this.cop0.sr;
    if ((sr & 1) !== 0 &&
        ((((this.cop0.cause & 0x300) | (this.intc.line ? 0x400 : 0)) & sr & 0x700) !== 0)) {
      this.exception(EXC.INT);
    } else if ((pc & 3) !== 0) {
      this.exception(EXC.ADEL, pc);
    } else {
      const phys = pc & 0x1fffffff;
      if (phys < 0x00800000) {
        const instr = this.ramW[(phys & 0x1fffff) >> 2];
        // HLE the BIOS calls at 0xA0/0xB0/0xC0 - only while the dispatcher slot
        // is still empty (word 0). With no BIOS the slots stay zero forever, so
        // this always fires (it's what lets test ROMs print). With a real BIOS
        // it only covers the cold-boot calls made before the kernel installs
        // its own dispatchers, then steps aside.
        if (instr === 0 && phys <= 0xc0 && (phys === 0xa0 || phys === 0xb0 || phys === 0xc0) &&
            this.bios !== null && this.bios.hleEnabled) {
          this.bios.hleCall(this, phys);
        } else {
          this.decode(instr);
        }
      } else if (phys >= 0x1fc00000 && phys < 0x1fc80000) {
        this.decode(this.biosW[(phys - 0x1fc00000) >> 2]);
      } else {
        // only RAM and the BIOS ROM are executable - anything else bus-errors
        this.exception(EXC.IBE, pc);
      }
    }

    // land the pending load - unless this instruction wrote the same register
    if (dReg !== 0 && dReg !== this.lastWrite) { this.regs[dReg] = dVal; this.regs[0] = 0; }
    this.cycles++;
  }

  // ---- decode + execute --------------------------------------------------
  decode(instr) {
    const op = instr >>> 26;
    const rs = (instr >>> 21) & 0x1f;
    const rt = (instr >>> 16) & 0x1f;
    const rd = (instr >>> 11) & 0x1f;
    const shamt = (instr >>> 6) & 0x1f;
    const funct = instr & 0x3f;
    const imm = instr & 0xffff;
    const immSe = s16(imm);

    switch (op) {
      case 0x00: this.special(instr, rs, rt, rd, shamt, funct); break;
      case 0x01: this.bcond(rs, rt, immSe); break;
      case 0x02: this.branch = true; this.nextPc = ((this.pc & 0xf0000000) | ((instr & 0x3ffffff) << 2)) >>> 0; break; // J
      case 0x03: this.setReg(31, this.nextPc); this.branch = true; this.nextPc = ((this.pc & 0xf0000000) | ((instr & 0x3ffffff) << 2)) >>> 0; break; // JAL
      case 0x04: if (this.reg(rs) === this.reg(rt)) this.branchTo(immSe); break; // BEQ
      case 0x05: if (this.reg(rs) !== this.reg(rt)) this.branchTo(immSe); break; // BNE
      case 0x06: if ((this.reg(rs) | 0) <= 0) this.branchTo(immSe); break; // BLEZ
      case 0x07: if ((this.reg(rs) | 0) > 0) this.branchTo(immSe); break; // BGTZ
      case 0x08: this.addTrap(rt, this.reg(rs), immSe); break; // ADDI
      case 0x09: this.setReg(rt, this.reg(rs) + immSe); break; // ADDIU
      case 0x0a: this.setReg(rt, ((this.reg(rs) | 0) < (immSe | 0)) ? 1 : 0); break; // SLTI
      case 0x0b: this.setReg(rt, (this.reg(rs) >>> 0) < (immSe >>> 0) ? 1 : 0); break; // SLTIU
      case 0x0c: this.setReg(rt, this.reg(rs) & imm); break; // ANDI
      case 0x0d: this.setReg(rt, this.reg(rs) | imm); break; // ORI
      case 0x0e: this.setReg(rt, this.reg(rs) ^ imm); break; // XORI
      case 0x0f: this.setReg(rt, imm << 16); break; // LUI
      case 0x10: this.cop0op(instr, rs, rt, rd); break;
      case 0x12: this.cop2op(instr, rs, rt, rd); break;
      case 0x11: case 0x13: this.exception(EXC.COP_UNUSABLE); break; // COP1/COP3 absent

      // ---- loads (results are delayed one instruction) ----
      case 0x20: this.load8s(rt, rs, immSe); break;  // LB
      case 0x21: this.load16s(rt, rs, immSe); break; // LH
      case 0x22: this.lwl(rt, rs, immSe); break;     // LWL
      case 0x23: this.load32d(rt, rs, immSe); break; // LW
      case 0x24: this.load8u(rt, rs, immSe); break;  // LBU
      case 0x25: this.load16u(rt, rs, immSe); break; // LHU
      case 0x26: this.lwr(rt, rs, immSe); break;     // LWR

      // ---- stores ----
      case 0x28: this.bWrite8(this.reg(rs) + immSe, this.reg(rt)); break; // SB
      case 0x29: this.store16(rs, rt, immSe); break; // SH
      case 0x2a: this.swl(rt, rs, immSe); break;     // SWL
      case 0x2b: this.store32(rs, rt, immSe); break; // SW
      case 0x2e: this.swr(rt, rs, immSe); break;     // SWR

      case 0x32: this.lwc2(rt, rs, immSe); break;    // LWC2 (GTE load)
      case 0x3a: this.swc2(rt, rs, immSe); break;    // SWC2 (GTE store)

      default: this.exception(EXC.RI); break;
    }
  }

  special(instr, rs, rt, rd, shamt, funct) {
    switch (funct) {
      case 0x00: this.setReg(rd, this.reg(rt) << shamt); break;        // SLL
      case 0x02: this.setReg(rd, this.reg(rt) >>> shamt); break;       // SRL
      case 0x03: this.setReg(rd, (this.reg(rt) | 0) >> shamt); break;  // SRA
      case 0x04: this.setReg(rd, this.reg(rt) << (this.reg(rs) & 31)); break;       // SLLV
      case 0x06: this.setReg(rd, this.reg(rt) >>> (this.reg(rs) & 31)); break;      // SRLV
      case 0x07: this.setReg(rd, (this.reg(rt) | 0) >> (this.reg(rs) & 31)); break; // SRAV
      case 0x08: this.branch = true; this.nextPc = this.reg(rs) >>> 0; break;       // JR
      case 0x09: { const target = this.reg(rs) >>> 0; this.setReg(rd, this.nextPc); this.branch = true; this.nextPc = target; break; } // JALR (read rs before the link write - rd may equal rs)
      case 0x0c: this.exception(EXC.SYSCALL); break; // SYSCALL
      case 0x0d: this.exception(EXC.BREAK); break;   // BREAK
      case 0x10: this.setReg(rd, this.hi); break;    // MFHI
      case 0x11: this.hi = this.reg(rs); break;      // MTHI
      case 0x12: this.setReg(rd, this.lo); break;    // MFLO
      case 0x13: this.lo = this.reg(rs); break;      // MTLO
      case 0x18: this.mult(this.reg(rs) | 0, this.reg(rt) | 0); break;      // MULT
      case 0x19: this.multu(this.reg(rs) >>> 0, this.reg(rt) >>> 0); break; // MULTU
      case 0x1a: this.div(this.reg(rs) | 0, this.reg(rt) | 0); break;       // DIV
      case 0x1b: this.divu(this.reg(rs) >>> 0, this.reg(rt) >>> 0); break;  // DIVU
      case 0x20: this.addTrap(rd, this.reg(rs), this.reg(rt) | 0); break;   // ADD
      case 0x21: this.setReg(rd, this.reg(rs) + this.reg(rt)); break;       // ADDU
      case 0x22: this.subTrap(rd, this.reg(rs), this.reg(rt)); break;       // SUB
      case 0x23: this.setReg(rd, this.reg(rs) - this.reg(rt)); break;       // SUBU
      case 0x24: this.setReg(rd, this.reg(rs) & this.reg(rt)); break;       // AND
      case 0x25: this.setReg(rd, this.reg(rs) | this.reg(rt)); break;       // OR
      case 0x26: this.setReg(rd, this.reg(rs) ^ this.reg(rt)); break;       // XOR
      case 0x27: this.setReg(rd, ~(this.reg(rs) | this.reg(rt))); break;    // NOR
      case 0x2a: this.setReg(rd, ((this.reg(rs) | 0) < (this.reg(rt) | 0)) ? 1 : 0); break;   // SLT
      case 0x2b: this.setReg(rd, ((this.reg(rs) >>> 0) < (this.reg(rt) >>> 0)) ? 1 : 0); break; // SLTU
      default: this.exception(EXC.RI); break;
    }
  }

  // op 0x01 - the BLTZ/BGEZ/BLTZAL/BGEZAL family, selected by the rt field.
  bcond(rs, rt, immSe) {
    const v = this.reg(rs) | 0;
    const isGe = (rt & 1) !== 0;           // bit 0: 0 = LTZ, 1 = GEZ
    const link = (rt & 0x1e) === 0x10;     // bits 4..1 == 0b1000 -> link
    const test = isGe ? v >= 0 : v < 0;
    if (link) this.setReg(31, this.nextPc); // link happens whether or not taken
    if (test) this.branchTo(immSe);
  }

  branchTo(offset) { this.branch = true; this.nextPc = (this.pc + (offset << 2)) >>> 0; }

  // ---- trapping arithmetic (raise on signed overflow) --------------------
  addTrap(rd, a, b) {
    const r = (a | 0) + (b | 0);
    if (r < -2147483648 || r > 2147483647) { this.exception(EXC.OVERFLOW); return; }
    this.setReg(rd, r);
  }
  subTrap(rd, a, b) {
    const r = (a | 0) - (b | 0);
    if (r < -2147483648 || r > 2147483647) { this.exception(EXC.OVERFLOW); return; }
    this.setReg(rd, r);
  }

  // ---- mult/div into HI/LO ----------------------------------------------
  mult(a, b) { const p = BigInt(a) * BigInt(b); this.lo = Number(p & 0xffffffffn) >>> 0; this.hi = Number((p >> 32n) & 0xffffffffn) >>> 0; }
  multu(a, b) { const p = BigInt(a) * BigInt(b); this.lo = Number(p & 0xffffffffn) >>> 0; this.hi = Number((p >> 32n) & 0xffffffffn) >>> 0; }
  div(n, d) {
    if (d === 0) { this.hi = n >>> 0; this.lo = (n >= 0) ? 0xffffffff : 0x00000001; return; }
    if ((n | 0) === -2147483648 && d === -1) { this.hi = 0; this.lo = 0x80000000; return; }
    this.lo = ((n / d) | 0) >>> 0; this.hi = (n % d) >>> 0;
  }
  divu(n, d) {
    if (d === 0) { this.hi = n >>> 0; this.lo = 0xffffffff; return; }
    this.lo = ((n / d) >>> 0); this.hi = (n % d) >>> 0;
  }

  // ---- loads -------------------------------------------------------------
  load8s(rt, rs, off) { this.delayedLoad(rt, (this.bus.load8(this.reg(rs) + off) << 24) >> 24); }
  load8u(rt, rs, off) { this.delayedLoad(rt, this.bus.load8(this.reg(rs) + off)); }
  load16s(rt, rs, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 1) { this.exception(EXC.ADEL, a); return; }
    this.delayedLoad(rt, (this.bus.load16(a) << 16) >> 16);
  }
  load16u(rt, rs, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 1) { this.exception(EXC.ADEL, a); return; }
    this.delayedLoad(rt, this.bus.load16(a));
  }
  load32d(rt, rs, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 3) { this.exception(EXC.ADEL, a); return; }
    this.delayedLoad(rt, this.bus.load32(a));
  }
  store16(rs, rt, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 1) { this.exception(EXC.ADES, a); return; }
    this.bWrite16(a, this.reg(rt));
  }
  store32(rs, rt, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 3) { this.exception(EXC.ADES, a); return; }
    this.bWrite32(a, this.reg(rt));
  }

  // Unaligned load/store. LWL/LWR read the *in-flight* pending-load value so a
  // matching LWL+LWR pair correctly assembles one word across a boundary.
  lwl(rt, rs, off) {
    const addr = (this.reg(rs) + off) >>> 0;
    const cur = (this.dPendReg === rt) ? this.dPendVal : this.regs[rt];
    const w = this.bus.load32(addr & ~3);
    const shift = (addr & 3) * 8;
    const v = ((cur & (0x00ffffff >>> shift)) | (w << (24 - shift))) >>> 0;
    this.delayedLoad(rt, v);
  }
  lwr(rt, rs, off) {
    const addr = (this.reg(rs) + off) >>> 0;
    const cur = (this.dPendReg === rt) ? this.dPendVal : this.regs[rt];
    const w = this.bus.load32(addr & ~3);
    const shift = (addr & 3) * 8;
    const mask = shift === 0 ? 0 : (0xffffffff << (32 - shift));
    const v = ((cur & mask) | (w >>> shift)) >>> 0;
    this.delayedLoad(rt, v);
  }
  swl(rt, rs, off) {
    const addr = (this.reg(rs) + off) >>> 0;
    const aligned = addr & ~3;
    const w = this.bus.load32(aligned);
    const v = this.reg(rt);
    const shift = (addr & 3) * 8;
    const merged = ((w & (0xffffff00 << shift)) | (v >>> (24 - shift))) >>> 0;
    this.bWrite32(aligned, merged);
  }
  swr(rt, rs, off) {
    const addr = (this.reg(rs) + off) >>> 0;
    const aligned = addr & ~3;
    const w = this.bus.load32(aligned);
    const v = this.reg(rt);
    const shift = (addr & 3) * 8;
    const mask = shift === 0 ? 0 : (0x00ffffff >>> (24 - shift));
    const merged = ((w & mask) | (v << shift)) >>> 0;
    this.bWrite32(aligned, merged);
  }

  // ---- coprocessor 0 -----------------------------------------------------
  cop0op(instr, rs, rt, rd) {
    switch (rs) {
      case 0x00: { // MFC0 - CAUSE reflects the live hardware interrupt line (IP2)
        let v = this.cop0.read(rd);
        if (rd === 13 && this.intc !== null && this.intc.line) v |= 0x400;
        this.delayedLoad(rt, v);
        break;
      }
      case 0x04: this.cop0.write(rd, this.reg(rt)); break;        // MTC0
      case 0x10: if ((instr & 0x3f) === 0x10) this.cop0.returnFromException(); break; // RFE
      default: this.exception(EXC.RI); break;
    }
  }

  // ---- coprocessor 2 (GTE) ----------------------------------------------
  cop2op(instr, rs, rt, rd) {
    if (instr & 0x2000000) { if (this.gte) this.gte.execute(instr); return; } // GTE command
    switch (rs) {
      case 0x00: this.delayedLoad(rt, this.gte ? this.gte.readData(rd) : 0); break;  // MFC2
      case 0x02: this.delayedLoad(rt, this.gte ? this.gte.readControl(rd) : 0); break; // CFC2
      case 0x04: if (this.gte) this.gte.writeData(rd, this.reg(rt)); break;          // MTC2
      case 0x06: if (this.gte) this.gte.writeControl(rd, this.reg(rt)); break;       // CTC2
      default: this.exception(EXC.RI); break;
    }
  }
  lwc2(rt, rs, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 3) { this.exception(EXC.ADEL, a); return; }
    if (this.gte) this.gte.writeData(rt, this.bus.load32(a));
  }
  swc2(rt, rs, off) {
    const a = (this.reg(rs) + off) >>> 0;
    if (a & 3) { this.exception(EXC.ADES, a); return; }
    if (this.gte) this.bWrite32(a, this.gte.readData(rt));
  }
}
