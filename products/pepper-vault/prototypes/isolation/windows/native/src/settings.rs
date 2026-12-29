//! The settings that the installer writes. In a protected stand only administrators change them.
use std::collections::BTreeMap;
use std::path::PathBuf;

/// What a token says about the program that holds it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Caller {
    pub user: String,
    /// The SID of the logon session. Two sign-ins of one account differ in it.
    pub logon: String,
    pub restricted: bool,
    pub integrity: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Settings {
    /// False only in the open stand, which shows that the attacks work.
    pub checks: bool,
    /// Leave the refusal to the check of the token, without help from the access list.
    pub wide: bool,
    pub owner: String,
    pub agent: String,
    pub service: String,
    pub channel: String,
    /// The lowest integrity level that may approve.
    pub floor: u32,
}

/// The logon sessions that may talk to the service at present.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Sessions {
    pub owner: String,
    pub agent: String,
}

fn values<'a>(text: &'a str, keys: &[&str]) -> Option<BTreeMap<&'a str, &'a str>> {
    let mut found = BTreeMap::new();
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        if value.is_empty() || found.insert(key, value).is_some() {
            return None;
        }
    }
    (found.len() == keys.len() && keys.iter().all(|key| found.contains_key(key))).then_some(found)
}

fn flag(text: &str) -> Option<bool> {
    match text {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

impl Settings {
    /// Anything missing, unknown or malformed is an error. There is no default.
    pub fn parse(text: &str) -> Option<Settings> {
        let keys = [
            "checks", "wide", "owner", "agent", "service", "channel", "floor",
        ];
        let found = values(text, &keys)?;
        let sid = |key| {
            Some(found[key])
                .filter(|text| text.starts_with("S-1-"))
                .map(String::from)
        };
        Some(Settings {
            checks: flag(found["checks"])?,
            wide: flag(found["wide"])?,
            owner: sid("owner")?,
            agent: sid("agent")?,
            service: sid("service")?,
            channel: found["channel"].into(),
            floor: found["floor"].parse().ok()?,
        })
    }

    pub fn load() -> Settings {
        read("settings.txt")
            .as_deref()
            .and_then(Settings::parse)
            .unwrap_or_else(|| {
                eprintln!("no valid stand settings");
                std::process::exit(2)
            })
    }

    /// The reason to refuse this caller, or None. No PID takes part in it.
    pub fn refusal(
        &self,
        approval: bool,
        caller: Option<&Caller>,
        sessions: Option<&Sessions>,
    ) -> Option<&'static str> {
        if !self.checks {
            return None;
        }
        let Some(caller) = caller else {
            return Some("refused: anonymous");
        };
        let Some(sessions) = sessions else {
            return Some("refused: no sessions");
        };
        let (user, session) = if approval {
            (&self.owner, &sessions.owner)
        } else {
            (&self.agent, &sessions.agent)
        };
        if caller.user != *user {
            Some("refused: user")
        } else if caller.logon != *session {
            Some("refused: session")
        } else if approval && caller.restricted {
            Some("refused: restricted")
        } else if approval && caller.integrity < self.floor {
            Some("refused: integrity")
        } else {
            None
        }
    }
}

impl Sessions {
    pub fn parse(text: &str) -> Option<Sessions> {
        let found = values(text, &["owner", "agent"])?;
        Some(Sessions {
            owner: found["owner"].into(),
            agent: found["agent"].into(),
        })
    }

    /// Read again for every message, because the installer admits new sessions while we run.
    pub fn load() -> Option<Sessions> {
        read("sessions.txt").as_deref().and_then(Sessions::parse)
    }
}

/// The files that Windows opens for itself, and nobody else can. `volume` is the root of a volume
/// without the last backslash. Paging files can be on another one than Windows itself, and so
/// can the log of a crash dump, which Windows keeps where the dump would go: a hosted runner
/// had it on its second volume, and the search of a whole run stopped at it.
pub fn is_kept_open(volume: &str, name: &str, system_drive: &str) -> bool {
    let is = |known: &str| name.eq_ignore_ascii_case(known);
    is("pagefile.sys")
        || is("swapfile.sys")
        || is("DumpStack.log.tmp")
        || volume.eq_ignore_ascii_case(system_drive) && is("hiberfil.sys")
}

/// The directory of the stand. The programs are in `bin` below it.
pub fn root() -> PathBuf {
    let own = std::env::current_exe().unwrap_or_default();
    own.parent()
        .and_then(|bin| bin.parent())
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn read(name: &str) -> Option<String> {
    std::fs::read_to_string(root().join(name)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "checks=1\nwide=0\nowner=S-1-5-21-1\nagent=S-1-5-21-2\n\
                        service=S-1-5-80-3\nchannel=pvb-x\nfloor=12288\n";

    fn sessions() -> Sessions {
        Sessions {
            owner: "S-1-5-5-0-1".into(),
            agent: "S-1-5-5-0-2".into(),
        }
    }

    fn owner() -> Caller {
        Caller {
            user: "S-1-5-21-1".into(),
            logon: "S-1-5-5-0-1".into(),
            restricted: false,
            integrity: 12288,
        }
    }

    #[test]
    fn settings_are_complete_or_nothing() {
        let settings = Settings::parse(TEXT).unwrap();
        assert!(settings.checks && !settings.wide && settings.floor == 12288);
        for (old, new) in [
            ("checks=1\n", ""),
            ("checks=1", "checks=yes"),
            ("wide=0", "wide=0\nmore=1"),
            ("wide=0", "wide=0\nwide=0"),
            ("owner=S-1-5-21-1", "owner=somebody"),
            ("floor=12288", "floor="),
            ("channel=pvb-x", "channel"),
        ] {
            assert_eq!(Settings::parse(&TEXT.replace(old, new)), None, "{new}");
        }
        assert_eq!(Sessions::parse("owner=a\n"), None);
        assert_eq!(Sessions::parse("owner=a\nagent=b\n").unwrap().agent, "b");
    }

    #[test]
    fn every_property_of_the_token_counts() {
        let settings = Settings::parse(TEXT).unwrap();
        let check =
            |approval, caller: Caller| settings.refusal(approval, Some(&caller), Some(&sessions()));
        assert_eq!(check(true, owner()), None);
        assert_eq!(check(false, owner()), Some("refused: user"));
        let agent = Caller {
            user: "S-1-5-21-2".into(),
            logon: "S-1-5-5-0-2".into(),
            integrity: 0,
            ..owner()
        };
        assert_eq!(check(false, agent.clone()), None);
        assert_eq!(check(true, agent.clone()), Some("refused: user"));
        let other = Caller {
            logon: "S-1-5-5-0-9".into(),
            ..agent
        };
        assert_eq!(check(false, other), Some("refused: session"));
        let other = Caller {
            logon: "S-1-5-5-0-9".into(),
            ..owner()
        };
        assert_eq!(check(true, other), Some("refused: session"));
        assert_eq!(
            check(
                true,
                Caller {
                    restricted: true,
                    ..owner()
                }
            ),
            Some("refused: restricted")
        );
        assert_eq!(
            check(
                true,
                Caller {
                    integrity: 8192,
                    ..owner()
                }
            ),
            Some("refused: integrity")
        );
    }

    #[test]
    fn only_exact_names_are_files_of_windows() {
        let known = |volume, name| is_kept_open(volume, name, "C:");
        assert!(known("C:", "pagefile.sys") && known("D:", "SWAPFILE.SYS"));
        assert!(known("c:", "hiberfil.sys") && known("C:", "DumpStack.log.tmp"));
        assert!(known("D:", "dumpstack.log.tmp") && !known("D:", "hiberfil.sys"));
        assert!(!known("D:", "DumpStack.log") && !known("D:", "DumpStack.log.tmp.txt"));
        assert!(!known("C:", "pagefile.sys.bak") && !known("C:", "my-pagefile.sys"));
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        let settings = Settings::parse(TEXT).unwrap();
        assert_eq!(
            settings.refusal(true, None, Some(&sessions())),
            Some("refused: anonymous")
        );
        assert_eq!(
            settings.refusal(true, Some(&owner()), None),
            Some("refused: no sessions")
        );
        let open = Settings {
            checks: false,
            ..settings
        };
        assert_eq!(open.refusal(true, None, None), None);
    }
}
