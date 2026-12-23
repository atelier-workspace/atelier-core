//! The recovery phrase: 24 words that open a workspace anywhere.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use super::{KEY_LENGTH, KeyError, WorkspaceKey, random_bytes};

/// Number of words of a recovery phrase.
pub const RECOVERY_PHRASE_WORD_COUNT: usize = 24;

/// Random bytes behind 24 words (256 bits, plus an 8-bit checksum in the
/// last word).
const PHRASE_ENTROPY_LENGTH: usize = 32;

/// How the workspace key is computed from the phrase (Argon2id). **Never
/// change these**: every workspace key depends on them. A stronger setting
/// would come as a new derivation version, with its own salt.
const KEY_DERIVATION_MEMORY_KIB: u32 = 64 * 1024;
const KEY_DERIVATION_PASSES: u32 = 3;
const KEY_DERIVATION_SALT: &[u8] = b"atelier-workspace-key-v1";

/// The recovery phrase of a workspace: 24 English words from the BIP-39
/// list (the standard of hardware wallets).
///
/// It is shown once when the workspace is created, and kept by the user
/// (in a password manager, or on paper). **The workspace key is computed
/// from it** ([`workspace_key`](Self::workspace_key)): the phrase alone
/// always opens the workspace, on another computer, or when its keys file
/// is lost. Its last word is a checksum: most typos are caught before
/// trying it.
pub struct RecoveryPhrase(Mnemonic);

impl RecoveryPhrase {
    /// A new random phrase.
    pub fn generate() -> Result<Self, KeyError> {
        let mut entropy = Zeroizing::new([0u8; PHRASE_ENTROPY_LENGTH]);
        random_bytes(entropy.as_mut())?;
        let mnemonic = Mnemonic::from_entropy_in(Language::English, entropy.as_ref())
            .map_err(|error| KeyError::Random(error.to_string()))?;
        Ok(Self(mnemonic))
    }

    /// Reads a phrase typed or pasted by the user. Lenient with the form:
    /// upper or lower case, extra spaces, line breaks, commas, and the
    /// numbers of a numbered list (`1. abandon 2. ability…`) are ignored.
    ///
    /// Fails if it isn't 24 words of the list, or if the checksum shows a
    /// typo.
    pub fn parse(text: &str) -> Result<Self, KeyError> {
        let words: Vec<String> = text
            .split(|character: char| character.is_whitespace() || character == ',')
            .map(|word| {
                word.trim_matches(|character: char| !character.is_alphabetic())
                    .to_lowercase()
            })
            .filter(|word| !word.is_empty())
            .collect();
        if words.len() != RECOVERY_PHRASE_WORD_COUNT {
            return Err(KeyError::InvalidPhrase(format!(
                "it has {} words instead of {RECOVERY_PHRASE_WORD_COUNT}",
                words.len()
            )));
        }
        let normalized = Zeroizing::new(words.join(" "));
        Mnemonic::parse_in_normalized(Language::English, &normalized)
            .map(Self)
            .map_err(|error| KeyError::InvalidPhrase(error.to_string()))
    }

    /// The words a recovery phrase can hold that start with `prefix`, in
    /// alphabetical order: what an app offers while a word is typed. Four
    /// letters leave one word at most. Every word for an empty prefix.
    pub fn words_starting_with(prefix: &str) -> Vec<&'static str> {
        Language::English
            .word_list()
            .iter()
            .copied()
            .filter(|word| word.starts_with(prefix))
            .collect()
    }

    /// The 24 words, in order.
    pub fn words(&self) -> Vec<&'static str> {
        self.0.words().collect()
    }

    /// The words separated by spaces, as the user copies them.
    pub fn to_text(&self) -> Zeroizing<String> {
        Zeroizing::new(self.words().join(" "))
    }

    /// The workspace key this phrase stands for: the phrase's 256 random
    /// bits, hardened with Argon2id (about a quarter of a second). The same
    /// phrase always gives the same key.
    pub fn workspace_key(&self) -> Result<WorkspaceKey, KeyError> {
        let params = Params::new(
            KEY_DERIVATION_MEMORY_KIB,
            KEY_DERIVATION_PASSES,
            1,
            Some(KEY_LENGTH),
        )
        .expect("the derivation settings are valid");
        let mut key_bytes = Zeroizing::new([0u8; KEY_LENGTH]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(&self.secret(), KEY_DERIVATION_SALT, key_bytes.as_mut())
            .map_err(|error| KeyError::Random(format!("deriving the key failed: {error}")))?;
        WorkspaceKey::from_bytes(key_bytes.as_ref())
    }

    /// The phrase whose random bytes are `secret`
    /// ([`secret`](Self::secret)): the one the keyring keeps.
    ///
    /// Fails if they aren't those of 24 words.
    pub(crate) fn from_secret(secret: &[u8]) -> Result<Self, KeyError> {
        if secret.len() != PHRASE_ENTROPY_LENGTH {
            return Err(KeyError::InvalidPhrase(
                "the phrase kept is damaged".to_string(),
            ));
        }
        Mnemonic::from_entropy_in(Language::English, secret)
            .map(Self)
            .map_err(|error| KeyError::InvalidPhrase(error.to_string()))
    }

    /// The random bytes the words stand for.
    pub(crate) fn secret(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.0.to_entropy())
    }
}

impl fmt::Debug for RecoveryPhrase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RecoveryPhrase(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_phrase_has_24_words_and_is_never_the_same() {
        let first = RecoveryPhrase::generate().unwrap();
        let second = RecoveryPhrase::generate().unwrap();
        assert_eq!(first.words().len(), RECOVERY_PHRASE_WORD_COUNT);
        assert_ne!(first.to_text(), second.to_text());
    }

    #[test]
    fn a_phrase_reads_back_from_its_text() {
        let phrase = RecoveryPhrase::generate().unwrap();
        let read_back = RecoveryPhrase::parse(&phrase.to_text()).unwrap();
        assert_eq!(read_back.secret(), phrase.secret());
    }

    #[test]
    fn the_form_of_a_pasted_phrase_doesnt_matter() {
        let phrase = RecoveryPhrase::generate().unwrap();
        let words = phrase.words();
        let numbered: String = words
            .iter()
            .enumerate()
            .map(|(index, word)| format!("{}. {}\n", index + 1, word.to_uppercase()))
            .collect();
        let with_commas = format!("  {}  ", words.join(" ,  "));
        for text in [numbered, with_commas] {
            let read_back = RecoveryPhrase::parse(&text).unwrap();
            assert_eq!(read_back.secret(), phrase.secret(), "{text}");
        }
    }

    #[test]
    fn a_missing_word_is_refused() {
        let phrase = RecoveryPhrase::generate().unwrap();
        let words = phrase.words();
        let missing_one = words[..23].join(" ");
        assert!(matches!(
            RecoveryPhrase::parse(&missing_one),
            Err(KeyError::InvalidPhrase(message)) if message.contains("23 words")
        ));
    }

    #[test]
    fn an_unknown_word_or_a_typo_is_refused() {
        let phrase = RecoveryPhrase::generate().unwrap();
        let mut words: Vec<String> = phrase.words().iter().map(|word| word.to_string()).collect();
        words[3] = "atelierr".to_string();
        assert!(RecoveryPhrase::parse(&words.join(" ")).is_err());

        // Two valid words swapped: the checksum catches it (almost always).
        let mut swapped = phrase.words();
        swapped.swap(0, 23);
        if swapped != phrase.words() {
            let result = RecoveryPhrase::parse(&swapped.join(" "));
            if let Ok(read_back) = result {
                assert_ne!(read_back.secret(), phrase.secret());
            }
        }
    }

    #[test]
    fn a_phrase_always_gives_the_same_key_and_another_phrase_another_key() {
        let phrase = RecoveryPhrase::generate().unwrap();
        let again = RecoveryPhrase::parse(&phrase.to_text()).unwrap();
        let other = RecoveryPhrase::generate().unwrap();
        let key = phrase.workspace_key().unwrap();
        assert_eq!(again.workspace_key().unwrap().as_bytes(), key.as_bytes());
        assert_ne!(other.workspace_key().unwrap().as_bytes(), key.as_bytes());
    }

    #[test]
    fn the_key_of_a_known_phrase_never_changes() {
        // If this fails, every workspace's key changed: their files can no
        // longer be opened. See the derivation constants above.
        let phrase = RecoveryPhrase::parse(
            "abandon abandon abandon abandon abandon abandon abandon abandon \
             abandon abandon abandon abandon abandon abandon abandon abandon \
             abandon abandon abandon abandon abandon abandon abandon art",
        )
        .unwrap();
        let key = phrase.workspace_key().unwrap();
        let hex: String = key.as_bytes()[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, KNOWN_KEY_START);
    }

    /// The first 8 bytes of the key of the phrase above.
    const KNOWN_KEY_START: &str = "d9244f3562a8271d";

    #[test]
    fn a_phrase_is_never_printed() {
        let phrase = RecoveryPhrase::generate().unwrap();
        assert_eq!(format!("{phrase:?}"), "RecoveryPhrase(hidden)");
    }

    #[test]
    fn four_letters_give_one_word() {
        assert_eq!(RecoveryPhrase::words_starting_with("gard"), ["garden"]);
        assert!(RecoveryPhrase::words_starting_with("tomat").len() <= 1);
        assert!(RecoveryPhrase::words_starting_with("xyz").is_empty());
        assert_eq!(RecoveryPhrase::words_starting_with("").len(), 2048);
    }
}
