//! The MIPS R3000A CPU. Port of `src/cpu.js`.
//!
//! Three things are genuinely new versus a simple CPU:
//!  1. Delay slots — the instruction after a branch/jump runs before the branch
//!     takes effect, and a load's result isn't visible to the very next
//!     instruction (the load-delay slot).
//!  2. A staged pending load models the load-delay with a single register file
//!     plus a pending (register, value) slot.
//!  3. Exceptions live in COP0 (see `cop0.rs`).
//!
//! Execution is implemented as `impl Psx` so both CPU and bus state are directly
//! reachable (mirroring how the JS freely reaches `cpu.bus`); pure register/COP0
//! helpers stay on `Cpu`.

use crate::cop0::{exc, Cop0};
use crate::gte::Gte;
use crate::psx::Psx;

pub struct Cpu {
    pub cop0: Cop0,
    pub gte: Gte,

    pub regs: [u32; 32],
    pub hi: u32,
    pub lo: u32,

    /// `pc` is the instruction about to be fetched; `next_pc` the one after.
    /// Keeping both makes the branch-delay slot automatic.
    pub pc: u32,
    pub next_pc: u32,
    pub current_pc: u32,

    pub branch: bool,
    pub delay_slot: bool,

    /// pending load-delay slot: (register, value) that lands next instruction
    pub load_reg: u32,
    pub load_val: u32,
    /// the load staged for THIS instruction (what LWL/LWR merge against)
    pub d_pend_reg: u32,
    pub d_pend_val: u32,
    /// register written by the current instruction
    pub last_write: u32,

    pub cycles: u64,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Self {
        Cpu {
            cop0: Cop0::new(),
            gte: Gte::new(),
            regs: [0; 32],
            hi: 0,
            lo: 0,
            pc: 0xbfc0_0000, // BIOS reset vector
            next_pc: 0xbfc0_0004,
            current_pc: 0xbfc0_0000,
            branch: false,
            delay_slot: false,
            load_reg: 0,
            load_val: 0,
            d_pend_reg: 0,
            d_pend_val: 0,
            last_write: 0,
            cycles: 0,
        }
    }

    // ---- register helpers --------------------------------------------------
    #[inline]
    pub fn reg(&self, i: u32) -> u32 {
        self.regs[i as usize]
    }
    #[inline]
    pub fn set_reg(&mut self, i: u32, v: u32) {
        self.regs[i as usize] = v;
        self.regs[0] = 0;
        self.last_write = i;
    }
    /// schedule a load to land one instruction from now
    #[inline]
    pub fn delayed_load(&mut self, i: u32, v: u32) {
        self.load_reg = i;
        self.load_val = v;
    }

    /// A data store is swallowed when the cache is "isolated" (SR bit 16, IsC).
    /// The BIOS sets this to scrub the I-cache without disturbing RAM.
    #[inline]
    pub fn cache_isolated(&self) -> bool {
        (self.cop0.sr & 0x1_0000) != 0
    }

    // ---- exceptions --------------------------------------------------------
    pub fn exception(&mut self, code: u32) {
        let handler = self
            .cop0
            .enter_exception(code, self.current_pc, self.delay_slot);
        self.pc = handler;
        self.next_pc = handler.wrapping_add(4);
    }
    pub fn exception_bad(&mut self, code: u32, bad_vaddr: u32) {
        self.cop0.bad_vaddr = bad_vaddr;
        self.exception(code);
    }

    // ---- SPECIAL (op = 0) — all pure-CPU (no bus access) -------------------
    fn special(&mut self, instr: u32, rs: u32, rt: u32, rd: u32, shamt: u32, funct: u32) {
        match funct {
            0x00 => self.set_reg(rd, self.reg(rt) << shamt), // SLL
            0x02 => self.set_reg(rd, self.reg(rt) >> shamt), // SRL
            0x03 => self.set_reg(rd, ((self.reg(rt) as i32) >> shamt) as u32), // SRA
            0x04 => self.set_reg(rd, self.reg(rt) << (self.reg(rs) & 31)), // SLLV
            0x06 => self.set_reg(rd, self.reg(rt) >> (self.reg(rs) & 31)), // SRLV
            0x07 => self.set_reg(rd, ((self.reg(rt) as i32) >> (self.reg(rs) & 31)) as u32), // SRAV
            0x08 => {
                // JR
                self.branch = true;
                self.next_pc = self.reg(rs);
            }
            0x09 => {
                // JALR (read rs before the link write — rd may equal rs)
                let target = self.reg(rs);
                self.set_reg(rd, self.next_pc);
                self.branch = true;
                self.next_pc = target;
            }
            0x0c => self.exception(exc::SYSCALL),
            0x0d => self.exception(exc::BREAK),
            0x10 => self.set_reg(rd, self.hi), // MFHI
            0x11 => self.hi = self.reg(rs),    // MTHI
            0x12 => self.set_reg(rd, self.lo), // MFLO
            0x13 => self.lo = self.reg(rs),    // MTLO
            0x18 => self.mult(self.reg(rs) as i32, self.reg(rt) as i32), // MULT
            0x19 => self.multu(self.reg(rs), self.reg(rt)),              // MULTU
            0x1a => self.div(self.reg(rs) as i32, self.reg(rt) as i32),  // DIV
            0x1b => self.divu(self.reg(rs), self.reg(rt)),               // DIVU
            0x20 => self.add_trap(rd, self.reg(rs), self.reg(rt) as i32), // ADD
            0x21 => self.set_reg(rd, self.reg(rs).wrapping_add(self.reg(rt))), // ADDU
            0x22 => self.sub_trap(rd, self.reg(rs), self.reg(rt)),        // SUB
            0x23 => self.set_reg(rd, self.reg(rs).wrapping_sub(self.reg(rt))), // SUBU
            0x24 => self.set_reg(rd, self.reg(rs) & self.reg(rt)),        // AND
            0x25 => self.set_reg(rd, self.reg(rs) | self.reg(rt)),        // OR
            0x26 => self.set_reg(rd, self.reg(rs) ^ self.reg(rt)),        // XOR
            0x27 => self.set_reg(rd, !(self.reg(rs) | self.reg(rt))),     // NOR
            0x2a => self.set_reg(rd, ((self.reg(rs) as i32) < (self.reg(rt) as i32)) as u32), // SLT
            0x2b => self.set_reg(rd, (self.reg(rs) < self.reg(rt)) as u32), // SLTU
            _ => {
                let _ = instr;
                self.exception(exc::RI);
            }
        }
    }

    // op 0x01 — BLTZ/BGEZ/BLTZAL/BGEZAL, selected by the rt field.
    fn bcond(&mut self, rs: u32, rt: u32, imm_se: i32) {
        let v = self.reg(rs) as i32;
        let is_ge = (rt & 1) != 0; // bit 0: 0 = LTZ, 1 = GEZ
        let link = (rt & 0x1e) == 0x10; // bits 4..1 == 0b1000 -> link
        let test = if is_ge { v >= 0 } else { v < 0 };
        if link {
            self.set_reg(31, self.next_pc); // link happens whether or not taken
        }
        if test {
            self.branch_to(imm_se);
        }
    }

    #[inline]
    fn branch_to(&mut self, offset: i32) {
        self.branch = true;
        self.next_pc = self.pc.wrapping_add((offset << 2) as u32);
    }

    // ---- trapping arithmetic (raise on signed overflow) --------------------
    fn add_trap(&mut self, rd: u32, a: u32, b: i32) {
        let r = (a as i32 as i64) + (b as i64);
        if !(-2_147_483_648..=2_147_483_647).contains(&r) {
            self.exception(exc::OVERFLOW);
            return;
        }
        self.set_reg(rd, r as u32);
    }
    fn sub_trap(&mut self, rd: u32, a: u32, b: u32) {
        let r = (a as i32 as i64) - (b as i32 as i64);
        if !(-2_147_483_648..=2_147_483_647).contains(&r) {
            self.exception(exc::OVERFLOW);
            return;
        }
        self.set_reg(rd, r as u32);
    }

    // ---- mult/div into HI/LO ----------------------------------------------
    fn mult(&mut self, a: i32, b: i32) {
        let p = (a as i64) * (b as i64);
        self.lo = p as u32;
        self.hi = (p >> 32) as u32;
    }
    fn multu(&mut self, a: u32, b: u32) {
        let p = (a as u64) * (b as u64);
        self.lo = p as u32;
        self.hi = (p >> 32) as u32;
    }
    fn div(&mut self, n: i32, d: i32) {
        if d == 0 {
            self.hi = n as u32;
            self.lo = if n >= 0 { 0xffff_ffff } else { 0x0000_0001 };
            return;
        }
        if n == i32::MIN && d == -1 {
            self.hi = 0;
            self.lo = 0x8000_0000;
            return;
        }
        self.lo = (n / d) as u32;
        self.hi = (n % d) as u32;
    }
    fn divu(&mut self, n: u32, d: u32) {
        if d == 0 {
            self.hi = n;
            self.lo = 0xffff_ffff;
            return;
        }
        self.lo = n / d;
        self.hi = n % d;
    }
}

// ============================================================================
// Execution that touches the bus — implemented on Psx so both halves are
// reachable without threading a `&mut Bus` through every decode arm.
// ============================================================================

impl Psx {
    /// Can instructions be fetched from this physical address? Only cached RAM
    /// and the BIOS ROM are executable.
    #[inline]
    pub fn can_execute(phys: u32) -> bool {
        phys < 0x0080_0000 || (0x1fc0_0000..0x1fc8_0000).contains(&phys)
    }

    /// One CPU instruction: the core fetch/decode/execute step.
    pub fn cpu_step(&mut self) {
        let pc = self.cpu.pc;
        self.cpu.current_pc = pc;

        // Advance PC up front; exceptions record `current_pc` as EPC.
        self.cpu.delay_slot = self.cpu.branch;
        self.cpu.branch = false;
        self.cpu.pc = self.cpu.next_pc;
        self.cpu.next_pc = self.cpu.pc.wrapping_add(4);

        // stage the previous instruction's delayed load; it lands after execute
        let d_reg = self.cpu.load_reg;
        let d_val = self.cpu.load_val;
        self.cpu.load_reg = 0;
        self.cpu.d_pend_reg = d_reg;
        self.cpu.d_pend_val = d_val;
        self.cpu.last_write = 0;

        // interrupt check, inlined: master enable (SR bit 0), then pending
        // sources (software bits in CAUSE, hardware line from the INTC).
        let sr = self.cpu.cop0.sr;
        let hw = if self.bus.intc.line { 0x400 } else { 0 };
        if (sr & 1) != 0 && (((self.cpu.cop0.cause & 0x300) | hw) & sr & 0x700) != 0 {
            self.cpu.exception(exc::INT);
        } else if (pc & 3) != 0 {
            self.cpu.exception_bad(exc::ADEL, pc);
        } else {
            let phys = pc & 0x1fff_ffff;
            if phys < 0x0080_0000 {
                let instr = self.bus.read_ram_word(phys & 0x1f_ffff);
                // HLE the BIOS calls at 0xA0/0xB0/0xC0 while the dispatcher slot
                // is still empty (word 0).
                if instr == 0
                    && phys <= 0xc0
                    && (phys == 0xa0 || phys == 0xb0 || phys == 0xc0)
                    && self.bus.bios.hle_enabled
                {
                    self.hle_call(phys);
                } else {
                    self.decode(instr);
                }
            } else if (0x1fc0_0000..0x1fc8_0000).contains(&phys) {
                let instr = self.bus.read_bios_word(phys - 0x1fc0_0000);
                self.decode(instr);
            } else {
                self.cpu.exception_bad(exc::IBE, pc);
            }
        }

        // land the pending load — unless this instruction wrote the same reg
        if d_reg != 0 && d_reg != self.cpu.last_write {
            self.cpu.regs[d_reg as usize] = d_val;
            self.cpu.regs[0] = 0;
        }
        self.cpu.cycles += 1;
    }

    fn decode(&mut self, instr: u32) {
        let op = instr >> 26;
        let rs = (instr >> 21) & 0x1f;
        let rt = (instr >> 16) & 0x1f;
        let rd = (instr >> 11) & 0x1f;
        let shamt = (instr >> 6) & 0x1f;
        let funct = instr & 0x3f;
        let imm = instr & 0xffff;
        let imm_se = (imm as i16) as i32;

        match op {
            0x00 => self.cpu.special(instr, rs, rt, rd, shamt, funct),
            0x01 => self.cpu.bcond(rs, rt, imm_se),
            0x02 => {
                // J
                self.cpu.branch = true;
                self.cpu.next_pc = (self.cpu.pc & 0xf000_0000) | ((instr & 0x3ff_ffff) << 2);
            }
            0x03 => {
                // JAL
                self.cpu.set_reg(31, self.cpu.next_pc);
                self.cpu.branch = true;
                self.cpu.next_pc = (self.cpu.pc & 0xf000_0000) | ((instr & 0x3ff_ffff) << 2);
            }
            0x04 => {
                if self.cpu.reg(rs) == self.cpu.reg(rt) {
                    self.cpu.branch_to(imm_se);
                }
            } // BEQ
            0x05 => {
                if self.cpu.reg(rs) != self.cpu.reg(rt) {
                    self.cpu.branch_to(imm_se);
                }
            } // BNE
            0x06 => {
                if (self.cpu.reg(rs) as i32) <= 0 {
                    self.cpu.branch_to(imm_se);
                }
            } // BLEZ
            0x07 => {
                if (self.cpu.reg(rs) as i32) > 0 {
                    self.cpu.branch_to(imm_se);
                }
            } // BGTZ
            0x08 => self.cpu.add_trap(rt, self.cpu.reg(rs), imm_se), // ADDI
            0x09 => self
                .cpu
                .set_reg(rt, self.cpu.reg(rs).wrapping_add(imm_se as u32)), // ADDIU
            0x0a => self
                .cpu
                .set_reg(rt, ((self.cpu.reg(rs) as i32) < imm_se) as u32), // SLTI
            0x0b => self
                .cpu
                .set_reg(rt, (self.cpu.reg(rs) < (imm_se as u32)) as u32), // SLTIU
            0x0c => self.cpu.set_reg(rt, self.cpu.reg(rs) & imm), // ANDI
            0x0d => self.cpu.set_reg(rt, self.cpu.reg(rs) | imm), // ORI
            0x0e => self.cpu.set_reg(rt, self.cpu.reg(rs) ^ imm), // XORI
            0x0f => self.cpu.set_reg(rt, imm << 16),              // LUI
            0x10 => self.cop0op(instr, rs, rt, rd),
            0x12 => self.cop2op(instr, rs, rt, rd),
            0x11 | 0x13 => self.cpu.exception(exc::COP_UNUSABLE), // COP1/COP3 absent

            // ---- loads (results are delayed one instruction) ----
            0x20 => self.load8s(rt, rs, imm_se),
            0x21 => self.load16s(rt, rs, imm_se),
            0x22 => self.lwl(rt, rs, imm_se),
            0x23 => self.load32d(rt, rs, imm_se),
            0x24 => self.load8u(rt, rs, imm_se),
            0x25 => self.load16u(rt, rs, imm_se),
            0x26 => self.lwr(rt, rs, imm_se),

            // ---- stores ----
            0x28 => self.b_write8(self.cpu.reg(rs).wrapping_add(imm_se as u32), self.cpu.reg(rt)), // SB
            0x29 => self.store16(rs, rt, imm_se),
            0x2a => self.swl(rt, rs, imm_se),
            0x2b => self.store32(rs, rt, imm_se),
            0x2e => self.swr(rt, rs, imm_se),

            0x32 => self.lwc2(rt, rs, imm_se),
            0x3a => self.swc2(rt, rs, imm_se),

            _ => self.cpu.exception(exc::RI),
        }
    }

    // ---- cache-isolated store guards --------------------------------------
    #[inline]
    fn b_write8(&mut self, a: u32, v: u32) {
        if !self.cpu.cache_isolated() {
            self.bus.store8(a, v);
        }
    }
    #[inline]
    fn b_write16(&mut self, a: u32, v: u32) {
        if !self.cpu.cache_isolated() {
            self.bus.store16(a, v);
        }
    }
    #[inline]
    fn b_write32(&mut self, a: u32, v: u32) {
        if !self.cpu.cache_isolated() {
            self.bus.store32(a, v);
        }
    }

    // ---- loads -------------------------------------------------------------
    fn load8s(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        let v = (self.bus.load8(a) as i8) as i32 as u32;
        self.cpu.delayed_load(rt, v);
    }
    fn load8u(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        let v = self.bus.load8(a);
        self.cpu.delayed_load(rt, v);
    }
    fn load16s(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 1 != 0 {
            self.cpu.exception_bad(exc::ADEL, a);
            return;
        }
        let v = (self.bus.load16(a) as i16) as i32 as u32;
        self.cpu.delayed_load(rt, v);
    }
    fn load16u(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 1 != 0 {
            self.cpu.exception_bad(exc::ADEL, a);
            return;
        }
        let v = self.bus.load16(a);
        self.cpu.delayed_load(rt, v);
    }
    fn load32d(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 3 != 0 {
            self.cpu.exception_bad(exc::ADEL, a);
            return;
        }
        let v = self.bus.load32(a);
        self.cpu.delayed_load(rt, v);
    }
    fn store16(&mut self, rs: u32, rt: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 1 != 0 {
            self.cpu.exception_bad(exc::ADES, a);
            return;
        }
        self.b_write16(a, self.cpu.reg(rt));
    }
    fn store32(&mut self, rs: u32, rt: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 3 != 0 {
            self.cpu.exception_bad(exc::ADES, a);
            return;
        }
        self.b_write32(a, self.cpu.reg(rt));
    }

    // Unaligned load/store. LWL/LWR read the in-flight pending-load value so a
    // matching LWL+LWR pair assembles one word across a boundary.
    fn lwl(&mut self, rt: u32, rs: u32, off: i32) {
        let addr = self.cpu.reg(rs).wrapping_add(off as u32);
        let cur = if self.cpu.d_pend_reg == rt {
            self.cpu.d_pend_val
        } else {
            self.cpu.regs[rt as usize]
        };
        let w = self.bus.load32(addr & !3);
        let shift = (addr & 3) * 8;
        let v = (cur & (0x00ff_ffff >> shift)) | (w << (24 - shift));
        self.cpu.delayed_load(rt, v);
    }
    fn lwr(&mut self, rt: u32, rs: u32, off: i32) {
        let addr = self.cpu.reg(rs).wrapping_add(off as u32);
        let cur = if self.cpu.d_pend_reg == rt {
            self.cpu.d_pend_val
        } else {
            self.cpu.regs[rt as usize]
        };
        let w = self.bus.load32(addr & !3);
        let shift = (addr & 3) * 8;
        let mask = if shift == 0 { 0 } else { 0xffff_ffffu32 << (32 - shift) };
        let v = (cur & mask) | (w >> shift);
        self.cpu.delayed_load(rt, v);
    }
    fn swl(&mut self, rt: u32, rs: u32, off: i32) {
        let addr = self.cpu.reg(rs).wrapping_add(off as u32);
        let aligned = addr & !3;
        let w = self.bus.load32(aligned);
        let v = self.cpu.reg(rt);
        let shift = (addr & 3) * 8;
        let merged = (w & (0xffff_ff00u32 << shift)) | (v >> (24 - shift));
        self.b_write32(aligned, merged);
    }
    fn swr(&mut self, rt: u32, rs: u32, off: i32) {
        let addr = self.cpu.reg(rs).wrapping_add(off as u32);
        let aligned = addr & !3;
        let w = self.bus.load32(aligned);
        let v = self.cpu.reg(rt);
        let shift = (addr & 3) * 8;
        let mask = if shift == 0 { 0 } else { 0x00ff_ffffu32 >> (24 - shift) };
        let merged = (w & mask) | (v << shift);
        self.b_write32(aligned, merged);
    }

    // ---- coprocessor 0 -----------------------------------------------------
    fn cop0op(&mut self, instr: u32, rs: u32, rt: u32, rd: u32) {
        match rs {
            0x00 => {
                // MFC0 — CAUSE reflects the live hardware interrupt line (IP2)
                let mut v = self.cpu.cop0.read(rd);
                if rd == 13 && self.bus.intc.line {
                    v |= 0x400;
                }
                self.cpu.delayed_load(rt, v);
            }
            0x04 => self.cpu.cop0.write(rd, self.cpu.reg(rt)), // MTC0
            0x10 => {
                if (instr & 0x3f) == 0x10 {
                    self.cpu.cop0.return_from_exception();
                }
            } // RFE
            _ => self.cpu.exception(exc::RI),
        }
    }

    // ---- coprocessor 2 (GTE) ----------------------------------------------
    fn cop2op(&mut self, instr: u32, rs: u32, rt: u32, rd: u32) {
        if instr & 0x200_0000 != 0 {
            self.cpu.gte.execute(instr);
            return;
        }
        match rs {
            0x00 => {
                let v = self.cpu.gte.read_data(rd);
                self.cpu.delayed_load(rt, v);
            } // MFC2
            0x02 => {
                let v = self.cpu.gte.read_control(rd);
                self.cpu.delayed_load(rt, v);
            } // CFC2
            0x04 => self.cpu.gte.write_data(rd, self.cpu.reg(rt)), // MTC2
            0x06 => self.cpu.gte.write_control(rd, self.cpu.reg(rt)), // CTC2
            _ => self.cpu.exception(exc::RI),
        }
    }
    fn lwc2(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 3 != 0 {
            self.cpu.exception_bad(exc::ADEL, a);
            return;
        }
        let v = self.bus.load32(a);
        self.cpu.gte.write_data(rt, v);
    }
    fn swc2(&mut self, rt: u32, rs: u32, off: i32) {
        let a = self.cpu.reg(rs).wrapping_add(off as u32);
        if a & 3 != 0 {
            self.cpu.exception_bad(exc::ADES, a);
            return;
        }
        let v = self.cpu.gte.read_data(rt);
        self.b_write32(a, v);
    }
}
