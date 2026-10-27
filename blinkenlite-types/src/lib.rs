#![no_std]

#[cfg(feature = "defmt")]
use defmt::Format;

pub const PIXEL_COUNT: usize = 1032;

#[derive(Debug, Clone)]
#[cfg_attr(feature = "defmt", derive(Format))]
pub struct Frame(pub [rgb::RGB<u8>; PIXEL_COUNT]);

impl Default for Frame {
    fn default() -> Self {
        Self([Default::default(); _])
    }
}
