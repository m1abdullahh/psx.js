//! Disc image. Stub for now. Port target: `src/disc.js`.

pub struct Disc {
    pub data: Vec<u8>,
}

impl Disc {
    pub fn new(data: Vec<u8>) -> Self {
        Disc { data }
    }
}
