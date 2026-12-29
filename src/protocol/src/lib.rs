//! Worp application protocol and safe v2 transport framing.
//! No native-layout structures are sent on the wire.
#![cfg_attr(not(feature = "std"), no_std)]
use core::mem;
#[cfg(feature = "std")]
use std::io;
#[cfg(not(feature = "std"))]
mod io {
    pub type Error = &'static str;
    pub type Result<T> = core::result::Result<T, Error>;
}
#[cfg(feature = "std")]
mod desktop;
pub mod master;
#[cfg(feature = "std")]
pub use desktop::*;

pub mod cell;
mod constants;
pub mod input;
#[cfg(feature = "std")]
mod links;
#[cfg(feature = "std")]
pub mod worp;
pub use constants::*;
#[cfg(feature = "std")]
pub use links::*;

pub const MAX_PAYLOAD: usize = WIRE_MAX_BYTES as usize;
pub const HEADER_BYTES: usize = 4 * mem::size_of::<u32>();

fn invalid(message: &'static str) -> io::Error {
    #[cfg(feature = "std")]
    {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }
    #[cfg(not(feature = "std"))]
    {
        message
    }
}

/// Borrowed payload reader. Strings remain bytes so Unix paths and environments lose no information.
pub struct Payload<'a> {
    bytes: &'a [u8],
}

impl<'a> Payload<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub fn take(&mut self, length: usize) -> io::Result<&'a [u8]> {
        if length > self.bytes.len() {
            return Err(invalid("truncated wire payload"));
        }
        let (result, remaining) = self.bytes.split_at(length);
        self.bytes = remaining;
        Ok(result)
    }

    pub fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn string(&mut self) -> io::Result<&'a [u8]> {
        let length = self.u32()? as usize;
        self.take(length)
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn finish(self) -> io::Result<()> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(invalid("trailing wire payload"))
        }
    }
}
