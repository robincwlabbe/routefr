//! Connections that survive a moment without network memory in the kernel
//! (D30).
//!
//! macOS refuses a write to a socket with `ENOBUFS` when it finds no memory
//! to copy the data into, even for an instant. hyper takes any failed write
//! for the end of the connection, and the answer is cut. A
//! [`PatientStream`] waits and writes again.
//!
//! Writing again is only right if the refused write took nothing. macOS
//! copies a long write in several parts, and when a later part finds no
//! memory, the first ones are already on their way but the call only says
//! `ENOBUFS`: writing the same bytes again would send them twice, in an
//! answer of the right length. So a stream never writes more bytes at a time
//! than the kernel takes whole or not at all. Two rules of its `sosend` give
//! that length: a write starts only if the socket has room for all of it, or
//! for `SO_SNDLOWAT` bytes, and a part is of 64 KB, or of all the room. A
//! write of at most `SO_SNDLOWAT` bytes and 64 KB is thus a single part.
//!
//! Linux reports a lack of memory as a full send buffer, which tokio already
//! waits for: the server only does this on macOS, with `PatientListener`.

use std::future::Future;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep};

#[cfg(target_os = "macos")]
pub use macos::PatientListener;

/// How long to wait before writing again.
const PAUSE: Duration = Duration::from_millis(2);

/// How long the kernel may refuse everything before the connection is given
/// up: by then the machine has a lasting problem.
const PATIENCE: Duration = Duration::from_secs(30);

/// The slices of one write; hyper gathers the headers and the body.
const MAX_SLICES: usize = 16;

/// `ENOBUFS`, which [`io::ErrorKind`] does not tell from other errors.
const ENOBUFS: i32 = if cfg!(target_vendor = "apple") {
    55
} else {
    105
};

/// A stream whose writes wait while the kernel has no memory for them.
#[derive(Debug)]
pub struct PatientStream<S> {
    stream: S,
    /// The most bytes written at once.
    whole_write: usize,
    /// Running after a refused write, until the next try.
    pause: Option<Pin<Box<Sleep>>>,
    /// When the kernel started to refuse every write.
    refused_since: Option<Instant>,
}

impl<S> PatientStream<S> {
    /// Wraps an open stream that takes writes of up to `whole_write` bytes
    /// whole or not at all.
    pub fn new(stream: S, whole_write: usize) -> Self {
        Self {
            stream,
            whole_write,
            pause: None,
            refused_since: None,
        }
    }

    /// Runs `write` until it is not refused for lack of memory.
    fn insist(
        &mut self,
        cx: &mut Context<'_>,
        mut write: impl FnMut(&mut S, &mut Context<'_>) -> Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        loop {
            if let Some(pause) = &mut self.pause {
                ready!(pause.as_mut().poll(cx));
                self.pause = None;
            }
            let result = ready!(write(&mut self.stream, cx));
            match &result {
                Err(e) if e.raw_os_error() == Some(ENOBUFS) => {
                    let since = *self.refused_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= PATIENCE {
                        return Poll::Ready(result);
                    }
                    self.pause = Some(Box::pin(sleep(PAUSE)));
                }
                _ => {
                    self.refused_since = None;
                    return Poll::Ready(result);
                }
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PatientStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let buf = &buf[..buf.len().min(self.whole_write)];
        self.get_mut()
            .insist(cx, |s, cx| Pin::new(s).poll_write(cx, buf))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let mut head = [IoSlice::new(&[]); MAX_SLICES];
        let (mut n, mut room) = (0, self.whole_write);
        for buf in bufs.iter().filter(|b| !b.is_empty()) {
            if n == MAX_SLICES || room == 0 {
                break;
            }
            let len = buf.len().min(room);
            head[n] = IoSlice::new(&buf[..len]);
            n += 1;
            room -= len;
        }
        self.get_mut()
            .insist(cx, |s, cx| Pin::new(s).poll_write_vectored(cx, &head[..n]))
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PatientStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_int, c_void};
    use std::io;
    use std::net::SocketAddr;
    use std::os::fd::AsRawFd;

    use axum::serve::Listener;
    use tokio::net::{TcpListener, TcpStream};

    use super::PatientStream;

    /// The parts `sosend` cuts a write into.
    const PART: c_int = 65_536;

    /// The `SO_SNDLOWAT` of a new socket.
    const DEFAULT_LOW_WATER: c_int = 2048;

    /// Accepts connections as [`PatientStream`]s.
    #[derive(Debug)]
    pub struct PatientListener(pub TcpListener);

    impl Listener for PatientListener {
        type Io = PatientStream<TcpStream>;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            let (stream, addr) = Listener::accept(&mut self.0).await;
            let whole = raise_low_water(&stream).unwrap_or(DEFAULT_LOW_WATER);
            let whole = usize::try_from(whole.clamp(1, PART)).expect("a positive length");
            (PatientStream::new(stream, whole), addr)
        }

        fn local_addr(&self) -> io::Result<Self::Addr> {
            self.0.local_addr()
        }
    }

    /// Asks for an `SO_SNDLOWAT` of one part, and returns the one set: the
    /// kernel lowers it to the size of the send buffer.
    #[expect(unsafe_code, reason = "no safe wrapper sets SO_SNDLOWAT")]
    fn raise_low_water(stream: &TcpStream) -> io::Result<c_int> {
        let fd = stream.as_raw_fd();
        let mut value = PART;
        let mut len = size_of::<c_int>() as libc::socklen_t;
        // SAFETY: `fd` is open as long as `stream` is borrowed, and the
        // kernel reads `len` bytes of `value`, which it does not keep.
        let set = unsafe {
            let value = (&raw const value).cast::<c_void>();
            libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_SNDLOWAT, value, len)
        };
        if set != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: same descriptor; the kernel writes at most `len` bytes to
        // `value`, and how many to `len`, both borrowed for the call only.
        let get = unsafe {
            let value = (&raw mut value).cast::<c_void>();
            libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_SNDLOWAT, value, &raw mut len)
        };
        if get != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(value)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn accepted_connections_take_long_writes_whole() {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mut listener = PatientListener(listener);
            let (client, (stream, _)) = tokio::join!(TcpStream::connect(addr), listener.accept());
            client.unwrap();
            assert_eq!(stream.whole_write, 65_536);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    /// A socket of a kernel short of memory: like macOS, it takes a write in
    /// parts, refuses some of them, and does not say how many it took before.
    struct ShortOfMemory {
        taken: Vec<u8>,
        /// Its `SO_SNDLOWAT`.
        low_water: usize,
        /// Room left in the send buffer.
        room: usize,
        /// Parts offered so far.
        parts: usize,
        /// Whether to refuse this part.
        refuse: fn(usize) -> bool,
        error: i32,
    }

    impl ShortOfMemory {
        /// The size of a send buffer.
        const ROOM: usize = 10_000;

        fn new(low_water: usize, refuse: fn(usize) -> bool) -> Self {
            Self {
                taken: Vec::new(),
                low_water,
                room: Self::ROOM,
                parts: 0,
                refuse,
                error: ENOBUFS,
            }
        }
    }

    impl AsyncWrite for ShortOfMemory {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            // Neither room for all of it, nor for SO_SNDLOWAT bytes.
            if self.room < buf.len().min(self.low_water) {
                self.room = Self::ROOM;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let mut n = 0;
            while n < buf.len() {
                self.parts += 1;
                if (self.refuse)(self.parts) {
                    return Poll::Ready(Err(io::Error::from_raw_os_error(self.error)));
                }
                let part = (buf.len() - n).min(self.room);
                self.taken.extend_from_slice(&buf[n..n + part]);
                n += part;
                // Once the buffer is full, the reader empties it.
                self.room -= part;
                if self.room == 0 {
                    self.room = Self::ROOM;
                }
            }
            Poll::Ready(Ok(n))
        }

        fn poll_write_vectored(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            bufs: &[IoSlice<'_>],
        ) -> Poll<io::Result<usize>> {
            let all: Vec<u8> = bufs.iter().flat_map(|b| b.iter().copied()).collect();
            self.poll_write(cx, &all)
        }

        fn is_write_vectored(&self) -> bool {
            true
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// Bytes that differ from their neighbours, so that a repeated or a lost
    /// part shows.
    fn body(len: usize) -> Vec<u8> {
        let word = |i: usize| (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes();
        (0..len.div_ceil(8)).flat_map(word).take(len).collect()
    }

    async fn write_all_vectored(
        stream: &mut (impl AsyncWrite + Unpin),
        mut slices: &mut [IoSlice<'_>],
    ) -> io::Result<()> {
        while !slices.is_empty() {
            let n = stream.write_vectored(slices).await?;
            assert!(n > 0);
            IoSlice::advance_slices(&mut slices, n);
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn refused_writes_are_written_again_once() {
        for refuse in [
            (|_| false) as fn(usize) -> bool,
            |k| k % 2 == 1,
            |k| k % 7 == 3,
            |k| (10..500).contains(&k),
        ] {
            let sent = body(200_003);
            let mut stream = PatientStream::new(ShortOfMemory::new(3000, refuse), 3000);
            stream.write_all(&sent).await.unwrap();
            assert!(stream.stream.taken == sent);

            let mut stream = PatientStream::new(ShortOfMemory::new(3000, refuse), 3000);
            let (headers, rest) = sent.split_at(150);
            let mut slices = [headers, &[], &rest[..5], &rest[5..]].map(IoSlice::new);
            write_all_vectored(&mut stream, &mut slices).await.unwrap();
            assert!(stream.stream.taken == sent);
        }
    }

    /// Why writes are kept short: the same waiting, without the limit, sends
    /// some bytes twice.
    #[tokio::test]
    async fn a_long_refused_write_may_have_taken_bytes() {
        let sent = body(50_000);
        let mut kernel = ShortOfMemory::new(3000, |k| k == 3);
        let e = kernel.write(&sent).await.unwrap_err();
        assert_eq!(e.raw_os_error(), Some(ENOBUFS));
        assert_eq!(kernel.taken.len(), 2 * ShortOfMemory::ROOM);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lasting_refusal_ends_the_connection() {
        let start = Instant::now();
        let mut stream = PatientStream::new(ShortOfMemory::new(3000, |_| true), 3000);
        let e = stream.write_all(&body(10)).await.unwrap_err();
        assert_eq!(e.raw_os_error(), Some(ENOBUFS));
        let waited = start.elapsed();
        assert!(waited >= PATIENCE && waited < PATIENCE + Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn other_errors_are_not_retried() {
        let mut kernel = ShortOfMemory::new(3000, |_| true);
        kernel.error = 32; // EPIPE
        let mut stream = PatientStream::new(kernel, 3000);
        let e = stream.write_all(&body(10)).await.unwrap_err();
        assert_eq!(e.raw_os_error(), Some(32));
        assert_eq!(stream.stream.parts, 1);
    }
}
