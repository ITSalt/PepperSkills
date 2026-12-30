//! The environments that a file names, such as stage and production.
use alloc::string::String;
use alloc::vec::Vec;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Environment {
    Production,
    Preproduction,
    Stage,
    Test,
    Qa,
    Uat,
    Sandbox,
    Development,
    Local,
}

use Environment::*;

const WORDS: &[(&str, Environment)] = &[
    ("prod", Production),
    ("production", Production),
    ("prd", Production),
    ("прод", Production),
    ("прода", Production),
    ("проде", Production),
    ("preprod", Preproduction),
    ("preproduction", Preproduction),
    ("предпрод", Preproduction),
    ("препрод", Preproduction),
    ("stage", Stage),
    ("staging", Stage),
    ("stg", Stage),
    ("test", Test),
    ("testing", Test),
    ("tst", Test),
    ("тест", Test),
    ("тесте", Test),
    ("qa", Qa),
    ("uat", Uat),
    ("sandbox", Sandbox),
    ("dev", Development),
    ("development", Development),
    ("дев", Development),
    ("local", Local),
];

/// Beginnings of Russian words that change their endings.
const STEMS: &[(&str, Environment)] = &[
    ("продакш", Production),
    ("боев", Production),
    ("стейдж", Stage),
    ("тестов", Test),
    ("песочниц", Sandbox),
    ("разработк", Development),
    ("локальн", Local),
];

/// The environments that a text names, each once, and its number of words.
#[derive(Default)]
pub(crate) struct Named {
    found: Vec<Environment>,
    words: usize,
}

/// An address on the web or of mail, or the name of a host. `.env.prod` is none.
fn address(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '.');
    let host = || {
        let mut parts = word.split('.');
        word.contains('.') && parts.all(|part| !part.is_empty() && part != "env")
    };
    word.contains("://") || word.contains('@') || host()
}

/// Addresses in the text are left out: `dev.example.com` can be anything.
pub(crate) fn named(text: &str) -> Named {
    find(text, address)
}

/// The same for the name of a field. One with dots, such as `stage.db.key`, is
/// not the name of a host.
fn named_by(name: &str) -> Named {
    find(name, |word| word.contains("://") || word.contains('@'))
}

fn find(text: &str, skip: impl Fn(&str) -> bool) -> Named {
    let lower = Zeroizing::new(text.to_lowercase());
    let (mut found, mut count, mut before) = (Vec::new(), 0, "");
    let words = lower.split_whitespace().filter(|word| !skip(word));
    let words = words.flat_map(|word| word.split(|c: char| !c.is_alphanumeric()));
    for word in words.filter(|word| !word.is_empty()) {
        count += 1;
        let exact = WORDS.iter().find(|(known, _)| *known == word);
        let stem = || STEMS.iter().find(|(stem, _)| word.starts_with(stem));
        if let Some((_, environment)) = exact.or_else(stem) {
            let environment = match (before, *environment) {
                ("pre" | "пред", Production) => Preproduction,
                (_, environment) => environment,
            };
            if !found.contains(&environment) {
                found.push(environment);
            }
        }
        before = word;
    }
    Named {
        found,
        words: count,
    }
}

/// A mark has no more words than this. A longer text only mentions something.
const SHORT: usize = 4;

/// Finds out which environment each line belongs to. This is a proposal for
/// the owner: the lines below a mark such as `# prod` get its environment.
#[derive(Default)]
pub(crate) struct Tracker {
    pub seen: Vec<Environment>,
    /// From a mark that stands alone, up to the next one.
    file: Option<Environment>,
    /// From a heading or a mark inside a block, up to the end of the block.
    block: Option<Environment>,
    /// From a setting such as `APP_ENV=stage`. A mark goes before it, since
    /// `NODE_ENV=production` is common on a stage too.
    setting: Option<Environment>,
}

impl Tracker {
    pub fn end_block(&mut self) {
        self.block = None;
        self.setting = None;
    }

    fn see(&mut self, found: &[Environment]) -> Option<Environment> {
        for environment in found {
            if !self.seen.contains(environment) {
                self.seen.push(*environment);
            }
        }
        match found {
            [one] => Some(*one),
            _ => None,
        }
    }

    /// A heading, a comment or a line that was not understood. Longer ones
    /// only mention an environment, as in "do not use this one in prod".
    pub fn mark(&mut self, text: &str, alone: bool) -> Option<Environment> {
        let Named { found, words } = named(text);
        let one = self.see(&found);
        if words <= SHORT && one.is_some() {
            if alone {
                self.file = one;
                self.block = None;
            } else {
                self.block = one;
            }
        }
        one.or(self.current())
    }

    /// A line with a name and a value, and with what the comment after the
    /// value names. Such a comment is about its own line only.
    pub fn pair(&mut self, name: &str, value: &str, comment: &Named) -> Option<Environment> {
        let own = self.see(&named_by(name).found);
        let remark = self.see(&comment.found);
        let own = own.or(remark.filter(|_| comment.words <= SHORT));
        let lower = Zeroizing::new(name.to_lowercase());
        let last = lower.rsplit(|character: char| !character.is_alphanumeric());
        let last: String = last.take(1).collect();
        if matches!(&*last, "env" | "environment" | "среда" | "окружение") {
            let Named { found, words } = named(value);
            let one = self.see(&found);
            if words == 1 && one.is_some() {
                self.setting = one;
            }
        }
        own.or(self.current())
    }

    fn current(&self) -> Option<Environment> {
        self.block.or(self.file).or(self.setting)
    }
}
