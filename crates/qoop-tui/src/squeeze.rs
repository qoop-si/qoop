//! The bytes a remote's daemon sends, made small by `qoop relay --deflate`.
//!
//! ssh no longer does it: OpenSSH 10.6 turned the dictionary part of its compression off, and
//! distributions carried that back to older releases (CVE-2026-106582), because one dictionary
//! was shared by every channel of a connection. What is left of it shrinks lists and screens
//! about one and a half times, where one deflate stream shrinks them twenty times and more.
//! Here the stream is one relay's own: what one daemon says to its owner, and no other channel
//! of the ssh connection, is in its dictionary.
//!
//! Only the way down, which is nearly all of the traffic. The relay says so with four bytes no
//! frame can start with, so a qoop there from before this, which ignores the word and sends
//! plain frames, is read as it always was.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use tokio::io::{AsyncBufRead, AsyncRead, ReadBuf};

/// The word after `relay` that asks for it.
pub const DEFLATE: &str = "--deflate";

/// What a compressed stream starts with. As the length a frame starts with it is far over
/// `MAX_FRAME`, so no plain stream starts with it.
pub const MAGIC: [u8; 4] = *b"QZ1\n";

/// The relay's side: one deflate stream over everything the daemon says.
pub struct Squeeze(Compress);

impl Default for Squeeze {
    fn default() -> Self {
        Self(Compress::new(Compression::default(), false))
    }
}

impl Squeeze {
    /// `data`, whole and readable on its own arrival: flushed, so nothing waits for the next.
    pub fn push(&mut self, mut data: &[u8], out: &mut Vec<u8>) -> io::Result<()> {
        loop {
            out.reserve(data.len() / 2 + 256);
            let before = self.0.total_in();
            self.0
                .compress_vec(data, out, FlushCompress::Sync)
                .map_err(io::Error::other)?;
            data = &data[(self.0.total_in() - before) as usize..];
            // Room left over is the flush done; none left may be more to come.
            if data.is_empty() && out.len() < out.capacity() {
                return Ok(());
            }
        }
    }
}

enum Mode {
    /// The first bytes, until they say which kind of stream this is.
    Asking(Vec<u8>),
    /// Frames as they are, after what was read while asking.
    Plain(Vec<u8>),
    /// A deflate stream, and whether its last read filled the reader's buffer: then more of
    /// it may be waiting inside, which no new byte would announce.
    Deflate(Box<Decompress>, bool),
}

/// The link's side: frames as the daemon said them, whichever way the relay sent them.
pub struct Unsqueeze<R> {
    from: R,
    mode: Mode,
}

impl<R> Unsqueeze<R> {
    pub fn new(from: R) -> Self {
        Self {
            from,
            mode: Mode::Asking(Vec::new()),
        }
    }
}

impl<R: AsyncBufRead + Unpin> AsyncRead for Unsqueeze<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            match &mut this.mode {
                Mode::Asking(head) => {
                    let had = ready!(Pin::new(&mut this.from).poll_fill_buf(cx))?;
                    let take = had.len().min(MAGIC.len() - head.len());
                    head.extend_from_slice(&had[..take]);
                    Pin::new(&mut this.from).consume(take);
                    // A stream that ends this early is passed on as it is.
                    if head[..] == MAGIC {
                        this.mode = Mode::Deflate(Box::new(Decompress::new(false)), false);
                    } else if take == 0 || !MAGIC.starts_with(head) {
                        this.mode = Mode::Plain(std::mem::take(head));
                    }
                }
                Mode::Plain(head) if !head.is_empty() => {
                    let n = head.len().min(buf.remaining());
                    buf.put_slice(&head[..n]);
                    head.drain(..n);
                    return Poll::Ready(Ok(()));
                }
                Mode::Plain(_) => return Pin::new(&mut this.from).poll_read(cx, buf),
                Mode::Deflate(stream, more) => {
                    let (input, ended): (&[u8], bool) = if *more {
                        (&[], false)
                    } else {
                        let had = ready!(Pin::new(&mut this.from).poll_fill_buf(cx))?;
                        (had, had.is_empty())
                    };
                    if ended {
                        return Poll::Ready(Ok(()));
                    }
                    let (was_in, was_out) = (stream.total_in(), stream.total_out());
                    let room = buf.initialize_unfilled();
                    let size = room.len();
                    let status = stream
                        .decompress(input, room, FlushDecompress::None)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    let used = (stream.total_in() - was_in) as usize;
                    let made = (stream.total_out() - was_out) as usize;
                    let stuck = !input.is_empty() && used == 0 && made == 0;
                    *more = made == size;
                    Pin::new(&mut this.from).consume(used);
                    buf.advance(made);
                    // The relay never ends its stream, it only stops.
                    if stuck || status == Status::StreamEnd {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "the relay's compressed stream broke",
                        )));
                    }
                    if made > 0 {
                        return Poll::Ready(Ok(()));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

    /// A list as a daemon answers it, about the size of a machine with four agents.
    fn list(n: usize) -> Vec<u8> {
        let rows: Vec<String> = (0..4)
            .map(|i| {
                let session = format!("{:032x}", (i as u128 + 7) * 0x9e37_79b9_7f4a_7c15_f39c);
                format!(
                    r#"{{"terminal":{i},"workspace":2,"program":"claude","state":"idle","agent_session":"{session}","cwd":"/home/work/repo-{i}","manifest":"claude","readiness":"ready"}}"#
                )
            })
            .collect();
        format!(
            r#"{{"op":"Agents","id":"index-{n}","agents":[{}]}}"#,
            rows.join(",")
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn every_push_arrives_whole_before_the_next_is_sent() {
        let (mut far, near) = tokio::io::duplex(1 << 20);
        let mut near = Unsqueeze::new(BufReader::new(near));
        let mut squeeze = Squeeze::default();
        far.write_all(&MAGIC).await.unwrap();
        // Far more than one read's worth, one byte, and lists.
        let big: Vec<u8> = (0..300_000u32).flat_map(|n| n.to_le_bytes()).collect();
        for said in [list(1), b"x".to_vec(), big, vec![0; 200_000], list(2)] {
            let mut out = Vec::new();
            squeeze.push(&said, &mut out).unwrap();
            let sent = tokio::spawn(async move {
                far.write_all(&out).await.unwrap();
                far
            });
            let mut got = vec![0; said.len()];
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                near.read_exact(&mut got),
            )
            .await
            .expect("nothing is held back for the next push")
            .unwrap();
            assert!(got == said, "{} bytes came back changed", said.len());
            far = sent.await.unwrap();
        }
        drop(far);
        assert_eq!(near.read(&mut [0; 8]).await.unwrap(), 0, "and then it ends");
    }

    #[test]
    fn the_same_list_again_costs_almost_nothing() {
        let mut squeeze = Squeeze::default();
        let mut first = Vec::new();
        squeeze.push(&list(1), &mut first).unwrap();
        let mut second = Vec::new();
        squeeze.push(&list(2), &mut second).unwrap();
        assert!(
            second.len() * 10 < list(2).len(),
            "{} bytes for a list of {}",
            second.len(),
            list(2).len()
        );
    }

    /// A relay from before the word sends frames: they are read as they come, the first four
    /// bytes included, however they are cut up.
    #[tokio::test]
    async fn plain_frames_are_read_as_they_are() {
        assert!(u32::from_le_bytes(MAGIC) as usize > qoop_proto::frame::MAX_FRAME);
        for said in [
            &b"\x20\x00\x00\x00rest"[..],
            b"Q",
            b"QZ",
            b"QZ1x and more",
            b"",
        ] {
            let (mut far, near) = tokio::io::duplex(64);
            let mut near = Unsqueeze::new(BufReader::new(near));
            let whole = said.to_vec();
            tokio::spawn(async move {
                for byte in whole {
                    far.write_all(&[byte]).await.unwrap();
                    tokio::task::yield_now().await;
                }
            });
            let mut got = Vec::new();
            near.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, said);
        }
    }

    #[tokio::test]
    async fn a_broken_stream_is_an_error_not_silence() {
        let mut said = MAGIC.to_vec();
        said.extend_from_slice(&[0xff; 64]);
        let mut near = Unsqueeze::new(&said[..]);
        let error = near.read_to_end(&mut Vec::new()).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
