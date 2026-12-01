//! Length-prefixed framing (docs/reference/protocol.md section 2).

use std::fmt;
use std::io::{self, Read, Write};

use crate::sexp::{ParseError, Sexp};

/// Maximum payload size in bytes.
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum FrameError {
    /// The peer closed the connection cleanly between frames.
    Closed,
    Io(io::Error),
    TooLarge(usize),
    InvalidUtf8,
    Syntax(ParseError),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Closed => f.write_str("connection closed"),
            FrameError::Io(e) => write!(f, "i/o error: {e}"),
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes exceeds {MAX_FRAME_LEN}"),
            FrameError::InvalidUtf8 => f.write_str("frame payload is not UTF-8"),
            FrameError::Syntax(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        FrameError::Io(e)
    }
}

/// Write one frame holding `datum` and flush.
pub fn write_frame<W: Write>(writer: &mut W, datum: &Sexp) -> Result<(), FrameError> {
    let payload = datum.to_string();
    if payload.len() > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(payload.len()));
    }
    let len = u32::try_from(payload.len()).map_err(|_| FrameError::TooLarge(payload.len()))?;
    // One write call per frame so frames from different threads cannot interleave mid-frame
    // when the caller serialises access to the writer.
    let mut bytes = Vec::with_capacity(4 + payload.len());
    bytes.extend_from_slice(&len.to_be_bytes());
    bytes.extend_from_slice(payload.as_bytes());
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

/// Read one frame. Returns [`FrameError::Closed`] on EOF at a frame boundary.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Sexp, FrameError> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < header.len() {
        match reader.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Err(FrameError::Closed),
            Ok(0) => return Err(FrameError::Io(io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let text = String::from_utf8(payload).map_err(|_| FrameError::InvalidUtf8)?;
    Sexp::parse(&text).map_err(FrameError::Syntax)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrips_several_frames() {
        let data = [
            Sexp::parse("(ready)").unwrap(),
            Sexp::str("λ"),
            Sexp::Int(-1),
        ];
        let mut wire = Vec::new();
        for datum in &data {
            write_frame(&mut wire, datum).unwrap();
        }
        let mut reader = Cursor::new(wire);
        for datum in &data {
            assert_eq!(&read_frame(&mut reader).unwrap(), datum);
        }
        assert!(matches!(read_frame(&mut reader), Err(FrameError::Closed)));
    }

    #[test]
    fn header_is_big_endian_byte_length() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Sexp::str("λ")).unwrap();
        // "λ" is two bytes in UTF-8, plus the two quotes.
        assert_eq!(&wire[..4], &[0, 0, 0, 4]);
        assert_eq!(&wire[4..], "\"λ\"".as_bytes());
    }

    #[test]
    fn truncated_frames_are_io_errors() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Sexp::str("hello")).unwrap();
        for cut in [2, 6] {
            let mut reader = Cursor::new(wire[..cut].to_vec());
            assert!(
                matches!(read_frame(&mut reader), Err(FrameError::Io(_))),
                "cut at {cut}"
            );
        }
    }

    // spec: lisp/runtime#R68
    #[test]
    fn oversized_length_is_rejected_without_allocating() {
        let mut reader = Cursor::new(u32::MAX.to_be_bytes().to_vec());
        assert!(matches!(
            read_frame(&mut reader),
            Err(FrameError::TooLarge(_))
        ));
    }

    #[test]
    fn bad_payloads_are_rejected() {
        let mut reader = Cursor::new(vec![0, 0, 0, 2, 0xff, 0xfe]);
        assert!(matches!(
            read_frame(&mut reader),
            Err(FrameError::InvalidUtf8)
        ));
        let mut reader = Cursor::new(vec![0, 0, 0, 1, b'(']);
        assert!(matches!(
            read_frame(&mut reader),
            Err(FrameError::Syntax(_))
        ));
    }
}
