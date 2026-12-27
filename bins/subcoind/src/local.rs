//! Blocking loopback framing for one LOCAL-RPC connection (fixed 4096-byte buffer + 1-byte probe).
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    time::{Duration, Instant},
};
#[cfg(test)]
use subcoin_rpc::codec::RpcRead;
use subcoin_rpc::codec::{self, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, PrePinError, Reply};

pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
#[derive(Debug)]
pub enum FrameError<E> {
    NonLoopback,
    ReadTimeout,
    WriteTimeout,
    Oversized,
    Malformed,
    InvalidReply,
    Service(E),
    Io(io::Error),
}

#[cfg(test)]
pub fn serve_connection<E, F: FnOnce(RpcRead) -> Result<Vec<u8>, E>>(
    stream: TcpStream,
    handle: F,
) -> Result<(), FrameError<E>> {
    serve_with_timeouts(stream, READ_TIMEOUT, WRITE_TIMEOUT, handle)
}

pub fn serve_request<E, Q, D, F>(
    stream: TcpStream,
    decode: D,
    handle: F,
) -> Result<(), FrameError<E>>
where
    D: FnOnce(&[u8]) -> Result<Q, codec::Malformed>,
    F: FnOnce(Q) -> Result<Vec<u8>, E>,
{
    serve_generic(stream, READ_TIMEOUT, WRITE_TIMEOUT, decode, handle)
}

#[cfg(test)]
fn serve_with_timeouts<E, F: FnOnce(RpcRead) -> Result<Vec<u8>, E>>(
    stream: TcpStream,
    read_timeout: Duration,
    write_timeout: Duration,
    handle: F,
) -> Result<(), FrameError<E>> {
    serve_generic(stream, read_timeout, write_timeout, codec::decode, handle)
}

fn serve_generic<E, Q, D, F>(
    mut s: TcpStream,
    read_timeout: Duration,
    write_timeout: Duration,
    decode: D,
    handle: F,
) -> Result<(), FrameError<E>>
where
    D: FnOnce(&[u8]) -> Result<Q, codec::Malformed>,
    F: FnOnce(Q) -> Result<Vec<u8>, E>,
{
    let res = (|| {
        if !s.peer_addr().map_err(FrameError::Io)?.ip().is_loopback()
            || !s.local_addr().map_err(FrameError::Io)?.ip().is_loopback()
        {
            return Err(FrameError::NonLoopback);
        }
        s.set_nonblocking(false).map_err(FrameError::Io)?;
        let req = match read_frame(&mut s, read_timeout, decode) {
            Ok(r) => r,
            Err(e @ (FrameError::Malformed | FrameError::Oversized)) => {
                if let Ok(b) = codec::encode(&Reply::PrePin(PrePinError::Malformed)) {
                    let _ = write_reply::<E>(&mut s, &b, write_timeout);
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let reply = handle(req).map_err(FrameError::Service)?;
        if reply.is_empty() || reply.len() > MAX_REPLY_BYTES || !reply.ends_with(b"\n") {
            return Err(FrameError::InvalidReply);
        }
        write_reply(&mut s, &reply, write_timeout)
    })();
    let _ = s.shutdown(Shutdown::Both);
    res
}
fn rem(d: Instant) -> Option<Duration> {
    d.checked_duration_since(Instant::now())
        .filter(|x| !x.is_zero())
}
fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn read_frame<E, Q, D>(s: &mut TcpStream, timeout: Duration, decode: D) -> Result<Q, FrameError<E>>
where
    D: FnOnce(&[u8]) -> Result<Q, codec::Malformed>,
{
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or(FrameError::ReadTimeout)?;
    let (mut buf, mut len, mut lf) = ([0u8; MAX_REQUEST_BYTES], 0usize, None);
    loop {
        s.set_read_timeout(Some(rem(deadline).ok_or(FrameError::ReadTimeout)?))
            .map_err(FrameError::Io)?;
        let mut extra = [0u8; 1];
        let dst = if len == MAX_REQUEST_BYTES {
            &mut extra[..]
        } else {
            &mut buf[len..]
        };
        let result = s.read(dst);
        if Instant::now() >= deadline {
            return Err(FrameError::ReadTimeout);
        }
        match result {
            Ok(0) => return decode(&buf[..len]).map_err(|_| FrameError::Malformed),
            Ok(n) => {
                let prev = len;
                len = len.checked_add(n).ok_or(FrameError::Oversized)?;
                if len > MAX_REQUEST_BYTES {
                    return Err(FrameError::Oversized);
                }
                if lf.is_none() {
                    lf = buf[prev..len]
                        .iter()
                        .position(|&b| b == b'\n')
                        .and_then(|i| prev.checked_add(i));
                }
                if lf.is_some_and(|p| p < len.saturating_sub(1)) {
                    return Err(FrameError::Malformed);
                }
                if let Some(p) = lf
                    && p == len.saturating_sub(1)
                {
                    return decode(&buf[..=p]).map_err(|_| FrameError::Malformed);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if is_timeout(&e) => return Err(FrameError::ReadTimeout),
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
}

fn write_reply<E>(s: &mut TcpStream, body: &[u8], timeout: Duration) -> Result<(), FrameError<E>> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or(FrameError::WriteTimeout)?;
    let mut sent = 0usize;
    while sent < body.len() {
        s.set_write_timeout(Some(rem(deadline).ok_or(FrameError::WriteTimeout)?))
            .map_err(FrameError::Io)?;
        let result = s.write(&body[sent..]);
        if Instant::now() >= deadline {
            return Err(FrameError::WriteTimeout);
        }
        match result {
            Ok(0) => return Err(FrameError::Io(io::Error::from(io::ErrorKind::WriteZero))),
            Ok(n) => sent = sent.checked_add(n).ok_or(FrameError::InvalidReply)?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if is_timeout(&e) => return Err(FrameError::WriteTimeout),
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use subcoin_rpc::codec::Method;
    fn run(
        req: &[u8],
        eof: bool,
        r_to: Duration,
        f: impl FnOnce(RpcRead) -> Result<Vec<u8>, ()>,
    ) -> (Result<(), FrameError<()>>, Vec<u8>) {
        let ln = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut c = TcpStream::connect(ln.local_addr().expect("addr")).expect("connect");
        let (s, _) = ln.accept().expect("accept");
        if !req.is_empty() {
            c.write_all(req).expect("write");
        }
        if eof {
            c.shutdown(Shutdown::Write).expect("eof");
        }
        let res = if r_to == READ_TIMEOUT {
            serve_connection(s, f)
        } else {
            serve_with_timeouts(s, r_to, WRITE_TIMEOUT, f)
        };
        let mut out = Vec::new();
        let _ = c.read_to_end(&mut out);
        (res, out)
    }
    #[test]
    fn loopback_framing_vectors() {
        let req = b"{\"id\":\"1\",\"method\":\"get_tip\"}\n";
        let ok = codec::encode(&Reply::PrePin(PrePinError::Busy { id: 1 })).expect("enc");
        assert!(
            matches!(run(req, true, READ_TIMEOUT, |q| { assert_eq!(q, RpcRead { id: 1, method: Method::Tip }); Ok(ok.clone()) }), (Ok(()), o) if o == ok)
        );
        for (inp, eof) in [
            (&b"{\"id\":\"0\",\"method\":\"get_tip\"}\n"[..], true),
            (&b"{\"id\":\"1\",\"method\":\"get_tip\"}\nx"[..], false),
            (&[b'a'; MAX_REQUEST_BYTES][..], true),
        ] {
            assert!(
                matches!(run(inp, eof, READ_TIMEOUT, |_| Err(())), (Err(FrameError::Malformed), o) if o == b"{\"status\":\"malformed\"}\n")
            );
        }
        assert!(
            matches!(run(&[b'a'; MAX_REQUEST_BYTES + 1], false, READ_TIMEOUT, |_| Err(())), (Err(FrameError::Oversized), o) if o == b"{\"status\":\"malformed\"}\n")
        );
        assert!(
            matches!(run(b"{\"id\":\"1\"", false, Duration::from_millis(30), |_| Err(())), (Err(FrameError::ReadTimeout), o) if o.is_empty())
        );
        assert!(
            matches!(run(req, true, READ_TIMEOUT, |_| Ok(vec![b'x'; MAX_REPLY_BYTES + 1])), (Err(FrameError::InvalidReply), o) if o.is_empty())
        );
        assert!(
            matches!(run(req, true, READ_TIMEOUT, |_| Err(())), (Err(FrameError::Service(())), o) if o.is_empty())
        );
    }

    #[test]
    fn newline_terminated_frame_replies_without_half_close() {
        let req = b"{\"id\":\"1\",\"method\":\"get_tip\"}\n";
        let ok = codec::encode(&Reply::PrePin(PrePinError::Busy { id: 1 })).expect("enc");
        // eof=false: write half stays open. A 500ms read timeout proves
        // the reply arrives on the \n, not on EOF.
        assert!(
            matches!(run(req, false, Duration::from_millis(500), |q| { assert_eq!(q, RpcRead { id: 1, method: Method::Tip }); Ok(ok.clone()) }), (Ok(()), o) if o == ok)
        );
    }

    #[test]
    fn two_lines_in_one_write_is_malformed_without_hang() {
        let two = b"{\"id\":\"1\",\"method\":\"get_tip\"}\n{\"id\":\"2\",\"method\":\"get_tip\"}\n";
        assert!(
            matches!(run(two, false, Duration::from_millis(500), |_| Err(())), (Err(FrameError::Malformed), o) if o == b"{\"status\":\"malformed\"}\n")
        );
    }
}
