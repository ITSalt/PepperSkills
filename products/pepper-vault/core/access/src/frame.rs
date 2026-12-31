//! What goes through SSH: a line that says hello, then frames. A frame is a
//! number, a length and the bytes of one call or one answer. An answer has the
//! number of its call. Zero is the sign of life of the application.
use crate::wire::LIMIT;
use std::io::{self, Read, Write};

/// The start of the first line, before the version. The shell of the account may
/// have printed something in front of it.
pub(crate) const HELLO: &str = "pepper-vault relay ";
/// Another one if the command on a server has to be installed again. 3: it knows
/// `api.call` and `deploy.env`.
pub(crate) const VERSION: &str = "3";

/// A name of a method and a line feed go in front of the input.
const LARGEST: usize = LIMIT + 64;

pub(crate) fn write(output: &mut impl Write, number: u32, body: &[u8]) -> io::Result<()> {
    let length = u32::try_from(body.len()).map_err(io::Error::other)?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend(number.to_be_bytes());
    frame.extend(length.to_be_bytes());
    frame.extend(body);
    output.write_all(&frame)?;
    output.flush()
}

pub(crate) fn read(input: &mut impl Read) -> io::Result<(u32, Vec<u8>)> {
    let (mut number, mut length) = ([0; 4], [0; 4]);
    input.read_exact(&mut number)?;
    input.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > LARGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok((u32::from_be_bytes(number), body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_comes_back_and_a_large_one_is_refused_before_it_is_read() {
        let mut bytes = Vec::new();
        write(&mut bytes, 7, b"one").unwrap();
        write(&mut bytes, 0, b"").unwrap();
        let mut input = &bytes[..];
        assert_eq!(read(&mut input).unwrap(), (7, b"one".to_vec()));
        assert_eq!(read(&mut input).unwrap(), (0, vec![]));
        assert!(read(&mut input).is_err());

        let head = |length: usize| [[0; 4], (length as u32).to_be_bytes()].concat();
        let error = |length| read(&mut &head(length)[..]).unwrap_err().kind();
        assert_eq!(error(LARGEST), io::ErrorKind::UnexpectedEof);
        assert_eq!(error(LARGEST + 1), io::ErrorKind::InvalidData);
    }
}
