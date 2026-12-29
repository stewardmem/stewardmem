use std::net::TcpStream;
use std::sync::atomic::{AtomicU16, Ordering};

static NEXT: AtomicU16 = AtomicU16::new(0);

/// A port for a kernel that a test starts. Binding port 0 to find one loses it
/// now and then: the listener can leak into a kernel that another test starts
/// at that moment, and that kernel then keeps the port. So this one asks by
/// connecting. It looks below the range the system hands out by itself, and
/// each test program has its own part of that.
pub fn own_port() -> u16 {
    let part = (std::process::id() % 312) as u16 * 32;
    loop {
        let port = 20_000 + (part + NEXT.fetch_add(1, Ordering::Relaxed)) % 10_000;
        if TcpStream::connect(("127.0.0.1", port)).is_err() {
            return port;
        }
    }
}
