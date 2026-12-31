//! A look at the file of the owner before it is accepted. It changes nothing
//! and tells names, places and reasons, never a value.
use super::files::own_slot;
use crate::{MAX_FRAME, dialect};
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// The names in the file, or why the receiver cannot take it.
pub(crate) fn look(
    path: &str,
    service: &str,
    uid: u32,
) -> std::result::Result<BTreeSet<String>, String> {
    let place = Path::new(path);
    let (Some(parent), Some(name)) = (place.parent(), place.file_name()) else {
        return Err(format!("{path} is not a file"));
    };
    let folder = parent.display();
    let directory = fs::openat2(
        fs::CWD,
        parent,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    );
    let directory = File::from(directory.map_err(|error| match error {
        Errno::NOENT => format!("there is no directory {folder}"),
        Errno::LOOP => {
            format!("there is a symbolic link in {folder}: give the path without it (realpath)")
        }
        error => format!("{folder}: {error}"),
    })?);
    let meta = directory
        .metadata()
        .map_err(|error| format!("{folder}: {error}"))?;
    if meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(format!(
            "the directory {folder} has to belong to {service}, and nobody else may write to it. \
             Do not change a directory that others use: make one for this file alone"
        ));
    }
    let file = fs::openat2(
        &directory,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    );
    let file = File::from(file.map_err(|error| match error {
        Errno::NOENT => format!(
            "there is no file {path}. An empty one will do: \
             install -o {service} -m 600 /dev/null {path}"
        ),
        Errno::LOOP => format!("{path} is a symbolic link"),
        Errno::ACCESS => format!("{path} has to belong to {service}, with mode 600"),
        error => format!("{path}: {error}"),
    })?);
    let meta = file
        .metadata()
        .map_err(|error| format!("{path}: {error}"))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(format!("{path} is not a regular file with one name"));
    }
    if meta.uid() != uid || meta.mode() & 0o7777 != 0o600 {
        return Err(format!(
            "{path} has to belong to {service}, with mode 600: \
             chown {service} {path} && chmod 600 {path}"
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FRAME as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{path}: {error}"))?;
    let problems = dialect::problems(&bytes);
    if !problems.is_empty() {
        let mut text = format!("{path} is as it was. These lines are not allowed in it:");
        for problem in problems.iter().take(50) {
            let name = problem.name.as_deref().map(|name| format!(", {name}"));
            text += &format!(
                "\n  line {}{}: {}",
                problem.line,
                name.unwrap_or_default(),
                problem.what
            );
        }
        if problems.len() > 50 {
            text += &format!("\n  and {} more", problems.len() - 50);
        }
        return Err(text);
    }
    let values = dialect::parse(&bytes).map_err(|_| format!("{path} cannot be read"))?;
    Ok(values.into_keys().collect())
}

/// Files that a receiver has left next to `path`. They can hold values.
pub(crate) fn remains(path: &str) -> std::io::Result<Vec<String>> {
    let parent = Path::new(path).parent().unwrap_or(Path::new("/"));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(parent)? {
        let name = entry?.file_name();
        if own_slot(name.as_encoded_bytes()) {
            found.push(parent.join(name).display().to_string());
        }
    }
    Ok(found)
}
