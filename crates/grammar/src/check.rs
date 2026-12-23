//! Check digits over base-36 symbols: weighted sums, a NIP's, and ISO 7064 MOD 97-10.
// Rationale: each check is a few lines of its standard, and no organisation publishes them as a crate.

use crate::{Captures, patterns::ALNUM};

const NIP_WEIGHTS: [u32; 9] = [6, 5, 7, 2, 3, 4, 5, 6, 7];

/// Each symbol's base-36 value: a digit its own, a letter 10 to 35.
pub fn values(text: &str) -> impl Iterator<Item = u32> {
    // PROOF: `ALNUM` matches one base-36 symbol.
    (ALNUM.find_iter(text)).map(|symbol| u32::from_str_radix(symbol.as_str(), 36).expect("base 36"))
}

pub fn weighted(text: &str, weights: &[u32]) -> u32 {
    values(text)
        .zip(weights)
        .map(|(value, weight)| value * weight)
        .sum()
}

/// ISO 7064 MOD 97-10's two check digits for `parts` read as one number, a letter as two digits.
pub fn mod97_10(parts: &[&str]) -> u32 {
    let symbols = (parts.iter().chain(&["00"])).flat_map(|part| values(part));
    let remainder = symbols.fold(0, |remainder, value| {
        let width = match value {
            0..=9 => 10,
            10.. => 100,
        };
        (remainder * width + value) % 97
    });
    98 - remainder
}

/// An NRB's 24 digits after their two check digits: a Polish IBAN's (ISO 13616), without `PL`.
pub fn nrb_checked(bban: &str) -> String {
    format!("{:02}{bban}", mod97_10(&[bban, "PL"]))
}

/// A NIP's nine digits with their check digit; none for a body whose remainder is 10.
pub fn nip_checked(body: &str) -> Option<String> {
    match weighted(body, &NIP_WEIGHTS) % 11 {
        check @ 0..=9 => Some(format!("{body}{check}")),
        10.. => None,
    }
}

/// A NIP grammar's match: its `body` followed by that body's check digit.
pub fn nip(parts: &Captures) -> bool {
    nip_checked(&parts["body"]).is_some_and(|checked| checked == parts[0])
}
