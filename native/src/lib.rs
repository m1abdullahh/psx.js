//! Native PSX emulator core — a faithful Rust port of the JavaScript reference
//! implementation in `../src/*.js`. The module layout mirrors the JS files so
//! the two can be diffed against each other module-for-module.
//!
//! Porting conventions:
//!   * All machine values are `u32`; signed math uses `as i32` / `as i64`.
//!   * JS `x >>> 0` (coerce to unsigned) is implicit — `u32` is already
//!     unsigned. JS `x | 0` (coerce to signed 32) becomes `as i32`.
//!   * JS `a + b` on 32-bit values that can overflow becomes `wrapping_add`.
//!   * Cross-device access uses explicit `&mut` collaborator arguments rather
//!     than the shared mutable references JS uses freely, to satisfy the borrow
//!     checker while keeping each subsystem in its own module.

pub mod bios;
pub mod bus;
pub mod cdrom;
pub mod cop0;
pub mod cpu;
pub mod demo;
pub mod disc;
pub mod dma;
pub mod exe;
pub mod gpu;
pub mod gte;
pub mod interrupts;
pub mod png;
pub mod psx;
pub mod sio;
pub mod spu;
pub mod timers;
