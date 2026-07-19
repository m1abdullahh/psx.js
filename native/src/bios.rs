//! BIOS: holds the (optional) ROM-loaded flag and TTY-capture state, and
//! high-level-emulates the console-output BIOS calls so test programs and
//! homebrew print without a real BIOS. Port of `src/bios.js`.
//!
//! On hardware, code prints by loading a function number into $t1 (r9) and
//! jumping to 0xA0/0xB0/0xC0. We intercept execution reaching those addresses
//! (see `Psx::cpu_step`) and emulate the handful of functions producing output.

use crate::psx::Psx;

// $a0..$a3 are r4..r7
const A0: u32 = 4;
const A1: u32 = 5;
const A2: u32 = 6;
const A3: u32 = 7;

pub struct Bios {
    pub hle_enabled: bool,
    /// Captured TTY output as raw char codes (each `put_char` appends exactly one
    /// byte, matching the JS reference's per-code-unit line accounting).
    pub tty: Vec<u8>,
    /// When true, characters are also written to stdout live (CLI runner).
    pub echo: bool,
    pub rom_loaded: bool,
}

impl Default for Bios {
    fn default() -> Self {
        Self::new()
    }
}

impl Bios {
    pub fn new() -> Self {
        Bios { hle_enabled: true, tty: Vec::new(), echo: false, rom_loaded: false }
    }

    pub fn put_char(&mut self, code: u32) {
        let b = (code & 0xff) as u8;
        self.tty.push(b);
        if self.echo {
            use std::io::Write;
            print!("{}", b as char);
            let _ = std::io::stdout().flush();
        }
    }

    /// The captured TTY as a string (Latin-1 decode of the raw char codes).
    pub fn tty_str(&self) -> String {
        self.tty.iter().map(|&b| b as char).collect()
    }
}

impl Psx {
    /// Called when execution reaches 0xA0 / 0xB0 / 0xC0.
    pub fn hle_call(&mut self, base: u32) {
        let fun = self.cpu.reg(9) & 0xff; // $t1
        if base == 0xa0 {
            match fun {
                0x3c => {
                    let c = self.cpu.reg(A0);
                    self.bus.bios.put_char(c);
                } // std_out_putchar
                0x3e => {
                    let p = self.cpu.reg(A0);
                    self.hle_puts(p);
                } // std_out_puts
                0x3f => self.hle_printf(), // printf
                _ => {}
            }
        } else if base == 0xb0 {
            match fun {
                0x3d => {
                    let c = self.cpu.reg(A0);
                    self.bus.bios.put_char(c);
                } // std_out_putchar
                0x3f => {
                    let p = self.cpu.reg(A0);
                    self.hle_puts(p);
                } // std_out_puts
                _ => {}
            }
        }
        // return to caller: jr $ra
        let ra = self.cpu.reg(31);
        self.cpu.pc = ra;
        self.cpu.next_pc = ra.wrapping_add(4);
    }

    fn hle_puts(&mut self, ptr: u32) {
        let mut ptr = ptr;
        for _ in 0..0x10000 {
            let c = self.bus.load8(ptr);
            if c == 0 {
                break;
            }
            self.bus.bios.put_char(c);
            ptr = ptr.wrapping_add(1);
        }
    }

    fn hle_next_arg(&mut self, args: &[u32; 3], argi: &mut usize, stack_off: &mut u32) -> u32 {
        if *argi < 3 {
            let v = args[*argi];
            *argi += 1;
            v
        } else {
            let v = self.bus.load32(self.cpu.reg(29).wrapping_add(*stack_off));
            *stack_off += 4;
            *argi += 1;
            v
        }
    }

    /// A pragmatic printf: enough format specifiers for test-ROM output.
    fn hle_printf(&mut self) {
        let mut fmt_ptr = self.cpu.reg(A0);
        let args = [self.cpu.reg(A1), self.cpu.reg(A2), self.cpu.reg(A3)];
        let mut argi = 0usize;
        let mut stack_off = 16u32;

        let mut fmt: Vec<u8> = Vec::new();
        loop {
            let c = self.bus.load8(fmt_ptr) as u8;
            fmt_ptr = fmt_ptr.wrapping_add(1);
            if c == 0 {
                break;
            }
            fmt.push(c);
            if fmt.len() > 0x10000 {
                break;
            }
        }

        let mut i = 0;
        while i < fmt.len() {
            let c = fmt[i];
            if c != b'%' {
                self.bus.bios.put_char(c as u32);
                i += 1;
                continue;
            }
            i += 1;
            let mut spec: Vec<u8> = Vec::new();
            while i < fmt.len() && matches!(fmt[i], b'-' | b'+' | b' ' | b'0' | b'#') {
                spec.push(fmt[i]);
                i += 1;
            }
            let mut width: Vec<u8> = Vec::new();
            while i < fmt.len() && fmt[i].is_ascii_digit() {
                width.push(fmt[i]);
                i += 1;
            }
            let conv = if i < fmt.len() { fmt[i] } else { 0 };

            let mut out = String::new();
            match conv {
                b'd' | b'i' => {
                    let v = self.hle_next_arg(&args, &mut argi, &mut stack_off);
                    out = (v as i32).to_string();
                }
                b'u' => {
                    let v = self.hle_next_arg(&args, &mut argi, &mut stack_off);
                    out = v.to_string();
                }
                b'x' => {
                    let v = self.hle_next_arg(&args, &mut argi, &mut stack_off);
                    out = format!("{v:x}");
                }
                b'X' => {
                    let v = self.hle_next_arg(&args, &mut argi, &mut stack_off);
                    out = format!("{v:X}");
                }
                b'c' => {
                    let v = self.hle_next_arg(&args, &mut argi, &mut stack_off);
                    out.push(((v & 0xff) as u8) as char);
                }
                b's' => {
                    let mut p = self.hle_next_arg(&args, &mut argi, &mut stack_off);
                    loop {
                        let ch = self.bus.load8(p) as u8;
                        if ch == 0 {
                            break;
                        }
                        out.push(ch as char);
                        p = p.wrapping_add(1);
                    }
                }
                b'%' => out.push('%'),
                _ => {
                    out.push('%');
                    for &s in &spec {
                        out.push(s as char);
                    }
                    for &w in &width {
                        out.push(w as char);
                    }
                    if conv != 0 {
                        out.push(conv as char);
                    }
                }
            }

            if !width.is_empty() {
                let w: usize = std::str::from_utf8(&width).unwrap().parse().unwrap_or(0);
                let left = spec.contains(&b'-');
                let zero = spec.contains(&b'0') && !left;
                while out.chars().count() < w {
                    if left {
                        out.push(' ');
                    } else {
                        out.insert(0, if zero { '0' } else { ' ' });
                    }
                }
            }
            for ch in out.chars() {
                self.bus.bios.put_char(ch as u32);
            }
            i += 1;
        }
    }
}
