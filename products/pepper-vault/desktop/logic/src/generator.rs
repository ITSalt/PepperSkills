//! Random passwords from the randomness of the system.
use serde::Deserialize;
use zeroize::Zeroizing;

const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
const DIGITS: &[u8] = b"23456789";
const SYMBOLS: &[u8] = b"!#$%&*+-=?@^_~";

/// The characters l, I, O, 0 and 1 are never used: they look alike.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Recipe {
    pub length: usize,
    pub lower: bool,
    pub upper: bool,
    pub digits: bool,
    pub symbols: bool,
}

/// A number below `limit`, each with the same probability.
fn below(limit: usize) -> Option<usize> {
    let limit = u32::try_from(limit).ok().filter(|limit| *limit > 0)?;
    // Numbers above the last full multiple would favor the small results.
    let full = u32::MAX - u32::MAX % limit;
    loop {
        let number = getrandom::u32().ok()?;
        if number < full {
            return usize::try_from(number % limit).ok();
        }
    }
}

/// At least one character of every chosen kind. `None` if the recipe cannot
/// be met or the system gives no randomness.
pub fn generate(recipe: Recipe) -> Option<Zeroizing<String>> {
    let kinds: Vec<&[u8]> = [
        (recipe.lower, LOWER),
        (recipe.upper, UPPER),
        (recipe.digits, DIGITS),
        (recipe.symbols, SYMBOLS),
    ]
    .into_iter()
    .filter_map(|(chosen, kind)| chosen.then_some(kind))
    .collect();
    if kinds.is_empty() || !(8..=128).contains(&recipe.length) {
        return None;
    }
    let all = kinds.concat();
    // Drawing anew until every kind is there keeps the accepted results
    // equally probable.
    loop {
        let mut password = Zeroizing::new(String::with_capacity(recipe.length));
        for _ in 0..recipe.length {
            password.push(char::from(all[below(all.len())?]));
        }
        let holds = |kind: &&[u8]| password.bytes().any(|byte| kind.contains(&byte));
        if kinds.iter().all(holds) {
            return Some(password);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_has_the_length_and_every_chosen_kind() {
        let recipe = |length, chosen: [bool; 4]| Recipe {
            length,
            lower: chosen[0],
            upper: chosen[1],
            digits: chosen[2],
            symbols: chosen[3],
        };
        for _ in 0..200 {
            let password = generate(recipe(8, [true; 4])).unwrap();
            assert_eq!(password.len(), 8);
            for kind in [LOWER, UPPER, DIGITS, SYMBOLS] {
                assert!(password.bytes().any(|byte| kind.contains(&byte)));
            }
        }
        let digits = generate(recipe(64, [false, false, true, false])).unwrap();
        assert!(digits.bytes().all(|byte| DIGITS.contains(&byte)));
        assert_ne!(
            digits,
            generate(recipe(64, [false, false, true, false])).unwrap()
        );
        assert!(generate(recipe(20, [false; 4])).is_none());
        for length in [0, 7, 129] {
            assert!(generate(recipe(length, [true; 4])).is_none());
        }
    }
}
