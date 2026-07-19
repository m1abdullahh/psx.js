//! The PS-EXE sideloader. Port of `src/exe.js`.
//!
//! A PS-EXE is a 0x800-byte header followed by a code payload copied into RAM,
//! with an entry point to jump to. Lets us run homebrew and the JaCzekanski test
//! programs with no BIOS and no CD-ROM.

use crate::bus::RAM_SIZE;
use crate::psx::Psx;

#[derive(Debug, Clone, Copy)]
pub struct ExeHeader {
    pub pc0: u32,
    pub gp0: u32,
    pub t_addr: u32,
    pub t_size: u32,
    pub s_addr: u32,
    pub s_size: u32,
}

fn rd_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

pub fn parse_exe_header(bytes: &[u8]) -> Result<ExeHeader, String> {
    if bytes.len() < 0x800 || &bytes[0..8] != b"PS-X EXE" {
        let magic: String = bytes.iter().take(8).map(|&b| b as char).collect();
        return Err(format!("not a PS-EXE (magic=\"{magic}\")"));
    }
    Ok(ExeHeader {
        pc0: rd_u32(bytes, 0x10),
        gp0: rd_u32(bytes, 0x14),
        t_addr: rd_u32(bytes, 0x18),
        t_size: rd_u32(bytes, 0x1c),
        s_addr: rd_u32(bytes, 0x30),
        s_size: rd_u32(bytes, 0x34),
    })
}

impl Psx {
    /// Copy the payload into RAM and set the CPU up to start executing it.
    pub fn load_exe(&mut self, bytes: &[u8], default_sp: u32) -> ExeHeader {
        let h = parse_exe_header(bytes).expect("valid PS-EXE");
        let start = 0x800usize;
        let end = start + h.t_size as usize;
        let payload = &bytes[start..end.min(bytes.len())];

        let phys = (self.bus.mask(h.t_addr) & (RAM_SIZE as u32 - 1)) as usize;
        self.bus.ram_mut()[phys..phys + payload.len()].copy_from_slice(payload);

        self.cpu.pc = h.pc0;
        self.cpu.next_pc = h.pc0.wrapping_add(4);
        self.cpu.current_pc = h.pc0;

        self.cpu.set_reg(28, h.gp0); // $gp
        let sp = if h.s_addr != 0 {
            h.s_addr.wrapping_add(h.s_size)
        } else {
            default_sp
        };
        self.cpu.set_reg(29, sp); // $sp
        self.cpu.set_reg(30, sp); // $fp
        h
    }
}

/// Default stack pointer used when the EXE leaves the stack unset.
pub const DEFAULT_SP: u32 = 0x801f_fff0;
