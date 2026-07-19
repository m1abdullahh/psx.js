//! CPU port validation — a Rust port of `../../test/cpu.test.js` and the
//! hello-TTY case from `../../test/exe.test.js`. Hand-assembled programs run
//! against RAM and we assert on registers / memory / exception state.

use psx::exe::DEFAULT_SP;
use psx::psx::Psx;

// ---- a tiny MIPS assembler (port of test/asm.js) --------------------------
#[allow(dead_code)]
mod asm {
    fn r(funct: u32, rd: u32, rs: u32, rt: u32, sh: u32) -> u32 {
        ((rs & 31) << 21) | ((rt & 31) << 16) | ((rd & 31) << 11) | ((sh & 31) << 6) | (funct & 0x3f)
    }
    fn i(op: u32, rt: u32, rs: u32, imm: i32) -> u32 {
        ((op & 0x3f) << 26) | ((rs & 31) << 21) | ((rt & 31) << 16) | ((imm as u32) & 0xffff)
    }
    fn j_(op: u32, target: u32) -> u32 {
        ((op & 0x3f) << 26) | ((target >> 2) & 0x3ff_ffff)
    }

    pub fn addiu(rt: u32, rs: u32, imm: i32) -> u32 { i(0x09, rt, rs, imm) }
    pub fn addi(rt: u32, rs: u32, imm: i32) -> u32 { i(0x08, rt, rs, imm) }
    pub fn andi(rt: u32, rs: u32, imm: i32) -> u32 { i(0x0c, rt, rs, imm) }
    pub fn ori(rt: u32, rs: u32, imm: i32) -> u32 { i(0x0d, rt, rs, imm) }
    pub fn xori(rt: u32, rs: u32, imm: i32) -> u32 { i(0x0e, rt, rs, imm) }
    pub fn lui(rt: u32, imm: i32) -> u32 { i(0x0f, rt, 0, imm) }
    pub fn slti(rt: u32, rs: u32, imm: i32) -> u32 { i(0x0a, rt, rs, imm) }
    pub fn sltiu(rt: u32, rs: u32, imm: i32) -> u32 { i(0x0b, rt, rs, imm) }

    pub fn add(rd: u32, rs: u32, rt: u32) -> u32 { r(0x20, rd, rs, rt, 0) }
    pub fn addu(rd: u32, rs: u32, rt: u32) -> u32 { r(0x21, rd, rs, rt, 0) }
    pub fn sub(rd: u32, rs: u32, rt: u32) -> u32 { r(0x22, rd, rs, rt, 0) }
    pub fn subu(rd: u32, rs: u32, rt: u32) -> u32 { r(0x23, rd, rs, rt, 0) }
    pub fn and(rd: u32, rs: u32, rt: u32) -> u32 { r(0x24, rd, rs, rt, 0) }
    pub fn or(rd: u32, rs: u32, rt: u32) -> u32 { r(0x25, rd, rs, rt, 0) }
    pub fn xor(rd: u32, rs: u32, rt: u32) -> u32 { r(0x26, rd, rs, rt, 0) }
    pub fn nor(rd: u32, rs: u32, rt: u32) -> u32 { r(0x27, rd, rs, rt, 0) }
    pub fn slt(rd: u32, rs: u32, rt: u32) -> u32 { r(0x2a, rd, rs, rt, 0) }
    pub fn sltu(rd: u32, rs: u32, rt: u32) -> u32 { r(0x2b, rd, rs, rt, 0) }

    pub fn sll(rd: u32, rt: u32, sh: u32) -> u32 { r(0x00, rd, 0, rt, sh) }
    pub fn srl(rd: u32, rt: u32, sh: u32) -> u32 { r(0x02, rd, 0, rt, sh) }
    pub fn sra(rd: u32, rt: u32, sh: u32) -> u32 { r(0x03, rd, 0, rt, sh) }

    pub fn mult(rs: u32, rt: u32) -> u32 { r(0x18, 0, rs, rt, 0) }
    pub fn multu(rs: u32, rt: u32) -> u32 { r(0x19, 0, rs, rt, 0) }
    pub fn div(rs: u32, rt: u32) -> u32 { r(0x1a, 0, rs, rt, 0) }
    pub fn divu(rs: u32, rt: u32) -> u32 { r(0x1b, 0, rs, rt, 0) }
    pub fn mfhi(rd: u32) -> u32 { r(0x10, rd, 0, 0, 0) }
    pub fn mflo(rd: u32) -> u32 { r(0x12, rd, 0, 0, 0) }

    pub fn lb(rt: u32, rs: u32, imm: i32) -> u32 { i(0x20, rt, rs, imm) }
    pub fn lbu(rt: u32, rs: u32, imm: i32) -> u32 { i(0x24, rt, rs, imm) }
    pub fn lw(rt: u32, rs: u32, imm: i32) -> u32 { i(0x23, rt, rs, imm) }
    pub fn lwl(rt: u32, rs: u32, imm: i32) -> u32 { i(0x22, rt, rs, imm) }
    pub fn lwr(rt: u32, rs: u32, imm: i32) -> u32 { i(0x26, rt, rs, imm) }
    pub fn sb(rt: u32, rs: u32, imm: i32) -> u32 { i(0x28, rt, rs, imm) }
    pub fn sw(rt: u32, rs: u32, imm: i32) -> u32 { i(0x2b, rt, rs, imm) }

    pub fn beq(rs: u32, rt: u32, off: i32) -> u32 { i(0x04, rt, rs, off) }
    pub fn bne(rs: u32, rt: u32, off: i32) -> u32 { i(0x05, rt, rs, off) }
    pub fn j(target: u32) -> u32 { j_(0x02, target) }
    pub fn jal(target: u32) -> u32 { j_(0x03, target) }
    pub fn jr(rs: u32) -> u32 { r(0x08, 0, rs, 0, 0) }
    pub fn nop() -> u32 { 0 }
}

fn run(words: &[u32], steps: usize) -> Psx {
    let mut psx = Psx::new();
    for (i, &w) in words.iter().enumerate() {
        psx.bus.store32((i * 4) as u32, w);
    }
    psx.cpu.pc = 0;
    psx.cpu.next_pc = 4;
    psx.cpu.current_pc = 0;
    for _ in 0..steps {
        psx.cpu_step();
    }
    psx
}
fn reg(psx: &Psx, i: u32) -> u32 {
    psx.cpu.reg(i)
}

#[test]
fn addiu_builds_an_immediate() {
    let psx = run(&[asm::addiu(1, 0, 5), asm::addiu(2, 1, 10)], 2);
    assert_eq!(reg(&psx, 1), 5);
    assert_eq!(reg(&psx, 2), 15);
}

#[test]
fn lui_ori_assembles_a_constant() {
    let psx = run(&[asm::lui(1, 0xdead), asm::ori(1, 1, 0xbeef)], 2);
    assert_eq!(reg(&psx, 1), 0xdead_beef);
}

#[test]
fn r0_is_always_zero() {
    let psx = run(&[asm::addiu(0, 0, 1234)], 1);
    assert_eq!(reg(&psx, 0), 0);
}

#[test]
fn addu_wraps_modulo_2_32() {
    let psx = run(
        &[asm::lui(1, 0xffff), asm::ori(1, 1, 0xffff), asm::addiu(2, 0, 1), asm::addu(3, 1, 2)],
        4,
    );
    assert_eq!(reg(&psx, 3), 0);
}

#[test]
fn add_overflow_raises_exception() {
    let psx = run(
        &[asm::lui(1, 0x7fff), asm::ori(1, 1, 0xffff), asm::addiu(2, 0, 1), asm::add(3, 1, 2)],
        4,
    );
    assert_eq!(reg(&psx, 3), 0, "destination not written on overflow");
    assert_eq!(psx.cpu.cop0.epc, 0x0c, "EPC points at the faulting ADD");
    assert_eq!((psx.cpu.cop0.cause >> 2) & 0x1f, 0x0c, "ExcCode = Overflow");
    assert_eq!(psx.cpu.pc, 0x8000_0080, "jumped to the RAM exception vector");
}

#[test]
fn slt_signed_sltu_unsigned() {
    let psx = run(
        &[
            asm::addiu(1, 0, -1),
            asm::addiu(2, 0, 1),
            asm::slt(3, 1, 2),
            asm::sltu(4, 1, 2),
        ],
        4,
    );
    assert_eq!(reg(&psx, 3), 1);
    assert_eq!(reg(&psx, 4), 0);
}

#[test]
fn shifts_sll_srl_sra() {
    let psx = run(
        &[asm::lui(1, 0x8000), asm::srl(2, 1, 4), asm::sra(3, 1, 4), asm::sll(4, 1, 1)],
        4,
    );
    assert_eq!(reg(&psx, 2), 0x0800_0000);
    assert_eq!(reg(&psx, 3), 0xf800_0000);
    assert_eq!(reg(&psx, 4), 0);
}

#[test]
fn branch_delay_slot_executes() {
    let psx = run(
        &[
            asm::addiu(1, 0, 1),
            asm::beq(0, 0, 2),
            asm::addiu(2, 0, 99),
            asm::addiu(4, 0, 55),
            asm::addiu(3, 0, 7),
        ],
        4,
    );
    assert_eq!(reg(&psx, 2), 99, "delay slot executed");
    assert_eq!(reg(&psx, 4), 0, "instruction after delay slot was skipped");
    assert_eq!(reg(&psx, 3), 7, "landed at the branch target");
}

#[test]
fn load_delay_slot_sees_old_value() {
    let psx = run(
        &[
            asm::lui(2, 0),
            asm::ori(2, 0, 0x100),
            asm::lui(3, 0xabcd),
            asm::ori(3, 3, 0x1234),
            asm::sw(3, 2, 0),
            asm::addiu(5, 0, 1),
            asm::lw(5, 2, 0),
            asm::addu(6, 5, 0),
            asm::addu(7, 5, 0),
        ],
        9,
    );
    assert_eq!(reg(&psx, 6), 1, "delay slot saw the old value");
    assert_eq!(reg(&psx, 7), 0xabcd_1234, "value landed one instruction later");
}

#[test]
fn jal_links_return_address() {
    let psx = run(&[asm::jal(0x20), asm::nop()], 2);
    assert_eq!(reg(&psx, 31), 0x08);
    assert_eq!(psx.cpu.pc, 0x20);
}

#[test]
fn jr_returns_through_register() {
    let psx = run(&[asm::addiu(1, 0, 0x30), asm::jr(1), asm::nop()], 3);
    assert_eq!(psx.cpu.pc, 0x30);
}

#[test]
fn mult_mfhi_mflo() {
    let psx = run(
        &[asm::addiu(1, 0, 0x1000), asm::addiu(2, 0, 0x1000), asm::mult(1, 2), asm::mflo(3), asm::mfhi(4)],
        5,
    );
    assert_eq!(reg(&psx, 3), 0x0100_0000);
    assert_eq!(reg(&psx, 4), 0);
}

#[test]
fn div_signed_with_remainder() {
    let psx = run(
        &[asm::addiu(1, 0, 17), asm::addiu(2, 0, 5), asm::div(1, 2), asm::mflo(3), asm::mfhi(4)],
        5,
    );
    assert_eq!(reg(&psx, 3) as i32, 3);
    assert_eq!(reg(&psx, 4) as i32, 2);
}

#[test]
fn div_by_zero_mips_rule() {
    let psx = run(
        &[asm::addiu(1, 0, 42), asm::addiu(2, 0, 0), asm::div(1, 2), asm::mflo(3), asm::mfhi(4)],
        5,
    );
    assert_eq!(reg(&psx, 3), 0xffff_ffff);
    assert_eq!(reg(&psx, 4), 42);
}

#[test]
fn byte_load_store_sign_extension() {
    let psx = run(
        &[
            asm::addiu(1, 0, 0x200),
            asm::addiu(2, 0, -1),
            asm::sb(2, 1, 0),
            asm::lb(3, 1, 0),
            asm::lbu(4, 1, 0),
        ],
        6,
    );
    assert_eq!(reg(&psx, 3), 0xffff_ffff);
    assert_eq!(reg(&psx, 4), 0x0000_00ff);
}

#[test]
fn lwl_lwr_assemble_unaligned_word() {
    let psx = run(
        &[
            asm::addiu(1, 0, 0x300),
            asm::lui(2, 0x4433),
            asm::ori(2, 2, 0x2211),
            asm::sw(2, 1, 0),
            asm::lui(2, 0x8877),
            asm::ori(2, 2, 0x6655),
            asm::sw(2, 1, 4),
            asm::lwr(5, 1, 1),
            asm::lwl(5, 1, 4),
            asm::nop(),
        ],
        12,
    );
    assert_eq!(reg(&psx, 5), 0x5544_3322);
}

// ---- hello-TTY PS-EXE (port of exe.test.js) --------------------------------
fn make_exe(code: &[u32], pc0: u32, t_addr: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(code.len() * 4);
    for &w in code {
        payload.extend_from_slice(&w.to_le_bytes());
    }
    let mut exe = vec![0u8; 0x800 + payload.len()];
    exe[0..8].copy_from_slice(b"PS-X EXE");
    exe[0x10..0x14].copy_from_slice(&pc0.to_le_bytes());
    exe[0x18..0x1c].copy_from_slice(&t_addr.to_le_bytes());
    exe[0x1c..0x20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    exe[0x800..].copy_from_slice(&payload);
    exe
}

#[test]
fn hello_tty_exe_prints_through_hle_bios() {
    // print O, K, !, \n via the B0 std_out_putchar HLE call, then spin.
    let putchar = |ch: i32| {
        [asm::addiu(9, 0, 0x3d), asm::addiu(4, 0, ch), asm::jal(0xb0), asm::nop()]
    };
    let mut code: Vec<u32> = Vec::new();
    for c in [0x4f, 0x4b, 0x21, 0x0a] {
        code.extend_from_slice(&putchar(c));
    }
    let halt_at = 0x8001_0000 + (code.len() as u32) * 4;
    code.push(asm::j(halt_at));
    code.push(asm::nop());

    let exe = make_exe(&code, 0x8001_0000, 0x8001_0000);
    let mut psx = Psx::new();
    psx.load_exe(&exe, DEFAULT_SP);
    for _ in 0..200 {
        psx.cpu_step();
    }
    assert_eq!(psx.bus.bios.tty_str(), "OK!\n");
}

#[test]
fn loader_sets_stack_pointer_when_exe_leaves_it_zero() {
    let exe = make_exe(&[asm::nop()], 0x8001_0000, 0x8001_0000);
    let mut psx = Psx::new();
    psx.load_exe(&exe, 0x801f_fff0);
    assert_eq!(reg(&psx, 29), 0x801f_fff0);
    assert_eq!(reg(&psx, 30), 0x801f_fff0);
}
