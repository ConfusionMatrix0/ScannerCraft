use std::time::Duration;

/// A bidirectional byte pipe to the scanner (USB bulk-out / bulk-in).
///
/// Implementations must deliver exactly the requested number of bytes from
/// [`Transport::read_exact`], looping over short USB transfers as needed.
pub trait Transport {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()>;
    fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()>;
}

impl<T: Transport + ?Sized> Transport for &mut T {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        (**self).write_all(data)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        (**self).read_exact(buf)
    }
}

/// Waiting between polls. Abstracted so tests run instantly and deterministically.
///
/// Time limits in the protocol (60 s warm-up, 120 s start) are enforced by summing the
/// requested sleeps rather than by reading a wall clock.
pub trait Delay {
    fn sleep(&mut self, d: Duration);
}

/// [`Delay`] backed by `std::thread::sleep`.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdDelay;

impl Delay for StdDelay {
    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}
