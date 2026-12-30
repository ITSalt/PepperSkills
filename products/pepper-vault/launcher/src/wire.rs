//! What the command of the owner and the job of the agent say to each other.
//!
//! The owner sends one [`Request`], then the bytes of the project copy if there is one. The
//! job answers with one of the letters below. The connection is open as long as the session.
use std::io::{self, Read, Write};

/// The terminal of the session follows as a descriptor.
pub const TERMINAL: u8 = b'T';
/// The command has ended and nothing of the session runs. Its exit code follows.
pub const ENDED: u8 = b'E';
/// Nothing runs under the account of the agent.
pub const QUIET: u8 = b'Q';
/// It did not work. The reason follows.
pub const FAILED: u8 = b'F';

const LONGEST: usize = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// Empty: only make sure that nothing of the agent runs.
    pub command: Vec<String>,
    /// The name of the copy to work in. Empty: the home directory.
    pub project: String,
    /// The length of the Git bundle to make the copy from. Zero: the copy exists.
    pub bundle: u64,
    pub term: String,
    pub attempt: String,
}

impl Request {
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let bundle = self.bundle.to_string();
        let fields = [&self.project, &bundle, &self.term, &self.attempt]
            .into_iter()
            .chain(&self.command);
        let mut bytes = Vec::new();
        for field in fields {
            bytes.extend((field.len() as u32).to_be_bytes());
            bytes.extend(field.as_bytes());
        }
        to.write_all(&(bytes.len() as u32).to_be_bytes())?;
        to.write_all(&bytes)
    }

    pub fn read(from: &mut impl Read) -> io::Result<Self> {
        let bad = || io::Error::other("a damaged request");
        let mut bytes = vec![0; length(from)?];
        from.read_exact(&mut bytes)?;
        let mut rest = &bytes[..];
        let mut fields = Vec::new();
        while !rest.is_empty() {
            let mut field = vec![0; length(&mut rest)?];
            rest.read_exact(&mut field)?;
            fields.push(String::from_utf8(field).map_err(|_| bad())?);
        }
        let mut fields = fields.into_iter();
        let mut next = || fields.next().ok_or_else(bad);
        Ok(Self {
            project: next()?,
            bundle: next()?.parse().map_err(|_| bad())?,
            term: next()?,
            attempt: next()?,
            command: fields.collect(),
        })
    }
}

fn length(from: &mut impl Read) -> io::Result<usize> {
    let mut size = [0; 4];
    from.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > LONGEST {
        return Err(io::Error::other("a request that is too long"));
    }
    Ok(size)
}

/// A name that is safe as a directory of the agent and as an argument.
pub fn usable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_arrives_as_it_was_sent() {
        let full = Request {
            command: vec!["claude".into(), String::new(), "два слова\n".into()],
            project: "demo".into(),
            bundle: 7,
            term: "xterm".into(),
            attempt: "a-1".into(),
        };
        for request in [full, Request::default()] {
            let mut bytes = Vec::new();
            request.write(&mut bytes).unwrap();
            bytes.extend(b"BUNDLE.");
            let mut rest = &bytes[..];
            assert_eq!(Request::read(&mut rest).unwrap(), request);
            assert_eq!(rest, b"BUNDLE.");
            assert!(Request::read(&mut &bytes[..9]).is_err());
        }
        assert!(Request::read(&mut &[255; 64][..]).is_err());
    }

    #[test]
    fn names_that_lead_elsewhere_are_not_usable() {
        assert!(usable("my-project_2.0"));
        for name in ["", ".", "..", ".git", "-rf", "a/b", "a b", "проект"] {
            assert!(!usable(name), "{name}");
        }
    }
}
