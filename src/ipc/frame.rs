//! Putting messages on a stream and getting them off again.
//!
//! A Unix socket is a stream of bytes with no idea where one message ends, so
//! every message carries its own two lengths: a JSON header, and a body for
//! bulk. Pictures go through here, which is the whole reason for the second
//! length — base64 in the header would have been simpler to write and a third
//! more to carry, on the one path that exists to move photographs.
//!
//! ```text
//! [u32 head length][u32 body length][head][body]
//! ```
//!
//! Big-endian, because a wire format that depended on which machine wrote it
//! would be a bug waiting for somebody's first ARM box.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::protocol::Parts;

/// The most a single message may be.
///
/// Sized by what actually travels: the largest thing anybody may send, which is
/// a 64 MB video or a 64 MB file handed to somebody, plus room for the header.
/// It was exactly 64 MB once, which meant a video at exactly its limit could
/// not cross — the header counts too. A peer that claims more than this is
/// refused before anything is allocated — otherwise a corrupt or hostile
/// length field would be an instruction to reserve four gigabytes.
pub const MAX_FRAME: u32 = 80 * 1024 * 1024;

/// The most a header may be. Headers describe; they do not carry.
pub const MAX_HEAD: u32 = 1024 * 1024;

/// Whether a message is small enough to be written at all.
///
/// Asked before writing by the two ends, so that one message too large to
/// cross is dropped on its own. It used to be written, refused, and taken for
/// a broken connection — which stopped everything after it crossing, for
/// everybody, until the server was restarted.
pub fn fits(parts: &Parts) -> bool {
    let head = parts.head.len() as u64;
    let body = parts.body.len() as u64;
    head <= u64::from(MAX_HEAD) && head + body <= u64::from(MAX_FRAME)
}

/// Write one message.
pub async fn write<W: AsyncWrite + Unpin>(stream: &mut W, parts: &Parts) -> io::Result<()> {
    let head = u32::try_from(parts.head.len()).map_err(|_| too_big("header"))?;
    let body = u32::try_from(parts.body.len()).map_err(|_| too_big("body"))?;
    if head > MAX_HEAD || head.saturating_add(body) > MAX_FRAME {
        return Err(too_big("message"));
    }
    // One write per part rather than one buffer built from both: the body may
    // be megabytes, and copying it to prepend eight bytes would double the
    // cost of every picture.
    stream.write_all(&head.to_be_bytes()).await?;
    stream.write_all(&body.to_be_bytes()).await?;
    stream.write_all(&parts.head).await?;
    stream.write_all(&parts.body).await?;
    stream.flush().await
}

/// Read one message.
///
/// `Ok(None)` means the far end closed cleanly between messages, which is how
/// a world says it has finished rather than an error anyone should report. A
/// peer that dies *inside* a message is a real error and says so, because the
/// difference matters during a restart: one is the handover working, and the
/// other is the world having crashed.
pub async fn read<R: AsyncRead + Unpin>(stream: &mut R) -> io::Result<Option<Parts>> {
    let mut lengths = [0u8; 8];
    match stream.read_exact(&mut lengths).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let head_len = u32::from_be_bytes([lengths[0], lengths[1], lengths[2], lengths[3]]);
    let body_len = u32::from_be_bytes([lengths[4], lengths[5], lengths[6], lengths[7]]);

    // Checked before either buffer is reserved, so a bad length is refused
    // rather than acted on.
    if head_len > MAX_HEAD || head_len.saturating_add(body_len) > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a message claiming {head_len} + {body_len} bytes is beyond {MAX_FRAME}"),
        ));
    }

    let mut head = vec![0u8; head_len as usize];
    stream.read_exact(&mut head).await?;
    let mut body = vec![0u8; body_len as usize];
    stream.read_exact(&mut body).await?;
    Ok(Some(Parts { head, body }))
}

fn too_big(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("that {what} is larger than the {MAX_FRAME}-byte limit"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(head: &[u8], body: &[u8]) -> Parts {
        Parts {
            head: head.to_vec(),
            body: body.to_vec(),
        }
    }

    async fn round_trip(original: Parts) -> Parts {
        let mut buffer = Vec::new();
        write(&mut buffer, &original).await.expect("writes");
        let mut reader = buffer.as_slice();
        read(&mut reader).await.expect("reads").expect("a message")
    }

    #[tokio::test]
    async fn a_message_comes_back_as_it_went() {
        let original = parts(br#"{"to_gate":"close"}"#, b"");
        assert_eq!(round_trip(original.clone()).await, original);
    }

    #[tokio::test]
    async fn a_body_of_any_bytes_survives() {
        // Not text. This is where JPEGs travel, so every byte value has to
        // come back exactly, nulls and high bits included.
        let body: Vec<u8> = (0..=255u8).collect();
        let original = parts(b"{}", &body);
        assert_eq!(round_trip(original.clone()).await, original);
    }

    #[tokio::test]
    async fn messages_do_not_run_into_one_another() {
        // The reason for the lengths at all: two messages written back to back
        // must come back as two, not as one long one.
        let mut buffer = Vec::new();
        write(&mut buffer, &parts(b"first", b"one")).await.unwrap();
        write(&mut buffer, &parts(b"second", b"")).await.unwrap();
        write(&mut buffer, &parts(b"third", b"three")).await.unwrap();

        let mut reader = buffer.as_slice();
        assert_eq!(read(&mut reader).await.unwrap().unwrap(), parts(b"first", b"one"));
        assert_eq!(read(&mut reader).await.unwrap().unwrap(), parts(b"second", b""));
        assert_eq!(read(&mut reader).await.unwrap().unwrap(), parts(b"third", b"three"));
        assert!(read(&mut reader).await.unwrap().is_none(), "invented a fourth");
    }

    #[tokio::test]
    async fn a_clean_close_between_messages_is_not_an_error() {
        // How the world says it has finished. Reporting this as a failure
        // would make every ordinary restart look like a crash in the log.
        let mut empty: &[u8] = b"";
        assert!(read(&mut empty).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_peer_that_dies_inside_a_message_is_an_error() {
        // And the difference from the case above is the whole point: one is
        // the handover working, the other is the world having crashed halfway
        // through a sentence. The gate does different things about each.
        let mut buffer = Vec::new();
        write(&mut buffer, &parts(b"a whole message", b"with a body"))
            .await
            .unwrap();
        buffer.truncate(buffer.len() - 4);

        let mut reader = buffer.as_slice();
        let cut_short = read(&mut reader).await;
        assert!(cut_short.is_err(), "a truncated message was accepted");
    }

    #[tokio::test]
    async fn a_length_nobody_could_mean_is_refused_before_anything_is_reserved() {
        // A corrupt or hostile length field is an instruction to allocate, so
        // it is checked rather than trusted. Without this, eight bytes on the
        // wire could ask for four gigabytes of memory.
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&16u32.to_be_bytes());
        buffer.extend_from_slice(&u32::MAX.to_be_bytes());

        let mut reader = buffer.as_slice();
        let refused = read(&mut reader).await.expect_err("a huge length was accepted");
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
        assert!(refused.to_string().contains("beyond"), "{refused}");
    }

    #[tokio::test]
    async fn a_header_may_not_be_used_to_carry_bulk() {
        // Headers describe and bodies carry. A megabyte of header is either a
        // mistake or somebody routing around the split on purpose.
        let huge = vec![b'x'; MAX_HEAD as usize + 1];
        let mut buffer = Vec::new();
        let refused = write(&mut buffer, &parts(&huge, b""))
            .await
            .expect_err("an oversized header was written");
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn an_empty_message_is_still_a_message() {
        // Not confused with a closed socket: zero-length is a frame that says
        // nothing, and end-of-stream is no frame at all.
        let mut buffer = Vec::new();
        write(&mut buffer, &parts(b"", b"")).await.unwrap();
        let mut reader = buffer.as_slice();
        assert_eq!(read(&mut reader).await.unwrap(), Some(parts(b"", b"")));
        assert_eq!(read(&mut reader).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_lengths_are_written_the_same_way_on_every_machine() {
        // Big-endian, spelled out: a format that depended on the machine that
        // wrote it would be a bug waiting for somebody's first ARM box.
        let mut buffer = Vec::new();
        write(&mut buffer, &parts(b"abc", b"de")).await.unwrap();
        assert_eq!(&buffer[..8], &[0, 0, 0, 3, 0, 0, 0, 2]);
    }
}
