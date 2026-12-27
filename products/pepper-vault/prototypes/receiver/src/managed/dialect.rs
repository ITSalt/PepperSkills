//! Common subset of EnvironmentFile, Docker env-file and dotenv.
use crate::{Error, MAX_FRAME, Result, Values, frame};

// Leave room for the delimiter in Docker's line scanner.
const LINE_LIMIT: usize = 65_535;

fn valid_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@%+=,-".contains(&b))
}

pub(crate) fn validate(values: &Values) -> Result<()> {
    for (name, value) in values {
        if name.len() + 1 + value.len() > LINE_LIMIT || !valid_value(value) {
            return Err(Error::InvalidValue(name.clone()));
        }
    }
    Ok(())
}

pub(super) fn parse(bytes: &[u8]) -> Result<Values> {
    if bytes.len() > MAX_FRAME || (!bytes.is_empty() && !bytes.ends_with(b"\n")) {
        return Err(Error::Invalid);
    }
    let mut values = Values::new();
    for line in std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid)?
        .split_terminator('\n')
    {
        let (name, value) = line.split_once('=').ok_or(Error::Invalid)?;
        if line.len() > LINE_LIMIT
            || values.len() == frame::MAX_NAMES
            || !frame::valid_name(name)
            || !valid_value(value)
            || values.insert(name.into(), value.into()).is_some()
        {
            return Err(Error::Invalid);
        }
    }
    Ok(values)
}

pub(super) fn encode(values: &Values) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for (name, value) in values {
        bytes.extend(name.as_bytes());
        bytes.push(b'=');
        bytes.extend(value.as_bytes());
        bytes.push(b'\n');
    }
    // Also catches line injection which would parse as extra assignments.
    if &parse(&bytes)? != values {
        return Err(Error::Invalid);
    }
    Ok(bytes)
}
