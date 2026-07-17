// disc.js - a CD-ROM disc image (a raw .bin, 2352-byte sectors).
//
// A PS1 disc is addressed in two ways:
//   - MSF (minute:second:frame) - how the CPU asks for a position (Setloc), BCD.
//   - LBA (logical block address) - a flat sector index. 75 frames per second,
//     and a fixed 150-frame (2-second) lead-in, so  LBA = (m*60+s)*75 + f - 150.
//
// Each 2352-byte "Mode 2" sector is: 12 sync + 4 header + 8 subheader + 2048
// user data + 4 EDC + 276 ECC. The 2048 bytes of user data (a game's actual
// file data) start at offset 24.

const SECTOR = 2352;
const DATA_OFFSET = 24;   // start of the 2048-byte user data in a Mode 2 sector
const DATA_SIZE = 2048;

export class Disc {
  // `reader(lba)` returns the 2352 raw bytes of a sector. This indirection lets
  // Node read on demand from a 600 MB file while the browser passes a byte array.
  constructor(reader, sectorCount) {
    this.reader = reader;
    this.sectorCount = sectorCount;
  }

  static fromBytes(bytes) {
    const count = Math.floor(bytes.length / SECTOR);
    return new Disc((lba) => bytes.subarray(lba * SECTOR, lba * SECTOR + SECTOR), count);
  }

  readSector(lba) { return this.reader(lba); }               // 2352 raw
  readData(lba) { return this.readSector(lba).subarray(DATA_OFFSET, DATA_OFFSET + DATA_SIZE); }

  static msfToLba(m, s, f) { return (m * 60 + s) * 75 + f - 150; }
}
