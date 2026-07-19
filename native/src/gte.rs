//! GTE (COP2) — geometry transform engine. Stub that round-trips its register
//! file so MFC2/MTC2/CFC2/CTC2 behave; the full fixed-point math lands in a
//! later milestone. Port target: `src/gte.js`.

pub struct Gte {
    data: [u32; 32],
    control: [u32; 32],
}

impl Default for Gte {
    fn default() -> Self {
        Self::new()
    }
}

impl Gte {
    pub fn new() -> Self {
        Gte { data: [0; 32], control: [0; 32] }
    }

    pub fn execute(&mut self, _instr: u32) {}

    pub fn read_data(&mut self, rd: u32) -> u32 {
        self.data[(rd & 31) as usize]
    }
    pub fn read_control(&mut self, rd: u32) -> u32 {
        self.control[(rd & 31) as usize]
    }
    pub fn write_data(&mut self, rd: u32, v: u32) {
        self.data[(rd & 31) as usize] = v;
    }
    pub fn write_control(&mut self, rd: u32, v: u32) {
        self.control[(rd & 31) as usize] = v;
    }
}
