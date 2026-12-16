//! Panel tokens.
//!
//! When the host opens the panel in a conversation it calls the entry tool, and that call is
//! stamped by the host with the conversation's thread id. The worker answers with a token that
//! names this thread; every later request from the panel carries it. A panel can therefore only
//! ever ask about the conversation it was opened in, and never names a thread itself.
//!
//! A token is the thread id plus a keyed hash over it. Nothing is stored per token, so tokens
//! stay valid across restarts of the worker and of the MCP server.

use collab_core::util::{constant_time_eq, hex, hmac_sha256, random_hex, unhex};
use collab_storage::{Result, Store};

const PREFIX: &str = "c1";
const SECRET_KEY: &str = "panel_secret";
/// Hex characters of the keyed hash kept in a token (128 bits).
const MAC_LEN: usize = 32;

pub struct Tokens {
    secret: Vec<u8>,
}

impl Tokens {
    /// Load the signing secret, creating it on first use.
    pub fn load(store: &Store) -> Result<Tokens> {
        let secret = match store.get_value::<String>(SECRET_KEY)?.and_then(|s| unhex(&s)).filter(|s| s.len() >= 32) {
            Some(secret) => secret,
            None => {
                let fresh = random_hex(32);
                store.set_value(SECRET_KEY, &fresh)?;
                unhex(&fresh).unwrap_or_default()
            }
        };
        Ok(Tokens { secret })
    }

    #[cfg(test)]
    pub fn with_secret(secret: &[u8]) -> Tokens {
        Tokens { secret: secret.to_vec() }
    }

    pub fn issue(&self, thread_id: &str) -> String {
        format!("{PREFIX}.{}.{}", hex(thread_id.as_bytes()), self.mac(thread_id))
    }

    /// The thread a token was issued for, or `None` when it is not one of ours.
    pub fn verify(&self, token: &str) -> Option<String> {
        let mut parts = token.split('.');
        let (prefix, id_hex, mac) = (parts.next()?, parts.next()?, parts.next()?);
        if prefix != PREFIX || parts.next().is_some() {
            return None;
        }
        let thread_id = String::from_utf8(unhex(id_hex)?).ok()?;
        constant_time_eq(mac.as_bytes(), self.mac(&thread_id).as_bytes()).then_some(thread_id)
    }

    fn mac(&self, thread_id: &str) -> String {
        let mut mac = hex(&hmac_sha256(&self.secret, thread_id.as_bytes()));
        mac.truncate(MAC_LEN);
        mac
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_names_exactly_the_thread_it_was_issued_for() {
        let tokens = Tokens::with_secret(&[7; 32]);
        let token = tokens.issue("019b2f6e-aaaa-7bbb-8ccc-1234567890ab");
        assert_eq!(tokens.verify(&token).as_deref(), Some("019b2f6e-aaaa-7bbb-8ccc-1234567890ab"));
        assert!(token.is_ascii());
    }

    #[test]
    fn altered_foreign_and_malformed_tokens_are_refused() {
        let tokens = Tokens::with_secret(&[7; 32]);
        let token = tokens.issue("thread-a");
        // Swapping in another thread id keeps the old hash and fails.
        let forged = format!("c1.{}.{}", hex(b"thread-b"), token.rsplit('.').next().unwrap());
        assert_eq!(tokens.verify(&forged), None);
        // A token signed with another installation's secret fails.
        assert_eq!(Tokens::with_secret(&[8; 32]).verify(&token), None);
        for bad in ["", "c1", "c1..", "c2.aa.bb", "c1.zz.00", &format!("{token}.x"), &token[..token.len() - 1]] {
            assert_eq!(tokens.verify(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_secret_is_created_once_and_reused() {
        let store = Store::open_in_memory().unwrap();
        let first = Tokens::load(&store).unwrap();
        let token = first.issue("t");
        let second = Tokens::load(&store).unwrap();
        assert_eq!(second.verify(&token).as_deref(), Some("t"));
        assert_eq!(store.get_value::<String>(SECRET_KEY).unwrap().unwrap().len(), 64);
    }
}
