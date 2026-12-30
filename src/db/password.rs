//! Password hashing and generated first-boot credentials.
//!
//! Passwords are stored as argon2id PHC strings in the reserved `_PASSWORD`
//! attribute, which no command and no script can write — the only way in is
//! [`set_password`], and the only way to test one is [`verify`].

use argon2::{Argon2, PasswordHasher, PasswordVerifier, password_hash::phc::PasswordHash};

use super::object::Dbref;
use super::world::{World, WorldError};

/// Characters used for generated passwords.
///
/// Omits `0`/`O` and `1`/`l`/`I`, because a first-boot password is read off a
/// terminal and typed back in by hand.
const UNAMBIGUOUS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Length of a generated password.
const GENERATED_LEN: usize = 20;

/// Why a password operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordError {
    /// The password did not match.
    Wrong,
    /// No password has been set, so nothing can match. A character in this
    /// state cannot be connected to.
    Unset,
    /// The stored hash could not be parsed — database damage, not a bad guess.
    Corrupt,
    /// Refused before hashing.
    TooShort { min: usize },
    World(WorldError),
}

impl std::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PasswordError::Wrong => f.write_str("That is not the right password."),
            PasswordError::Unset => f.write_str("That character has no password set."),
            PasswordError::Corrupt => f.write_str("That character's password is unreadable."),
            PasswordError::TooShort { min } => {
                write!(f, "A password must be at least {min} characters.")
            }
            PasswordError::World(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PasswordError {}

impl From<WorldError> for PasswordError {
    fn from(e: WorldError) -> Self {
        PasswordError::World(e)
    }
}

/// Shortest password accepted, unless the server's `login.min_password`
/// setting says otherwise.
pub const MIN_LENGTH: usize = 6;

/// Refuse a password shorter than `min`.
///
/// The length rule is the server's to set, so it is checked where a person
/// chooses a password — making a character, `@password`, the web form — with
/// the server's setting, rather than inside [`hash`] where no setting reaches.
pub fn long_enough(password: &str, min: usize) -> Result<(), PasswordError> {
    let min = min.max(1);
    if password.chars().count() < min {
        return Err(PasswordError::TooShort { min });
    }
    Ok(())
}

/// Hash a password into a PHC string. Only an empty one is refused here; how
/// long is long enough is [`long_enough`]'s question.
pub fn hash(password: &str) -> Result<String, PasswordError> {
    long_enough(password, 1)?;
    let hash: PasswordHash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|_| PasswordError::Corrupt)?;
    Ok(hash.to_string())
}

/// Check a password against a stored PHC string.
pub fn check(password: &str, stored: &str) -> Result<(), PasswordError> {
    if stored.is_empty() {
        return Err(PasswordError::Unset);
    }
    let parsed = PasswordHash::new(stored).map_err(|_| PasswordError::Corrupt)?;
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .map_err(|_| PasswordError::Wrong)
}

/// Set a character's password.
///
/// Writes through the server's own attribute path, because `_PASSWORD` lives in
/// the reserved namespace that ordinary writes cannot reach.
pub fn set_password(world: &mut World, player: Dbref, password: &str) -> Result<(), PasswordError> {
    let phc = hash(password)?;
    world.set_attr_internal(player, "_PASSWORD", phc)?;
    Ok(())
}

/// Verify a character's password.
pub fn verify(world: &World, player: Dbref, password: &str) -> Result<(), PasswordError> {
    let stored = world
        .get(player)
        .ok_or(WorldError::NoSuchObject(player))?
        .attr_value("_PASSWORD")
        .unwrap_or_default();
    check(password, stored)
}

/// A random password, for a God account created on first boot.
pub fn generate() -> String {
    (0..GENERATED_LEN)
        .map(|_| UNAMBIGUOUS[rand::random_range(0..UNAMBIGUOUS.len())] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::object::ObjType;

    #[test]
    fn a_hash_verifies_against_its_own_password() {
        let h = hash("correct horse").unwrap();
        assert!(check("correct horse", &h).is_ok());
        assert_eq!(check("Correct Horse", &h), Err(PasswordError::Wrong));
        assert_eq!(check("", &h), Err(PasswordError::Wrong));
    }

    #[test]
    fn hashing_is_salted() {
        // Two hashes of the same password must differ, or the store leaks which
        // characters share a password.
        let a = hash("same password").unwrap();
        let b = hash("same password").unwrap();
        assert_ne!(a, b);
        assert!(check("same password", &a).is_ok());
        assert!(check("same password", &b).is_ok());
    }

    #[test]
    fn hashes_are_phc_strings_and_hide_the_password() {
        let h = hash("hunter2000").unwrap();
        assert!(h.starts_with("$argon2id$"), "{h}");
        assert!(!h.contains("hunter2000"));
    }

    #[test]
    fn short_passwords_are_refused_before_hashing() {
        assert_eq!(long_enough("abc", MIN_LENGTH), Err(PasswordError::TooShort { min: MIN_LENGTH }));
        assert!(long_enough("abcdef", MIN_LENGTH).is_ok());
        // The server may ask for less, or more.
        assert!(long_enough("abc", 3).is_ok());
        assert!(long_enough("abcdef", 10).is_err());
        assert!(hash("").is_err());
        assert!(hash("abcdef").is_ok());
    }

    #[test]
    fn an_unset_password_matches_nothing() {
        assert_eq!(check("anything", ""), Err(PasswordError::Unset));
    }

    #[test]
    fn a_damaged_hash_is_distinguished_from_a_wrong_guess() {
        assert_eq!(check("anything", "not a phc string"), Err(PasswordError::Corrupt));
    }

    #[test]
    fn generated_passwords_are_long_and_unambiguous() {
        let p = generate();
        assert_eq!(p.chars().count(), GENERATED_LEN);
        for c in p.chars() {
            assert!(UNAMBIGUOUS.contains(&(c as u8)), "{c} is ambiguous");
        }
        assert!(!p.contains(['0', 'O', '1', 'l', 'I']));
        assert_ne!(generate(), generate());
    }

    #[test]
    fn passwords_round_trip_through_the_world() {
        let mut w = World::new();
        let alice = w.create(ObjType::Player, "Alice", Dbref::NOTHING).unwrap();

        // A fresh character has no password and cannot be connected to.
        assert_eq!(verify(&w, alice, "anything"), Err(PasswordError::Unset));

        set_password(&mut w, alice, "opensesame").unwrap();
        assert!(verify(&w, alice, "opensesame").is_ok());
        assert_eq!(verify(&w, alice, "opensesami"), Err(PasswordError::Wrong));

        // Stored under the reserved name, so no command can read or rewrite it.
        assert!(w.set_attr(alice, "_PASSWORD", "x", Dbref::GOD).is_err());
        assert!(w.attr_value(alice, "_PASSWORD").unwrap().starts_with("$argon2id$"));
    }

    #[test]
    fn verifying_a_missing_character_is_an_error_not_a_wrong_password() {
        let w = World::new();
        assert!(matches!(
            verify(&w, Dbref(42), "x"),
            Err(PasswordError::World(WorldError::NoSuchObject(_)))
        ));
    }
}
