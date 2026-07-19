//! The CD-ROM controller. Port of `src/cdrom.js`.
//!
//! This is the most state-machine-y device on the machine. The CPU talks to it
//! through four byte-wide registers (0x1F801800..03) whose meaning changes with a
//! 2-bit "index". The interaction is asynchronous, like a tiny message protocol:
//!
//!   1. CPU picks index 0, pushes parameter bytes, then writes a command byte.
//!   2. The drive works for a while (we model the delay), then pushes a RESPONSE
//!      into a FIFO and raises an interrupt whose "type" (INT1..INT5) says what
//!      kind of response it is (INT3 = acknowledge, INT2 = a command completed,
//!      INT1 = a data sector is ready, INT5 = error).
//!   3. The CPU's interrupt handler reads the flag, drains the response FIFO, and
//!      ACKNOWLEDGES by writing the flag bits back - which lets the next queued
//!      response through.
//!
//! Sector data (the actual game bytes) is delivered separately through a data
//! FIFO, usually pulled out by DMA channel 3.
//!
//! TIMING MATTERS HERE more than anywhere else: a real drive delivers one sector
//! per 1/75th of a second (1/150th at double speed) - an eternity of CPU time.
//! Game CD libraries are written against that rhythm: read a sector, process it,
//! pause the drive, all long before the next sector could possibly arrive. If we
//! deliver sectors too fast, a stray "data ready" interrupt fires before the
//! game's Pause lands - a situation impossible on hardware - and the library
//! treats it as a failed read. So sector pacing below uses the real rate.

use std::collections::VecDeque;

use crate::disc::Disc;
use crate::interrupts::{irq, Interrupts};

// status byte bits
const MOTOR: u8 = 0x02;
const SEEK: u8 = 0x40;
const READ: u8 = 0x20;
#[allow(dead_code)]
const IDERR: u8 = 0x08;
const ERROR: u8 = 0x01;

#[inline]
fn bcd(x: u8) -> u32 {
    ((x >> 4) & 0xf) as u32 * 10 + (x & 0xf) as u32
}
#[inline]
fn to_bcd(x: u32) -> u8 {
    (((x / 10) << 4) | (x % 10)) as u8
}

// One sector at single speed: 33.8688 MHz / 75 sectors per second.
const CYCLES_PER_SECTOR_1X: i64 = 451584;

struct QueueEntry {
    typ: u32,
    resp: Vec<u8>,
    delay: i64,
}

pub struct Cdrom {
    disc: Option<Disc>,
    region: [u8; 4], // licence region reported by GetID (US BIOS default: "SCEA")

    index: u32,
    param: Vec<u8>,
    response: VecDeque<u8>,
    data: Vec<u8>,
    data_ptr: usize,

    ie: u32,    // interrupt enable (bit n-1 enables INTn)
    iflag: u32, // interrupt flag  (low 3 bits = INT type)
    #[allow(dead_code)]
    stat: u8, // base drive status
    mode: u32,
    sector_size: u32,

    seek_lba: u32,
    read_lba: u32,
    reading: bool,
    cmd_busy: bool, // a just-issued command hasn't been acknowledged yet

    queue: VecDeque<QueueEntry>, // pending {type, resp, delay}
    read_delay: i64,
    sector_data: Option<Vec<u8>>, // the sector announced by the last INT1
    #[allow(dead_code)]
    pending_sector: Option<u32>,
    bfrd: bool, // "want data" level (latch happens on 0->1 only)
}

impl Default for Cdrom {
    fn default() -> Self {
        Self::new()
    }
}

impl Cdrom {
    pub fn new() -> Self {
        Cdrom {
            disc: None,
            region: *b"SCEA",
            index: 0,
            param: Vec::new(),
            response: VecDeque::new(),
            data: Vec::new(),
            data_ptr: 0,
            ie: 0,
            iflag: 0,
            stat: MOTOR,
            mode: 0,
            sector_size: 2048,
            seek_lba: 0,
            read_lba: 0,
            reading: false,
            cmd_busy: false,
            queue: VecDeque::new(),
            read_delay: 0,
            sector_data: None,
            pending_sector: None,
            bfrd: false,
        }
    }

    pub fn set_disc(&mut self, disc: Disc) {
        self.disc = Some(disc);
        self.stat = MOTOR;
    }

    // Cycles between delivered sectors: mode bit 7 = double speed.
    #[inline]
    fn sector_cycles(&self) -> i64 {
        if self.mode & 0x80 != 0 {
            CYCLES_PER_SECTOR_1X >> 1
        } else {
            CYCLES_PER_SECTOR_1X
        }
    }

    // The status byte games poll: motor on, plus "read in progress" while reading.
    #[inline]
    fn drive_stat(&self) -> u8 {
        MOTOR | if self.reading { READ } else { 0 }
    }

    // ---- register interface -----------------------------------------------
    pub fn load(&mut self, addr: u32, _size: u32) -> u32 {
        match addr & 3 {
            0 => self.status_register(),
            1 => self.response.pop_front().map(|b| b as u32).unwrap_or(0),
            2 => {
                if self.data_ptr < self.data.len() {
                    let b = self.data[self.data_ptr] as u32;
                    self.data_ptr += 1;
                    b
                } else {
                    0
                }
            }
            3 => (if self.index & 1 != 0 { self.iflag } else { self.ie }) | 0xe0,
            _ => 0,
        }
    }

    pub fn store(&mut self, addr: u32, _size: u32, v: u32, _intc: &mut Interrupts) {
        let v = v & 0xff;
        match addr & 3 {
            0 => self.index = v & 3,
            1 => {
                if self.index == 0 {
                    self.command(v);
                }
            }
            2 => {
                if self.index == 0 {
                    self.param.push(v as u8);
                } else if self.index == 1 {
                    self.ie = v & 0x1f;
                }
            }
            3 => {
                if self.index == 0 {
                    // "want data" (BFRD): the sector is latched into the data FIFO
                    // only on the 0->1 TRANSITION. A redundant set must NOT touch
                    // the read pointer - games drain one sector with several
                    // partial DMAs (e.g. 12-byte header, then 2048-byte body),
                    // re-asserting the bit between them.
                    if v & 0x80 != 0 {
                        if !self.bfrd {
                            self.bfrd = true;
                            self.fill_data_fifo();
                        }
                    } else {
                        self.bfrd = false;
                        self.data = Vec::new();
                        self.data_ptr = 0;
                    }
                } else if self.index == 1 {
                    self.iflag &= !(v & 0x1f); // acknowledge
                    if v & 0x40 != 0 {
                        self.param.clear(); // reset parameter FIFO
                    }
                }
            }
            _ => {}
        }
    }

    fn status_register(&self) -> u32 {
        let mut s = self.index & 3;
        if self.param.is_empty() {
            s |= 0x08; // parameter FIFO empty
        }
        if self.param.len() < 16 {
            s |= 0x10; // parameter FIFO not full
        }
        if !self.response.is_empty() {
            s |= 0x20; // response FIFO not empty
        }
        if self.data_ptr < self.data.len() {
            s |= 0x40; // data FIFO not empty
        }
        if self.cmd_busy {
            s |= 0x80; // command being processed
        }
        s
    }

    // ---- timed interrupt delivery -----------------------------------------
    fn enqueue(&mut self, typ: u32, resp: Vec<u8>, delay: i64) {
        self.queue.push_back(QueueEntry { typ, resp, delay });
    }

    pub fn step(&mut self, cycles: i64, intc: &mut Interrupts) {
        // Pace continuous reads at the real drive rate; hold delivery while a
        // prior interrupt is unacknowledged (the controller buffers, it doesn't
        // pile on).
        if self.reading && self.iflag == 0 && self.queue.is_empty() {
            self.read_delay -= cycles;
            if self.read_delay <= 0 {
                self.read_sector_event();
            }
        }
        if self.queue.is_empty() || self.iflag != 0 {
            return; // wait for the CPU to ack
        }
        {
            let front = self.queue.front_mut().unwrap();
            front.delay -= cycles;
        }
        if self.queue.front().unwrap().delay <= 0 {
            let ev = self.queue.pop_front().unwrap();
            self.response = ev.resp.into_iter().collect();
            self.iflag = ev.typ;
            if ev.typ == 3 || ev.typ == 5 {
                self.cmd_busy = false; // command acknowledged
            }
            if self.ie & (1 << (ev.typ - 1)) != 0 {
                intc.raise(irq::CDROM); // enable is a bitmask
            }
        }
    }

    // continuous read: snapshot one sector, signal it, then wait a sector time
    fn read_sector_event(&mut self) {
        if self.disc.is_none() {
            self.enqueue(5, vec![self.drive_stat() | ERROR, 0x04], 25000);
            self.reading = false;
            return;
        }
        self.pending_sector = Some(self.read_lba);
        // copy: the reader may reuse its buffer
        let sector = self.disc.as_ref().unwrap().read_sector(self.read_lba).to_vec();
        self.sector_data = Some(sector);
        self.read_lba = self.read_lba.wrapping_add(1);
        self.enqueue(1, vec![self.drive_stat()], 5000);
        self.read_delay = self.sector_cycles();
    }

    fn fill_data_fifo(&mut self) {
        let data = {
            let raw = match &self.sector_data {
                Some(r) => r,
                None => return,
            };
            let (start, len) = if self.sector_size == 2340 {
                (12usize, 2340usize)
            } else {
                (24usize, 2048usize)
            };
            let s = start.min(raw.len());
            let e = (start + len).min(raw.len());
            raw[s..e].to_vec()
        };
        self.data = data;
        self.data_ptr = 0;
    }

    pub fn dma_read(&mut self) -> u32 {
        // one 32-bit word to DMA channel 3
        let mut w = 0u32;
        for i in 0..4 {
            let b = if self.data_ptr < self.data.len() {
                let b = self.data[self.data_ptr] as u32;
                self.data_ptr += 1;
                b
            } else {
                0
            };
            w |= b << (i * 8);
        }
        w
    }

    // ---- command dispatch --------------------------------------------------
    fn command(&mut self, cmd: u32) {
        let p = std::mem::take(&mut self.param);
        self.cmd_busy = true;
        match cmd {
            0x01 => self.enqueue(3, vec![self.drive_stat()], 25000), // GetStat
            0x02 => {
                // Setloc (amm ass asect, BCD)
                let m = bcd(p.first().copied().unwrap_or(0));
                let s = bcd(p.get(1).copied().unwrap_or(0));
                let f = bcd(p.get(2).copied().unwrap_or(0));
                self.seek_lba = Disc::msf_to_lba(m, s, f);
                self.enqueue(3, vec![self.drive_stat()], 25000);
            }
            0x06 | 0x1b => {
                // ReadN / ReadS
                self.read_lba = self.seek_lba;
                self.reading = true;
                self.read_delay = self.sector_cycles();
                self.enqueue(3, vec![self.drive_stat()], 25000); // ack shows "reading"
            }
            0x09 => {
                // Pause: ack while still reading, completion after the stop
                let ack_stat = self.drive_stat();
                self.reading = false;
                self.enqueue(3, vec![ack_stat], 25000);
                self.enqueue(2, vec![self.drive_stat()], 150000);
            }
            0x0a => {
                // Init
                self.mode = 0;
                self.sector_size = 2048;
                self.reading = false;
                self.stat = MOTOR;
                self.enqueue(3, vec![self.drive_stat()], 25000);
                self.enqueue(2, vec![self.drive_stat()], 40000);
            }
            0x0b | 0x0c | 0x0d => self.enqueue(3, vec![self.drive_stat()], 25000), // Mute/Demute/Setfilter
            0x0e => {
                // Setmode
                self.mode = p.first().copied().unwrap_or(0) as u32;
                self.sector_size = if self.mode & 0x20 != 0 { 2340 } else { 2048 };
                self.enqueue(3, vec![self.drive_stat()], 25000);
            }
            0x15 | 0x16 => {
                // SeekL / SeekP
                self.read_lba = self.seek_lba;
                self.enqueue(3, vec![self.drive_stat() | SEEK], 25000);
                self.enqueue(2, vec![self.drive_stat()], 40000);
            }
            0x19 => self.test(&p), // Test
            0x1a => {
                // GetID
                self.enqueue(3, vec![self.drive_stat()], 25000);
                self.enqueue_get_id();
            }
            0x11 => {
                // GetlocP: track, index, then relative + absolute MSF (BCD)
                let lba = (if self.reading { self.read_lba } else { self.seek_lba }).wrapping_add(150);
                let f = lba % 75;
                let s = (lba / 75) % 60;
                let m = lba / 4500;
                self.enqueue(
                    3,
                    vec![1, 1, to_bcd(m), to_bcd(s), to_bcd(f), to_bcd(m), to_bcd(s), to_bcd(f)],
                    25000,
                );
            }
            _ => self.enqueue(3, vec![self.drive_stat()], 25000), // ack anything else
        }
    }

    fn test(&mut self, p: &[u8]) {
        // 0x20 = "get controller BIOS version/date" - a fixed 4-byte reply
        if p.first().copied().unwrap_or(0) == 0x20 {
            self.enqueue(3, vec![0x94, 0x09, 0x19, 0xc0], 25000);
        } else {
            self.enqueue(3, vec![self.drive_stat()], 25000);
        }
    }

    fn enqueue_get_id(&mut self) {
        if self.disc.is_none() {
            // no disc
            self.enqueue(5, vec![self.drive_stat() | ERROR, 0x40], 40000);
            return;
        }
        // licensed data disc: flags=0x00, type=0x20 (mode2), then the region string
        let r = self.region;
        self.enqueue(
            2,
            vec![self.drive_stat(), 0x00, 0x20, 0x00, r[0], r[1], r[2], r[3]],
            40000,
        );
    }
}
