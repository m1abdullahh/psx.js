//! A CD-ROM disc image (a raw `.bin`, 2352-byte sectors). Port of `src/disc.js`.
//!
//! A PS1 disc is addressed in two ways:
//!   * MSF (minute:second:frame) — how the CPU asks for a position (Setloc), BCD.
//!   * LBA (logical block address) — a flat sector index. 75 frames per second,
//!     and a fixed 150-frame (2-second) lead-in, so LBA = (m*60+s)*75 + f - 150.
//!
//! Each 2352-byte "Mode 2" sector is: 12 sync + 4 header + 8 subheader + 2048
//! user data + 4 EDC + 276 ECC. The 2048 bytes of user data (a game's actual
//! file data) start at offset 24.

const SECTOR: usize = 2352;
const DATA_OFFSET: usize = 24; // start of the 2048-byte user data in a Mode 2 sector
const DATA_SIZE: usize = 2048;

pub struct Disc {
    /// The raw disc image. The JS reference hides the bytes behind a `reader`
    /// closure so Node can stream a 600 MB file on demand; here we keep the whole
    /// image in memory and index it directly (mirrors `Disc.fromBytes`).
    pub data: Vec<u8>,
    pub sector_count: usize,
}

impl Disc {
    /// Build a disc from a raw image (mirrors JS `Disc.fromBytes`).
    pub fn new(bytes: Vec<u8>) -> Self {
        let sector_count = bytes.len() / SECTOR;
        Disc {
            data: bytes,
            sector_count,
        }
    }

    /// The 2352 raw bytes of a sector. Clamps at the end of the image — JS
    /// `subarray` returns fewer bytes (or an empty view) past the end rather than
    /// reading garbage.
    #[inline]
    pub fn read_sector(&self, lba: u32) -> &[u8] {
        let start = (lba as usize).wrapping_mul(SECTOR);
        if start >= self.data.len() {
            return &[];
        }
        let end = (start + SECTOR).min(self.data.len());
        &self.data[start..end]
    }

    /// The 2048-byte user-data payload of a sector.
    #[inline]
    pub fn read_data(&self, lba: u32) -> &[u8] {
        let s = self.read_sector(lba);
        let start = DATA_OFFSET.min(s.len());
        let end = (DATA_OFFSET + DATA_SIZE).min(s.len());
        &s[start..end]
    }

    /// MSF -> LBA (the 2-second lead-in subtracted).
    #[inline]
    pub fn msf_to_lba(m: u32, s: u32, f: u32) -> u32 {
        ((m * 60 + s) * 75 + f).wrapping_sub(150)
    }
}
